use super::{
    credentials::{ClaudeIdentity, CredentialDocument, CredentialError, supported_storage},
    http::{ClaudeClient, Failure, Transport},
    locks::{ClaudeFileLocks, LockError},
    paths::ClaudePaths,
    refresh::{OperationLease, Ownership, RefreshCoordinator, RefreshState},
    sessions::{SessionState, Sessions},
    transaction::{Live, Transaction, TransactionError},
};
use crate::{
    account_metadata,
    domain::Service,
    store::{Store, StoreLease, StoredAccount, copy_atomic},
};
use futures::future::BoxFuture;
use std::{path::Path, sync::Arc, time::Duration};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccountError {
    Unsupported,
    Busy,
    SessionBusy,
    UnknownIdentity,
    Changed,
    NotFound,
    PreservationFailed,
    VerificationFailed,
    RecoveryRequired,
    NeedsLogin,
    RateLimited,
    Unreachable,
    Store,
    AlreadySaved,
}
impl std::fmt::Display for AccountError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unsupported => "Claude storage is unsupported on this platform",
            Self::Busy => "Claude account operation is busy; retry",
            Self::SessionBusy => "Claude session safety could not be confirmed; close sessions and retry",
            Self::UnknownIdentity => "Claude identity is unconfirmed; sign in and retry",
            Self::Changed => "Claude login changed; retry",
            Self::NotFound => "Claude account not saved",
            Self::PreservationFailed => "Could not preserve the outgoing Claude login",
            Self::VerificationFailed => {
                "Claude activation could not be verified; previous login restored"
            }
            Self::RecoveryRequired => "claude.recoveryRequired",
            Self::NeedsLogin => "claude.needsLogin",
            Self::RateLimited => "claude.rateLimited",
            Self::Unreachable => "claude.unreachable",
            Self::Store => "Claude account store unavailable",
            Self::AlreadySaved => "order.alreadySaved",
        })
    }
}
pub(crate) trait IdentityProbe: Send + Sync {
    fn profile<'a>(&'a self, auth: &'a CredentialDocument, now: i64) -> BoxFuture<'a, super::http::ReadResult<ClaudeIdentity>> {
        Box::pin(async move {
            let value=self.identity(auth).await.ok();
            let success=value.is_some();
            super::http::ReadResult {value,health:if success {super::http::Health::Fresh} else {super::http::Health::Unavailable},request:super::http::RequestMetadata {operation:super::http::Operation::Profile,source:super::http::Source::OAuthProfile,timestamp:now,outcome:if success {None} else {Some(super::http::Failure::Unavailable)},status:None,last_success:success.then_some(now),retry_at:None}}
        })
    }
    fn identity<'a>(
        &'a self,
        auth: &'a CredentialDocument,
    ) -> BoxFuture<'a, Result<ClaudeIdentity, AccountError>>;
}
impl<T: Transport> IdentityProbe for ClaudeClient<T> {
    fn profile<'a>(&'a self, auth: &'a CredentialDocument, now: i64) -> BoxFuture<'a, super::http::ReadResult<ClaudeIdentity>> {Box::pin(ClaudeClient::profile(self,auth,now))}
    fn identity<'a>(
        &'a self,
        auth: &'a CredentialDocument,
    ) -> BoxFuture<'a, Result<ClaudeIdentity, AccountError>> {
        Box::pin(async move {
            let result = self.profile(auth, super::now()).await;
            result.value.ok_or(match result.request.outcome {
                Some(Failure::Unauthorized) => AccountError::NeedsLogin,
                Some(Failure::RateLimited) => AccountError::RateLimited,
                Some(Failure::Tls) => AccountError::Unreachable,
                Some(failure) if super::poller::transient(failure) => AccountError::Unreachable,
                _ => AccountError::UnknownIdentity,
            })
        })
    }
}

pub(crate) struct ClaudeAccounts {
    pub(crate) store: Store,
    pub(crate) live: ClaudePaths,
    pub(crate) coordinator: Arc<RefreshCoordinator>,
    pub(crate) probe: Arc<dyn IdentityProbe>,
    pub(crate) sessions: Arc<dyn Sessions>,
}

impl ClaudeAccounts {
    pub(crate) async fn rollback_interrupted(self: &Arc<Self>, id: String, history: Option<Arc<crate::journal::SwitchHistory>>) -> Result<(), AccountError> {
        supported_storage().map_err(|_| AccountError::Unsupported)?;
        let this=self.clone();
        tokio::spawn(async move {
            let _gate=this.coordinator.gate.lock().await;
            if this.coordinator.closed.load(std::sync::atomic::Ordering::SeqCst) {return Err(AccountError::Busy);}
            let _lease=OperationLease::acquire(&this.store).map_err(|_|AccountError::Busy)?;
            let _revision=super::refresh::RevisionGuard::new(&this.coordinator);
            let (group,dir)=crate::recovery::resolve(&this.store,&id).map_err(|_|AccountError::RecoveryRequired)?;
            if group != "switch" {return Err(AccountError::RecoveryRequired);}
            let tx=Transaction::open(&this.live,&dir).map_err(|_|AccountError::RecoveryRequired)?;
            let mut target = None;
            if let Ok(old)=CredentialDocument::read(&dir.join("old-credentials")) {
                let local=old.identity(&dir.join("old-config")).map_err(|_|AccountError::UnknownIdentity)?;
                let actual=this.prove(&old, &local).await?;
                if !actual.same_owner(&local) {return Err(AccountError::UnknownIdentity);}
                let slot=this.store.claude_accounts().map_err(|_|AccountError::Store)?.into_iter().find(|a| {
                    account_metadata::load(&a.dir).is_ok_and(|m|m.claude_identity.is_some_and(|id|id.same_owner(&actual)))
                        && CredentialDocument::read(&a.dir.join(".credentials.json")).is_ok_and(|a|a.same_as(&old))
                }).ok_or(AccountError::Changed)?;
                super::grant_binding::invalidate(&slot.dir, &old).map_err(|_|AccountError::Store)?;
                target = account_metadata::load(&slot.dir).ok().map(|metadata| metadata.id);
            }
            if let Some(history) = &history {
                let source = CredentialDocument::read(&dir.join("new-credentials")).ok()
                    .and_then(|auth| auth.identity(&dir.join("new-config")).ok())
                    .and_then(|owner| this.saved_owner_id(&owner));
                let changed = tx.rollback_recorded(|changed, matches_new| {
                    if changed { history.prepare(source.filter(|_| matches_new), target); }
                }).map_err(|_|AccountError::RecoveryRequired)?;
                if changed { history.committed(); } else { history.unsuccessful(false, false); }
            } else {
                tx.rollback().map_err(|_|AccountError::RecoveryRequired)?;
            }
            crate::recovery::discard(&this.store,&id,true).map_err(|_|AccountError::RecoveryRequired)
        }).await.map_err(|_|AccountError::RecoveryRequired)?
    }
    pub(crate) async fn recover_backup(self: &Arc<Self>, id: String, account_id: String) -> Result<(), AccountError> {
        supported_storage().map_err(|_| AccountError::Unsupported)?;
        let this = self.clone();
        tokio::spawn(async move {
            let _gate = this.coordinator.gate.lock().await;
            if this.coordinator.closed.load(std::sync::atomic::Ordering::SeqCst) {return Err(AccountError::Busy);}
            let _lease = OperationLease::acquire(&this.store).map_err(|_| AccountError::Busy)?;
            let _revision = super::refresh::RevisionGuard::new(&this.coordinator);
            let (group, dir) = crate::recovery::resolve(&this.store, &id).map_err(|_| AccountError::RecoveryRequired)?;
            let slot = this.store.claude_accounts().map_err(|_| AccountError::Store)?.into_iter()
                .find(|a| account_metadata::load(&a.dir).is_ok_and(|m| m.id.to_string() == account_id)).ok_or(AccountError::NotFound)?;
            let current = CredentialDocument::read(&slot.dir.join(".credentials.json")).map_err(|_| AccountError::UnknownIdentity)?;
            let candidate_path = match group.as_str() {"refresh"=>dir.join("successor"), "unclaimed"=>dir.join("credentials"), _=>return Err(AccountError::RecoveryRequired)};
            let candidate = CredentialDocument::read(&candidate_path).map_err(|_| AccountError::RecoveryRequired)?;
            let mut origin = None;
            if group == "refresh" {
                let manifest = super::credentials::read_object(&dir.join("manifest.json")).map_err(|_| AccountError::RecoveryRequired)?;
                if manifest["version"] != 1 || manifest["account_id"].as_str() != Some(account_id.as_str()) || manifest["state"] != "pending" {return Err(AccountError::RecoveryRequired);}
                let predecessor = CredentialDocument::read(&dir.join("predecessor")).map_err(|_| AccountError::RecoveryRequired)?;
                if !current.same_as(&predecessor) && !current.same_as(&candidate) {return Err(AccountError::Changed);}
                origin = Some(predecessor);
            }
            let verified = match &origin {
                Some(_) if current.same_as(&candidate) => true,
                Some(predecessor) => this.successor_matches(&slot.dir, predecessor, &candidate).await,
                None => {
                    let owner = account_metadata::load(&slot.dir).ok().and_then(|m| m.claude_identity).ok_or(AccountError::Store)?;
                    this.probe.identity(&candidate).await?.same_owner(&owner)
                }
            };
            if !verified {return Err(AccountError::UnknownIdentity);}
            if !CredentialDocument::read(&candidate_path).is_ok_and(|a| a.same_as(&candidate)) {return Err(AccountError::Changed);}
            this.coordinator.publish(&slot.dir, &current, &candidate, origin.as_ref().unwrap_or(&current)).map_err(|_| AccountError::RecoveryRequired)?;
            if !CredentialDocument::read(&slot.dir.join(".credentials.json")).is_ok_and(|a| a.same_as(&candidate)) {return Err(AccountError::RecoveryRequired);}
            crate::recovery::discard(&this.store, &id, true).map_err(|_| AccountError::RecoveryRequired)?;
            this.coordinator.forget_backup(&dir).await;
            Ok(())
        }).await.map_err(|_| AccountError::RecoveryRequired)?
    }
    fn clear_for_refresh(&self, slot: &Path, auth: &CredentialDocument) -> Result<(), AccountError> {
        let live = self.live.config_home.as_path();
        let state = match self.private_since(slot, auth) {
            Some(ms) => self.sessions.state_before(&[slot], &[live], ms),
            None => self.sessions.state(&[live, slot]),
        };
        if state == SessionState::Clear { Ok(()) } else { Err(AccountError::SessionBusy) }
    }
    fn private_since(&self, slot: &Path, auth: &CredentialDocument) -> Option<i64> {
        super::grant_binding::private_since(slot, auth).or_else(|| {
            let live = CredentialDocument::read(&self.live.credentials).ok()?;
            if live.same_lineage(auth) {
                return None;
            }
            let modified = std::fs::metadata(&self.live.credentials).ok()?.modified().ok()?;
            Some(modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64)
        })
    }
    pub(crate) fn find(&self, key: &str) -> Result<StoredAccount, AccountError> {
        self.store
            .claude_accounts()
            .map_err(|_| AccountError::Store)?
            .into_iter()
            .find(|a| a.key == key)
            .ok_or(AccountError::NotFound)
    }
    pub(super) async fn verified(
        &self,
        paths: &ClaudePaths,
    ) -> Result<(CredentialDocument, ClaudeIdentity), AccountError> {
        let (auth, local) = Self::local_login(paths)?;
        self.verify_login(paths, auth, local).await
    }

    fn local_login(paths: &ClaudePaths) -> Result<(CredentialDocument, ClaudeIdentity), AccountError> {
        let auth = CredentialDocument::read(&paths.credentials)
            .map_err(|_| AccountError::UnknownIdentity)?;
        let local = auth.identity(&paths.global_config)
            .map_err(|_| AccountError::UnknownIdentity)?;
        Ok((auth, local))
    }

    async fn verify_login(
        &self,
        paths: &ClaudePaths,
        auth: CredentialDocument,
        local: ClaudeIdentity,
    ) -> Result<(CredentialDocument, ClaudeIdentity), AccountError> {
        let remote = self.prove(&auth, &local).await;
        if !CredentialDocument::read(&paths.credentials).is_ok_and(|current| current.same_as(&auth))
            || !auth
                .identity(&paths.global_config)
                .is_ok_and(|current| current.same_owner(&local))
        {
            return Err(AccountError::Changed);
        }
        let remote = remote?;
        if !remote.same_owner(&local) {
            return Err(AccountError::UnknownIdentity);
        }
        Ok((auth, remote))
    }
    async fn prove(&self, auth: &CredentialDocument, owner: &ClaudeIdentity) -> Result<ClaudeIdentity, AccountError> {
        if self.vouched(auth, owner, crate::poller::unix_now()) {
            return Ok(owner.clone());
        }
        match self.probe.identity(auth).await {
            Err(AccountError::RateLimited | AccountError::Unreachable) if self.bound_to(auth, owner) => Ok(owner.clone()),
            other => other,
        }
    }
    /// An expired token cannot answer a profile request. Its owner still counts as proven when the same grant was verified for the saved slot.
    pub(super) fn vouched(&self, auth: &CredentialDocument, owner: &ClaudeIdentity, now: i64) -> bool {
        auth.expired(now) && self.bound_to(auth, owner)
    }
    fn bound_to(&self, auth: &CredentialDocument, owner: &ClaudeIdentity) -> bool {
        auth.refresh_grant().is_some()
            && self.owner_slot(owner).is_some_and(|slot| super::grant_binding::bound(&slot.dir, auth) && !self.grant_refused(&slot.dir, auth))
    }
    fn owner_slot(&self, owner: &ClaudeIdentity) -> Option<StoredAccount> {
        self.store.claude_accounts().ok()?.into_iter()
            .find(|slot| account_metadata::load(&slot.dir).is_ok_and(|m| m.claude_identity.is_some_and(|id| id.same_owner(owner))))
    }
    fn grant_refused(&self, slot: &Path, auth: &CredentialDocument) -> bool {
        if super::refresh::marked_refused(slot, auth) {
            return true;
        }
        let entries = match std::fs::read_dir(self.store.root.join("recovery/refresh")) {
            Ok(entries) => entries,
            Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
        };
        entries.into_iter().any(|entry| {
            let Ok(dir) = entry.map(|e| e.path()) else { return true };
            let manifest = super::credentials::read_object(&dir.join("manifest.json"));
            if matches!(&manifest, Err(CredentialError::Absent)) {
                return false;
            }
            match CredentialDocument::read(&dir.join("predecessor")) {
                Ok(sent) => sent.same_lineage(auth)
                    && !manifest.is_ok_and(|m| m["state"] == "invalid_client"),
                Err(CredentialError::Absent) => false,
                Err(_) => {
                    let named = manifest.ok().and_then(|m| m["account_id"].as_str()?.parse::<uuid::Uuid>().ok());
                    named.is_none_or(|id| account_metadata::load(slot).map_or(true, |own| own.id == id))
                }
            }
        })
    }
    fn saved_is_newer(&self, slot: &Path, live: &CredentialDocument) -> bool {
        CredentialDocument::read(&slot.join(".credentials.json"))
            .is_ok_and(|saved| !saved.same_lineage(live) && saved.outlives(live) && !self.grant_refused(slot, &saved))
    }
    pub(super) async fn remember_live(&self, auth: &CredentialDocument, owner: &ClaudeIdentity) {
        let Some(slot) = self.owner_slot(owner) else { return };
        if super::grant_binding::bound(&slot.dir, auth) || self.saved_is_newer(&slot.dir, auth) {
            return;
        }
        let _gate = self.coordinator.gate.lock().await;
        if self.coordinator.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let Ok(_lease) = OperationLease::acquire(&self.store) else { return };
        let _revision = super::refresh::RevisionGuard::new(&self.coordinator);
        let Ok(_store_lease) = self.store.mutation() else { return };
        let Ok(locks) = ClaudeFileLocks::acquire(&self.live, Duration::from_millis(250)) else { return };
        if self.saved_is_newer(&slot.dir, auth) {
            return;
        }
        if self.store.capture_claude_locked(&self.live, None, Some((auth, owner)), &locks).is_ok() {
            let _ = super::grant_binding::record(&slot.dir, auth, None);
        }
    }
    fn preserve_live(&self) -> Result<(), AccountError> {
        let live = CredentialDocument::read(&self.live.credentials);
        if matches!(live, Err(CredentialError::Absent)) {
            return Ok(());
        }
        let root = self.store.root.join("recovery").join("unclaimed");
        let kept = live.as_ref().is_ok_and(|live| {
            let copies = std::fs::read_dir(&root).into_iter().flatten().flatten().map(|e| e.path().join("credentials"));
            let slots = self.store.claude_accounts().unwrap_or_default().into_iter().map(|slot| slot.dir.join(".credentials.json"));
            copies.chain(slots).any(|path| CredentialDocument::read(&path).is_ok_and(|copy| copy.same_lineage(live)))
        });
        if !kept {
            let dir = root.join(uuid::Uuid::new_v4().to_string());
            super::private_fs::private_dir(&dir).map_err(|_| AccountError::PreservationFailed)?;
            copy_atomic(&self.live.credentials, &dir.join("credentials"))
                .map_err(|_| AccountError::PreservationFailed)?;
            if self.live.global_config.exists() {
                copy_atomic(&self.live.global_config, &dir.join("config"))
                    .map_err(|_| AccountError::PreservationFailed)?;
            }
        }
        if matches!(live, Err(CredentialError::Corrupt)) {
            std::fs::remove_file(&self.live.credentials).map_err(|_| AccountError::PreservationFailed)?;
        }
        Ok(())
    }
    async fn save_inner(&self, alias: Option<&str>, new_only: bool) -> Result<StoredAccount, AccountError> {
        let (auth, identity) = self.verified(&self.live).await?;
        match self.store.enroll_claude(&self.live, alias, Some((&auth, &identity)), new_only) {
            Ok(saved) => super::grant_binding::record(&saved.dir, &auth, None)
                .map(|()| saved)
                .map_err(|_| AccountError::PreservationFailed),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let unbound = self.store.claude_accounts().unwrap_or_default().into_iter().find(|a| {
                    crate::account_metadata::load(&a.dir).is_ok_and(|m| m.claude_identity.is_some_and(|i| i.same_owner(&identity)))
                        && CredentialDocument::read(&a.dir.join(".credentials.json")).is_ok_and(|c| c.same_as(&auth))
                        && !super::grant_binding::bound(&a.dir, &auth)
                });
                if let Some(slot) = unbound {
                    super::grant_binding::record(&slot.dir, &auth, None).map_err(|_| AccountError::PreservationFailed)?;
                }
                Err(AccountError::AlreadySaved)
            }
            Err(_) => Err(AccountError::PreservationFailed),
        }
    }
    #[cfg(all(test, windows))]
    pub(crate) async fn save_live(
        self: &Arc<Self>,
        alias: Option<String>,
    ) -> Result<StoredAccount, AccountError> {
        self.enroll_live(alias, false).await
    }

    pub(crate) async fn enroll_live(
        self: &Arc<Self>,
        alias: Option<String>,
        new_only: bool,
    ) -> Result<StoredAccount, AccountError> {
        supported_storage().map_err(|_| AccountError::Unsupported)?;
        let this = self.clone();
        tokio::spawn(async move {
            let _gate = this.coordinator.gate.lock().await;
            if this
                .coordinator
                .closed
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(AccountError::Busy);
            }
            let _lease = OperationLease::acquire(&this.store).map_err(|_| AccountError::Busy)?;
            let _revision = super::refresh::RevisionGuard::new(&this.coordinator);
            this.save_inner(alias.as_deref(), new_only).await
        })
        .await
        .map_err(|_| AccountError::RecoveryRequired)?
    }
    #[cfg(test)]
    pub(crate) async fn switch_to(self: &Arc<Self>, key: String) -> Result<(), AccountError> {
        self.switch_checked(key, None, |_, _| Ok(())).await.map(|_| ())
    }

    async fn switch_locks(
        &self,
        target: &ClaudePaths,
    ) -> Result<(StoreLease, ClaudeFileLocks), AccountError> {
        let started = std::time::Instant::now();
        let timeout = Duration::from_secs(9);
        loop {
            let lease = self.store.mutation().map_err(|_| AccountError::Busy)?;
            let wait = Duration::from_millis(250).min(timeout.saturating_sub(started.elapsed()));
            match ClaudeFileLocks::acquire_profiles(&self.live, Some(target), wait) {
                Ok(locks) => return Ok((lease, locks)),
                Err(LockError::Busy) if started.elapsed() < timeout => (),
                Err(_) => return Err(AccountError::Busy),
            }
            drop(lease);
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    #[cfg(test)]
    pub(crate) async fn switch_checked(
        self: &Arc<Self>,
        key: String,
        expected_revision: Option<u64>,
        check: impl Fn(&StoredAccount, Option<&(CredentialDocument, ClaudeIdentity)>) -> Result<(), AccountError> + Send + 'static,
    ) -> Result<bool, AccountError> {
        self.switch_recorded(key, expected_revision, None, check).await
    }

    pub(crate) async fn switch_recorded(
        self: &Arc<Self>,
        key: String,
        expected_revision: Option<u64>,
        history: Option<Arc<crate::journal::SwitchHistory>>,
        check: impl Fn(&StoredAccount, Option<&(CredentialDocument, ClaudeIdentity)>) -> Result<(), AccountError> + Send + 'static,
    ) -> Result<bool, AccountError> {
        supported_storage().map_err(|_| AccountError::Unsupported)?;
        let this = self.clone();
        tokio::spawn(async move {
            let _gate = this.coordinator.gate.lock().await;
            if this
                .coordinator
                .closed
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(AccountError::Busy);
            }
            let _lease = OperationLease::acquire(&this.store).map_err(|_| AccountError::Busy)?;
            if expected_revision.is_some_and(|revision| this.coordinator.revision.load(std::sync::atomic::Ordering::SeqCst) != revision) {
                return Err(AccountError::Changed);
            }
            let _revision = super::refresh::RevisionGuard::new(&this.coordinator);
            let target = this.find(&key)?;
            if target.disabled {
                return Err(AccountError::Changed);
            }
            let target_paths = ClaudePaths {
                config_home: target.dir.clone(),
                credentials: target.dir.join(".credentials.json"),
                global_config: target.dir.join("oauth-account.json"),
            };
            let metadata = account_metadata::load(&target.dir).map_err(|_| AccountError::Store)?;
            let expected = metadata.claude_identity.ok_or(AccountError::UnknownIdentity)?;
            let read_target = || CredentialDocument::read(&target_paths.credentials).map_err(|_| AccountError::NeedsLogin);
            let mut target_auth = read_target()?;
            match this.coordinator.settle(&this.store, &target.dir, metadata.id, &target_auth, &*this).await {
                Some(RefreshState::NeedsLogin) => return Err(AccountError::NeedsLogin),
                Some(RefreshState::RecoveryRequired) => return Err(AccountError::RecoveryRequired),
                Some(_) => target_auth = read_target()?,
                None => (),
            }
            if !this.prove(&target_auth, &expected).await?.same_owner(&expected) {
                return Err(AccountError::UnknownIdentity);
            }
            if !super::grant_binding::bound(&target.dir, &target_auth) {
                let _ = super::grant_binding::record(&target.dir, &target_auth, None);
            }
            let root = this.store.root.join("recovery").join("switch");
            super::private_fs::private_dir(&root).map_err(|_| AccountError::Store)?;
            for path in [
                Some(this.live.config_home.as_path()),
                this.live.credentials.parent(),
                this.live.global_config.parent(),
            ]
            .into_iter()
            .flatten()
            {
                match std::fs::metadata(path) {
                    Ok(m) if m.is_dir() => (),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        super::private_fs::private_dir(path).map_err(|_| AccountError::Store)?
                    }
                    _ => return Err(AccountError::Store),
                }
            }
            let mut retries = 2;
            let mut outgoing_owner = None;
            let mut released = None;
            let transaction_dir = loop {
                let verification = match Self::local_login(&this.live) {
                    Ok((auth, local)) => {
                        let owner = outgoing_owner.get_or_insert_with(|| local.clone());
                        if !local.same_owner(owner) {
                            return Err(AccountError::Changed);
                        }
                        this.verify_login(&this.live, auth, local).await
                    }
                    Err(error) => Err(error),
                };
                let mut unverified = false;
                let before = match verification {
                    Ok(pair) => Some(pair),
                    Err(AccountError::Changed) if expected_revision.is_none() && retries > 0 => {
                        retries -= 1;
                        continue;
                    }
                    Err(AccountError::Changed) => return Err(AccountError::Changed),
                    Err(_) if matches!(CredentialDocument::read(&this.live.credentials), Err(CredentialError::Absent)) => {
                        if outgoing_owner.is_some() {
                            return Err(AccountError::Changed);
                        }
                        None
                    }
                    Err(_) if expected_revision.is_some() => return Err(AccountError::UnknownIdentity),
                    Err(error @ (AccountError::RateLimited | AccountError::Unreachable)) => return Err(error),
                    Err(_) => {
                        unverified = true;
                        None
                    }
                };
                check(&target, before.as_ref())?;

                let (_store_lease, locks) = this.switch_locks(&target_paths).await?;
                if !CredentialDocument::read(&target_paths.credentials).is_ok_and(|auth| auth.same_as(&target_auth)) {
                    return Err(AccountError::Changed);
                }
                match (before.as_ref(), CredentialDocument::read(&this.live.credentials)) {
                    (Some((auth, owner)), Ok(current)) if current.identity(&this.live.global_config).is_ok_and(|id| id.same_owner(owner)) => {
                        if !current.same_as(auth) {
                            if expected_revision.is_some() || retries == 0 {
                                return Err(AccountError::Changed);
                            }
                            retries -= 1;
                            continue;
                        }
                    }
                    (None, _) if unverified => this.preserve_live()?,
                    (None, Err(CredentialError::Absent)) => (),
                    _ => return Err(AccountError::Changed),
                }
                check(&target, before.as_ref())?;
                let source = history.as_ref().and_then(|_| before.as_ref())
                    .and_then(|(_, owner)| this.saved_owner_id(owner));
                if let Some((auth, owner)) = &before {
                    let now = crate::poller::unix_now();
                    if !owner.same_owner(&expected) && this.owner_slot(owner).is_some_and(|slot| this.saved_is_newer(&slot.dir, auth)) {
                        released = None;
                    } else if !owner.same_owner(&expected) {
                        let slot = this.store.capture_claude_locked(&this.live, None, Some((auth, owner)), &locks)
                            .map_err(|_| AccountError::PreservationFailed)?;
                        released = Some((slot.dir, CredentialDocument { value: auth.value.clone() }));
                    } else if !auth.expired(now) || target_auth.expired(now) {
                        return Ok(false);
                    }
                }

                let prepared = Transaction::prepare_switch(
                    &this.live,
                    &target_paths,
                    &root,
                    super::transaction::Expected {
                        live: match &before {
                            Some((auth, owner)) => Live::Verified(auth, owner),
                            None if unverified => Live::Preserved,
                            None => Live::SignedOut,
                        },
                        target: (&target_auth, &expected),
                    },
                    &locks,
                );
                let mut tx = match prepared {
                    Ok(tx) => tx,
                    Err(TransactionError::Changed) if expected_revision.is_none() && retries > 0 => {
                        retries -= 1;
                        continue;
                    }
                    Err(TransactionError::Changed) => return Err(AccountError::Changed),
                    Err(_) => return Err(AccountError::Store),
                };
                if let Err(error) = check(&target, before.as_ref()) {
                    tx.rollback_locked(&locks).map_err(|_| AccountError::RecoveryRequired)?;
                    return Err(error);
                }
                if let Some(history) = &history { history.prepare(source, Some(metadata.id)); }
                if super::grant_binding::invalidate(&target_paths.config_home, &target_auth).is_err() {
                    tx.rollback_locked(&locks).map_err(|_| AccountError::RecoveryRequired)?;
                    return Err(AccountError::Store);
                }
                if tx.publish_locked(&locks).is_err() {
                    Transaction::open(&this.live, tx.directory())
                        .and_then(|mut tx| tx.rollback_locked(&locks))
                        .map_err(|_| AccountError::RecoveryRequired)?;
                    return Err(AccountError::VerificationFailed);
                }
                break tx.directory().to_path_buf();
            };
            let mut landed = this.verified(&this.live).await;
            for _ in 0..2 {
                if !matches!(landed, Err(AccountError::Changed)) {
                    break;
                }
                landed = this.verified(&this.live).await;
            }
            if !landed.is_ok_and(|(_, id)| id.same_owner(&expected)) {
                Transaction::open(&this.live, &transaction_dir)
                    .and_then(Transaction::rollback)
                    .map_err(|_| AccountError::RecoveryRequired)?;
                return Err(AccountError::VerificationFailed);
            }
            if let Some(history) = &history { history.committed(); }
            Transaction::retire_interrupted(&root, &transaction_dir);
            if let Some((slot, auth)) = released {
                let _ = super::grant_binding::record(&slot, &auth, Some(super::grant_binding::now_ms()));
            }
            Ok(true)
        })
        .await
        .map_err(|_| AccountError::RecoveryRequired)?
    }

    pub(crate) async fn renew_live(self: &Arc<Self>, key: &str) {
        let active = Self::local_login(&self.live).ok().and_then(|(_, owner)| self.owner_slot(&owner));
        if active.is_some_and(|slot| slot.key == key) {
            let _ = self.switch_recorded(key.to_owned(), None, None, |_, _| Ok(())).await;
        }
    }
    fn saved_owner_id(&self, owner: &ClaudeIdentity) -> Option<uuid::Uuid> {
        self.owner_slot(owner).and_then(|slot| account_metadata::load(&slot.dir).ok()).map(|metadata| metadata.id)
    }
    pub(crate) async fn remove(self: &Arc<Self>, key: String) -> Result<(), AccountError> {
        let this = self.clone();
        tokio::spawn(async move {
            let _gate = this.coordinator.gate.lock().await;
            if this
                .coordinator
                .closed
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(AccountError::Busy);
            }
            let _lease = OperationLease::acquire(&this.store).map_err(|_| AccountError::Busy)?;
            let _revision = super::refresh::RevisionGuard::new(&this.coordinator);
            let a = this.find(&key)?;
            if this.sessions.state_before(&[&a.dir], &[], 0) != SessionState::Clear {
                return Err(AccountError::SessionBusy);
            }
            this.store
                .remove(Service::Claude, &key)
                .map_err(|_| AccountError::Store)
        })
        .await
        .map_err(|_| AccountError::RecoveryRequired)?
    }
    pub(crate) async fn set_disabled(
        self: &Arc<Self>,
        key: String,
        on: bool,
    ) -> Result<(), AccountError> {
        let _gate = self.coordinator.gate.lock().await;
        if self
            .coordinator
            .closed
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(AccountError::Busy);
        }
        let _lease = OperationLease::acquire(&self.store).map_err(|_| AccountError::Busy)?;
        self.find(&key)?;
        let _revision = super::refresh::RevisionGuard::new(&self.coordinator);
        self.store
            .set_disabled(Service::Claude, &key, on)
            .map_err(|_| AccountError::Store)
    }
}

impl Ownership for ClaudeAccounts {
    fn successor_matches<'a>(
        &'a self,
        slot: &'a Path,
        origin: &'a CredentialDocument,
        successor: &'a CredentialDocument,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let Ok(meta) = account_metadata::load(slot) else {
                return false;
            };
            let Some(expected) = meta.claude_identity else {
                return false;
            };
            match self.probe.identity(successor).await {
                Ok(id) => id.same_owner(&expected),
                Err(_) => super::grant_binding::bound(slot, origin),
            }
        })
    }
    fn permits<'a>(&'a self, slot: &'a Path, auth: &'a CredentialDocument) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            if self.clear_for_refresh(slot, auth).is_err() {
                return false;
            }
            let Ok(meta) = account_metadata::load(slot) else {
                return false;
            };
            let Some(id) = meta.claude_identity else {
                return false;
            };
            if auth.expired(crate::poller::unix_now()) {
                if !super::grant_binding::bound(slot, auth) {
                    return false;
                }
            } else {
                let Ok(actual) = self.probe.identity(auth).await else {
                    return false;
                };
                if !actual.same_owner(&id) {
                    return false;
                }
            }
            match CredentialDocument::read(&self.live.credentials) {
                Ok(live) => {
                    if live.same_lineage(auth) {
                        return false;
                    }
                    let Ok((current, active)) = self.verified(&self.live).await else {
                        return false;
                    };
                    if active.same_owner(&id) || current.same_lineage(auth) {
                        return false;
                    }
                }
                Err(CredentialError::Absent) => (),
                Err(_) => return false,
            }
            self.clear_for_refresh(slot, auth).is_ok()
                && CredentialDocument::read(&slot.join(".credentials.json"))
                    .is_ok_and(|a| a.same_as(auth))
        })
    }
}

#[cfg(all(test, windows))]
pub(crate) mod tests {
    use super::*;
    use crate::claude::{credentials::read_object, credentials::tests::fixture};
    use crate::store::write_atomic;
    use std::{
        fs,
        sync::atomic::{AtomicUsize, Ordering},
    };
    pub(crate) struct Clear;
    impl Sessions for Clear {
        fn state(&self, _: &[&Path]) -> SessionState {
            SessionState::Clear
        }
    }
    pub(crate) struct Probe {
        pub calls: AtomicUsize,
        pub fail_at: usize,
    }
    impl IdentityProbe for Probe {
        fn identity<'a>(
            &'a self,
            a: &'a CredentialDocument,
        ) -> BoxFuture<'a, Result<ClaudeIdentity, AccountError>> {
            Box::pin(async move {
                if self.calls.fetch_add(1, Ordering::SeqCst) + 1 == self.fail_at {
                    return Err(AccountError::UnknownIdentity);
                }
                Ok(ClaudeIdentity {
                    account_uuid: "account-1".into(),
                    organization_uuid: a.value["fixtureOrg"]
                        .as_str()
                        .ok_or(AccountError::UnknownIdentity)?
                        .into(),
                    email: Some("same@example.test".into()),
                    subscription: Some("pro".into()),
                })
            })
        }
    }
    pub(crate) fn profile(home: &Path, org: &str) -> ClaudePaths {
        let p = fixture(home, org, "pro");
        let mut a = read_object(&p.credentials).unwrap();
        a["fixtureOrg"] = org.into();
        a["claudeAiOauth"]["accessToken"] = format!("synthetic-{org}").into();
        a["claudeAiOauth"]["refreshToken"] = format!("synthetic-grant-{org}").into();
        write_atomic(&p.credentials, &serde_json::to_vec(&a).unwrap()).unwrap();
        p
    }
    pub(crate) fn setup(root: &Path, fail_at: usize) -> (Arc<ClaudeAccounts>, StoredAccount) {
        let live = profile(&root.join("live"), "org-a");
        let target = profile(&root.join("target"), "org-b");
        let store = Store::new(root.join("managed"));
        let a = store.save_claude(&target, None).unwrap();
        (
            Arc::new(ClaudeAccounts {
                store,
                live,
                coordinator: Arc::new(RefreshCoordinator::default()),
                probe: Arc::new(Probe {
                    calls: AtomicUsize::new(0),
                    fail_at,
                }),
                sessions: Arc::new(Clear),
            }),
            a,
        )
    }
    #[tokio::test]
    async fn same_email_switch_records_verified_distinct_workspace_slots() {
        let temp = tempfile::tempdir().unwrap();
        let (accounts, target) = setup(temp.path(), usize::MAX);
        let outgoing = accounts.save_live(None).await.unwrap();
        let source_id = account_metadata::load(&outgoing.dir).unwrap().id;
        let target_id = account_metadata::load(&target.dir).unwrap().id;
        let journal = Arc::new(crate::journal::Journal::open(temp.path().join("journal.sqlite")));
        let history = journal.switch(Service::Claude, crate::journal::Reason::Named);
        assert_eq!(accounts.switch_recorded(target.key, None, Some(history), |_, _| Ok(())).await, Ok(true));
        journal.close();
        let now = crate::poller::unix_now();
        let query = serde_json::from_value(serde_json::json!({"from":now-60,"until":now,"limit":20})).unwrap();
        let page = journal.query(query).unwrap();
        assert_eq!(page.records.len(), 1);
        assert_eq!((page.records[0].account, page.records[0].target), (Some(source_id), Some(target_id)));
        assert!(matches!(page.records[0].kind, crate::journal::Kind::Switch { reason: crate::journal::Reason::Named, .. }));
    }

    #[tokio::test]
    async fn named_switch_does_not_activate_a_disabled_target() {
        let temp = tempfile::tempdir().unwrap();
        let (accounts, target) = setup(temp.path(), usize::MAX);
        let original = std::fs::read(&accounts.live.credentials).unwrap();
        accounts.set_disabled(target.key.clone(), true).await.unwrap();
        assert_eq!(accounts.switch_to(target.key).await, Err(AccountError::Changed));
        assert!(std::fs::read(&accounts.live.credentials).unwrap() == original);
    }

    #[tokio::test]
    async fn unsaved_outgoing_is_preserved_with_latest_rotation_and_config_survives() {
        let t = tempfile::tempdir().unwrap();
        let (a, target) = setup(t.path(), 0);
        let mut fresh = read_object(&a.live.credentials).unwrap();
        fresh["claudeAiOauth"]["refreshToken"] = "synthetic-rotated".into();
        write_atomic(&a.live.credentials, &serde_json::to_vec(&fresh).unwrap()).unwrap();
        let target_auth = CredentialDocument::read(&target.dir.join(".credentials.json")).unwrap();
        super::super::grant_binding::record(&target.dir, &target_auth, Some(1)).unwrap();
        a.switch_to(target.key.clone()).await.unwrap();
        let slots = a.store.claude_accounts().unwrap();
        assert_eq!(slots.len(), 2);
        assert!(super::super::grant_binding::bound(&target.dir, &target_auth), "activation keeps the identity proof");
        assert_eq!(super::super::grant_binding::private_since(&target.dir, &target_auth), None, "activation ends exclusivity");
        let outgoing = slots.iter().find(|s| s.key != target.key).unwrap();
        assert!(read_object(&outgoing.dir.join(".credentials.json")).unwrap() == fresh);
        let released = super::super::grant_binding::private_since(&outgoing.dir, &CredentialDocument { value: fresh.clone() }).unwrap();
        let live_replaced = fs::metadata(&a.live.credentials).unwrap().modified().unwrap()
            .duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        assert!(released >= live_replaced, "the outgoing grant is dated from after the live file was replaced");
        let config = read_object(&a.live.global_config).unwrap();
        assert!(config["projects"]["keep"] == true);
        assert!(
            CredentialDocument::read(&a.live.credentials)
                .unwrap()
                .identity(&a.live.global_config)
                .unwrap()
                .organization_uuid
                == "org-b"
        );
    }
    #[tokio::test]
    async fn a_refused_target_probe_says_why() {
        use crate::claude::http::{Operation, Reply};
        struct Fixed(Result<u16, Failure>);
        impl Transport for Fixed {
            fn get<'a>(&'a self, _: Operation, _: &'a str) -> BoxFuture<'a, Result<Reply, Failure>> {
                Box::pin(async move { self.0.map(|status| Reply { status, retry_after: None, body: b"{}".to_vec() }) })
            }
        }
        for (reply, expected) in [
            (Ok(401), AccountError::NeedsLogin),
            (Ok(429), AccountError::RateLimited),
            (Ok(503), AccountError::Unreachable),
            (Err(Failure::Offline), AccountError::Unreachable),
            (Err(Failure::Tls), AccountError::Unreachable),
            (Ok(403), AccountError::UnknownIdentity),
            (Ok(200), AccountError::UnknownIdentity),
        ] {
            let t = tempfile::tempdir().unwrap();
            let (mut a, target) = setup(t.path(), 0);
            Arc::get_mut(&mut a).unwrap().probe = Arc::new(ClaudeClient::with_transport(Fixed(reply)));
            let before = fs::read(&a.live.credentials).unwrap();
            assert_eq!(a.switch_to(target.key).await, Err(expected), "{reply:?}");
            assert!(fs::read(&a.live.credentials).unwrap() == before);
        }
    }
    #[tokio::test]
    async fn unconfirmed_landed_identity_rolls_back_without_losing_outgoing() {
        let t = tempfile::tempdir().unwrap();
        let (a, target) = setup(t.path(), 3);
        let before = fs::read(&a.live.credentials).unwrap();
        assert_eq!(
            a.switch_to(target.key).await,
            Err(AccountError::VerificationFailed)
        );
        assert!(fs::read(&a.live.credentials).unwrap() == before);
    }
    #[tokio::test]
    async fn active_and_same_lineage_saved_copies_never_qualify_for_refresh() {
        let t = tempfile::tempdir().unwrap();
        let (a, target) = setup(t.path(), 0);
        let live = a.store.save_claude(&a.live, None).unwrap();
        let auth = CredentialDocument::read(&live.dir.join(".credentials.json")).unwrap();
        assert!(!a.permits(&live.dir, &auth).await);
        let inactive = CredentialDocument::read(&target.dir.join(".credentials.json")).unwrap();
        assert!(a.permits(&target.dir, &inactive).await);
        let mut shared = inactive.value.clone();
        shared["claudeAiOauth"]["refreshToken"] =
            auth.value["claudeAiOauth"]["refreshToken"].clone();
        write_atomic(
            &target.dir.join(".credentials.json"),
            &serde_json::to_vec(&shared).unwrap(),
        )
        .unwrap();
        assert!(
            !a.permits(&target.dir, &CredentialDocument { value: shared })
                .await
        );
    }
    struct ExpiredFails;
    impl IdentityProbe for ExpiredFails {
        fn identity<'a>(&'a self, a: &'a CredentialDocument) -> BoxFuture<'a, Result<ClaudeIdentity, AccountError>> {
            Box::pin(async move {
                if a.expired(crate::poller::unix_now()) { return Err(AccountError::NeedsLogin); }
                Probe { calls: AtomicUsize::new(0), fail_at: usize::MAX }.identity(a).await
            })
        }
    }
    fn expired_target(root: &Path) -> (Arc<ClaudeAccounts>, StoredAccount, CredentialDocument) {
        let (mut a, target) = setup(root, 0);
        Arc::get_mut(&mut a).unwrap().probe = Arc::new(ExpiredFails);
        let path = target.dir.join(".credentials.json");
        let mut expired = read_object(&path).unwrap();
        expired["claudeAiOauth"]["expiresAt"] = 1_000.into();
        write_atomic(&path, &serde_json::to_vec(&expired).unwrap()).unwrap();
        (a, target, CredentialDocument { value: expired })
    }
    #[tokio::test]
    async fn an_expired_bound_login_is_activated_and_left_without_a_probe() {
        let t = tempfile::tempdir().unwrap();
        let (a, target, expired) = expired_target(t.path());
        super::super::grant_binding::record(&target.dir, &expired, Some(1)).unwrap();
        assert_eq!(a.switch_to(target.key.clone()).await, Ok(()));
        assert!(CredentialDocument::read(&a.live.credentials).unwrap().same_as(&expired));
        let previous = a.store.claude_accounts().unwrap().into_iter().find(|s| s.key != target.key).unwrap();
        assert_eq!(a.switch_to(previous.key).await, Ok(()));
        assert!(CredentialDocument::read(&a.live.credentials).unwrap().identity(&a.live.global_config).unwrap().organization_uuid == "org-a");
        assert!(!a.store.root.join("recovery/unclaimed").exists());
    }
    #[tokio::test]
    async fn an_expired_login_without_proof_or_with_a_dead_grant_is_not_activated() {
        for dead in [false, true] {
            let t = tempfile::tempdir().unwrap();
            let (a, target, expired) = expired_target(t.path());
            let other = CredentialDocument::read(&profile(&t.path().join("other"), "org-c").credentials).unwrap();
            super::super::grant_binding::record(&target.dir, if dead { &expired } else { &other }, Some(1)).unwrap();
            if dead {
                let dir = a.store.root.join("recovery/refresh").join(uuid::Uuid::new_v4().to_string());
                fs::create_dir_all(&dir).unwrap();
                write_atomic(&dir.join("predecessor"), &serde_json::to_vec(&expired.value).unwrap()).unwrap();
                write_atomic(&dir.join("manifest.json"), br#"{"version":1,"state":"invalid_grant"}"#).unwrap();
            }
            let before = fs::read(&a.live.credentials).unwrap();
            assert_eq!(a.switch_to(target.key).await, Err(AccountError::NeedsLogin));
            assert!(fs::read(&a.live.credentials).unwrap() == before);
        }
    }
    #[tokio::test]
    async fn a_rate_limited_outgoing_check_leaves_no_blocking_backup() {
        struct OutgoingLimited;
        impl IdentityProbe for OutgoingLimited {
            fn identity<'a>(&'a self, a: &'a CredentialDocument) -> BoxFuture<'a, Result<ClaudeIdentity, AccountError>> {
                Box::pin(async move {
                    if a.value["fixtureOrg"] == "org-a" { return Err(AccountError::RateLimited); }
                    Probe { calls: AtomicUsize::new(0), fail_at: usize::MAX }.identity(a).await
                })
            }
        }
        let t = tempfile::tempdir().unwrap();
        let (mut a, target) = setup(t.path(), 0);
        Arc::get_mut(&mut a).unwrap().probe = Arc::new(OutgoingLimited);
        assert_eq!(a.switch_to(target.key).await, Err(AccountError::RateLimited));
        assert!(!a.store.root.join("recovery/unclaimed").exists());
    }
    #[tokio::test]
    async fn an_expired_saved_copy_can_refresh_without_a_profile_probe() {
        let t = tempfile::tempdir().unwrap();
        let live = profile(&t.path().join("live"), "org-a");
        let saved = profile(&t.path().join("target"), "org-b");
        let store = Store::new(t.path().join("managed"));
        let target = store.save_claude(&saved, None).unwrap();
        let a = ClaudeAccounts { store, live, coordinator: Arc::new(RefreshCoordinator::default()), probe: Arc::new(ExpiredFails), sessions: Arc::new(Clear) };
        let mut expired = read_object(&target.dir.join(".credentials.json")).unwrap();
        expired["claudeAiOauth"]["expiresAt"] = 1_000.into();
        write_atomic(&target.dir.join(".credentials.json"), &serde_json::to_vec(&expired).unwrap()).unwrap();
        let expired = CredentialDocument { value: expired };
        assert!(!a.permits(&target.dir, &expired).await, "no binding, no probe-less refresh");
        let mut other = expired.value.clone();
        other["claudeAiOauth"]["refreshToken"] = "another-accounts-grant".into();
        super::super::grant_binding::record(&target.dir, &CredentialDocument { value: other.clone() }, Some(1)).unwrap();
        assert!(!a.permits(&target.dir, &expired).await, "a binding for another grant does not count");
        super::super::grant_binding::record(&target.dir, &expired, Some(1)).unwrap();
        assert!(a.permits(&target.dir, &expired).await);
        write_atomic(&target.dir.join(".credentials.json"), &serde_json::to_vec(&other).unwrap()).unwrap();
        assert!(!a.permits(&target.dir, &CredentialDocument { value: other }).await, "a swapped credential is refused");
        let live = a.store.save_claude(&a.live, None).unwrap();
        let mut stale_live = read_object(&live.dir.join(".credentials.json")).unwrap();
        stale_live["claudeAiOauth"]["expiresAt"] = 1_000.into();
        assert!(!a.permits(&live.dir, &CredentialDocument { value: stale_live }).await);
    }
    #[tokio::test]
    async fn refresh_census_keeps_the_slot_strict_and_dates_live_sessions_from_the_binding() {
        #[derive(Default)]
        struct Recorder(std::sync::Mutex<Vec<(usize, usize, Option<i64>)>>);
        impl Sessions for Recorder {
            fn state(&self, homes: &[&Path]) -> SessionState {
                self.0.lock().unwrap().push((homes.len(), 0, None));
                SessionState::Clear
            }
            fn state_before(&self, strict: &[&Path], homes: &[&Path], before: i64) -> SessionState {
                self.0.lock().unwrap().push((strict.len(), homes.len(), Some(before)));
                SessionState::Clear
            }
        }
        let t = tempfile::tempdir().unwrap();
        let (mut accounts, target) = setup(t.path(), 0);
        let recorder = Arc::new(Recorder::default());
        Arc::get_mut(&mut accounts).unwrap().sessions = recorder.clone();
        let auth = CredentialDocument::read(&target.dir.join(".credentials.json")).unwrap();
        super::super::grant_binding::record(&target.dir, &auth, Some(4242)).unwrap();
        accounts.clear_for_refresh(&target.dir, &auth).unwrap();
        fs::remove_file(&accounts.live.credentials).unwrap();
        fs::remove_file(target.dir.join("grant-binding.json")).unwrap();
        accounts.clear_for_refresh(&target.dir, &auth).unwrap();
        assert_eq!(*recorder.0.lock().unwrap(), vec![(1, 1, Some(4242)), (2, 0, None)]);
    }
    pub(crate) struct SessionFixture(pub(crate) SessionState);
    impl Sessions for SessionFixture {
        fn state(&self, _: &[&Path]) -> SessionState {
            self.0
        }
    }

    #[tokio::test]
    async fn session_census_guards_only_refresh_and_a_slot_in_use() {
        for state in [SessionState::Owned, SessionState::Unknown] {
            let t = tempfile::tempdir().unwrap();
            let (mut accounts, target) = setup(t.path(), 0);
            Arc::get_mut(&mut accounts).unwrap().sessions = Arc::new(SessionFixture(state));
            let before = fs::read(&accounts.live.credentials).unwrap();
            let inactive = CredentialDocument::read(&target.dir.join(".credentials.json")).unwrap();
            assert!(!accounts.permits(&target.dir, &inactive).await);
            assert_eq!(accounts.remove(target.key.clone()).await, Err(AccountError::SessionBusy));
            assert!(accounts.save_live(None).await.is_ok());
            accounts.set_disabled(target.key.clone(), true).await.unwrap();
            assert!(accounts.find(&target.key).unwrap().disabled);
            accounts.set_disabled(target.key.clone(), false).await.unwrap();

            accounts.switch_to(target.key.clone()).await.unwrap();
            let outgoing = accounts.store.claude_accounts().unwrap().into_iter()
                .find(|slot| slot.key != target.key).unwrap();
            assert!(fs::read(outgoing.dir.join(".credentials.json")).unwrap() == before);
            assert!(accounts.verified(&accounts.live).await.unwrap().1.organization_uuid == "org-b");
            assert!(!accounts.permits(&target.dir, &inactive).await);
        }
    }

    fn rotate_fixture(path: &Path) {
        let mut fresh = read_object(path).unwrap();
        fresh["claudeAiOauth"]["accessToken"] = "synthetic-session-access".into();
        fresh["claudeAiOauth"]["refreshToken"] = "synthetic-session-grant".into();
        write_atomic(path, &serde_json::to_vec(&fresh).unwrap()).unwrap();
    }

    #[tokio::test]
    async fn session_rotation_during_a_profile_request_rechecks_the_new_generation() {
        struct RotatingProbe {
            paths: ClaudePaths,
            probe: Probe,
        }
        impl IdentityProbe for RotatingProbe {
            fn identity<'a>(
                &'a self,
                auth: &'a CredentialDocument,
            ) -> BoxFuture<'a, Result<ClaudeIdentity, AccountError>> {
                Box::pin(async move {
                    if self.probe.calls.load(Ordering::SeqCst) + 1 == self.probe.fail_at {
                        let _locks = ClaudeFileLocks::acquire(&self.paths, Duration::ZERO).unwrap();
                        rotate_fixture(&self.paths.credentials);
                    }
                    self.probe.identity(auth).await
                })
            }
        }

        for rotated_before_publication in [true, false] {
            let t = tempfile::tempdir().unwrap();
            let (mut accounts, target) = setup(t.path(), 0);
            let paths = accounts.live.clone();
            let fixture = Arc::get_mut(&mut accounts).unwrap();
            fixture.sessions = Arc::new(SessionFixture(SessionState::Owned));
            fixture.probe = Arc::new(RotatingProbe {
                paths,
                probe: Probe {
                    calls: AtomicUsize::new(0),
                    fail_at: if rotated_before_publication { 2 } else { 3 },
                },
            });
            accounts.switch_to(target.key.clone()).await.unwrap();
            let outgoing = accounts.store.claude_accounts().unwrap().into_iter()
                .find(|slot| slot.key != target.key).unwrap();
            let rotated = if rotated_before_publication {
                outgoing.dir.join(".credentials.json")
            } else {
                accounts.live.credentials.clone()
            };
            assert!(read_object(&rotated).unwrap()["claudeAiOauth"]["refreshToken"] == "synthetic-session-grant");
            assert!(accounts.verified(&accounts.live).await.unwrap().1.organization_uuid == "org-b");
        }
    }

    #[tokio::test]
    async fn session_refresh_winning_the_locks_is_captured_or_supersedes_a_stale_observation() {
        for observed in [false, true] {
            let t = tempfile::tempdir().unwrap();
            let (mut accounts, target) = setup(t.path(), 0);
            Arc::get_mut(&mut accounts).unwrap().sessions = Arc::new(SessionFixture(SessionState::Owned));
            let paths = accounts.live.clone();
            let session_locks = ClaudeFileLocks::acquire(&paths, Duration::ZERO).unwrap();
            let original = fs::read(&paths.credentials).unwrap();
            let (go, refresh) = std::sync::mpsc::channel();
            let session = std::thread::spawn(move || {
                refresh.recv_timeout(Duration::from_secs(5)).unwrap();
                assert!(session_locks.healthy());
                rotate_fixture(&paths.credentials);
                fs::read(&paths.credentials).unwrap()
            });
            let checks = AtomicUsize::new(0);
            let revision = observed.then(|| accounts.coordinator.revision.load(Ordering::SeqCst));
            let result = accounts.switch_checked(target.key.clone(), revision, move |_, _| {
                if checks.fetch_add(1, Ordering::SeqCst) == 0 {
                    go.send(()).unwrap();
                }
                Ok(())
            }).await;
            let rotated = session.join().unwrap();
            assert!(rotated != original);
            if observed {
                assert_eq!(result, Err(AccountError::Changed));
                assert!(fs::read(&accounts.live.credentials).unwrap() == rotated);
                assert_eq!(accounts.store.claude_accounts().unwrap().len(), 1);
            } else {
                assert_eq!(result, Ok(true));
                let outgoing = accounts.store.claude_accounts().unwrap().into_iter()
                    .find(|slot| slot.key != target.key).unwrap();
                assert!(fs::read(outgoing.dir.join(".credentials.json")).unwrap() == rotated);
                assert!(accounts.verified(&accounts.live).await.unwrap().1.organization_uuid == "org-b");
            }
        }
    }

    #[tokio::test]
    async fn waiting_session_rechecks_the_new_generation_after_switch_publication() {
        let t = tempfile::tempdir().unwrap();
        let (mut accounts, target) = setup(t.path(), 0);
        Arc::get_mut(&mut accounts).unwrap().sessions = Arc::new(SessionFixture(SessionState::Owned));
        let paths = accounts.live.clone();
        let original = CredentialDocument::read(&paths.credentials).unwrap();
        let (resume, session_waits) = std::sync::mpsc::channel();
        let (contended, acknowledged) = std::sync::mpsc::channel();
        let session = std::thread::spawn(move || {
            session_waits.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(ClaudeFileLocks::acquire(&paths, Duration::ZERO).err(), Some(LockError::Busy));
            contended.send(()).unwrap();
            let _locks = ClaudeFileLocks::acquire(&paths, Duration::from_secs(5)).unwrap();
            let current = CredentialDocument::read(&paths.credentials).unwrap();
            assert!(!current.same_as(&original));
            assert!(current.identity(&paths.global_config).unwrap().organization_uuid == "org-b");
        });
        let checks = AtomicUsize::new(0);
        let acknowledged = std::sync::Mutex::new(acknowledged);
        let revision = accounts.coordinator.revision.load(Ordering::SeqCst);
        assert_eq!(accounts.switch_checked(target.key, Some(revision), move |_, _| {
            if checks.fetch_add(1, Ordering::SeqCst) == 2 {
                resume.send(()).unwrap();
                acknowledged.lock().unwrap().recv_timeout(Duration::from_secs(5)).unwrap();
            }
            Ok(())
        }).await, Ok(true));
        session.join().unwrap();
    }
    #[tokio::test]
    async fn self_switch_and_active_removal_leave_live_files_intact() {
        let t = tempfile::tempdir().unwrap();
        let (a, _) = setup(t.path(), 0);
        let live = a.save_live(None).await.unwrap();
        let saved = CredentialDocument::read(&live.dir.join(".credentials.json")).unwrap();
        assert!(super::super::grant_binding::bound(&live.dir, &saved), "save current records the identity proof");
        assert_eq!(super::super::grant_binding::private_since(&live.dir, &saved), None);
        fs::remove_file(live.dir.join("grant-binding.json")).unwrap();
        assert_eq!(a.enroll_live(None, true).await.err(), Some(AccountError::AlreadySaved));
        assert!(super::super::grant_binding::bound(&live.dir, &saved), "a repeated save repairs a lost binding");
        let before = fs::read(&a.live.credentials).unwrap();
        a.switch_to(live.key.clone()).await.unwrap();
        a.remove(live.key).await.unwrap();
        assert!(fs::read(&a.live.credentials).unwrap() == before);
    }
    #[tokio::test]
    async fn unattributed_outgoing_is_preserved_once_and_does_not_block_switching() {
        let t = tempfile::tempdir().unwrap();
        let (mut a, target) = setup(t.path(), usize::MAX);
        Arc::get_mut(&mut a).unwrap().probe = Arc::new(Unproven("org-a"));
        let before = fs::read(&a.live.credentials).unwrap();
        let config = fs::read(&a.live.global_config).unwrap();
        for _ in 0..2 {
            a.switch_to(target.key.clone()).await.unwrap();
            assert!(a.verified(&a.live).await.unwrap().1.organization_uuid == "org-b");
            write_atomic(&a.live.credentials, &before).unwrap();
            write_atomic(&a.live.global_config, &config).unwrap();
        }
        let copies: Vec<_> = fs::read_dir(a.store.root.join("recovery/unclaimed")).unwrap().flatten().collect();
        assert_eq!(copies.len(), 1);
        assert!(fs::read(copies[0].path().join("credentials")).unwrap() == before);
        assert_eq!(a.store.claude_accounts().unwrap().len(), 1, "an unproven login never becomes a saved account");
    }
    struct Unproven(&'static str);
    impl IdentityProbe for Unproven {
        fn identity<'a>(&'a self, a: &'a CredentialDocument) -> BoxFuture<'a, Result<ClaudeIdentity, AccountError>> {
            Box::pin(async move {
                if a.value["fixtureOrg"] == self.0 { return Err(AccountError::NeedsLogin); }
                Probe { calls: AtomicUsize::new(0), fail_at: usize::MAX }.identity(a).await
            })
        }
    }
    struct Failing(AccountError);
    impl IdentityProbe for Failing {
        fn identity<'a>(&'a self, _: &'a CredentialDocument) -> BoxFuture<'a, Result<ClaudeIdentity, AccountError>> {
            Box::pin(async move { Err(self.0) })
        }
    }
    #[tokio::test]
    async fn proven_logins_switch_while_claude_is_limited_or_unreachable() {
        for error in [AccountError::RateLimited, AccountError::Unreachable] {
            let t = tempfile::tempdir().unwrap();
            let (mut a, target) = setup(t.path(), usize::MAX);
            a.save_live(None).await.unwrap();
            let target_auth = CredentialDocument::read(&target.dir.join(".credentials.json")).unwrap();
            super::super::grant_binding::record(&target.dir, &target_auth, Some(1)).unwrap();
            Arc::get_mut(&mut a).unwrap().probe = Arc::new(Failing(error));
            a.switch_to(target.key).await.unwrap();
            assert!(CredentialDocument::read(&a.live.credentials).unwrap().same_lineage(&target_auth));
            assert!(!a.store.root.join("recovery/unclaimed").exists());
        }
    }
    #[tokio::test]
    async fn a_discarded_refresh_never_vouches_for_its_grant() {
        for marker in ["same", "unreadable"] {
            let t = tempfile::tempdir().unwrap();
            let (a, target, expired) = expired_target(t.path());
            super::super::grant_binding::record(&target.dir, &expired, Some(1)).unwrap();
            let path = target.dir.join(super::super::refresh::REFUSED_MARKER);
            if marker == "same" { write_atomic(&path, &serde_json::to_vec(&expired.value).unwrap()).unwrap(); } else { fs::write(&path, b"corrupt").unwrap(); }
            assert!(!a.vouched(&expired, &account_metadata::load(&target.dir).unwrap().claude_identity.unwrap(), 2_000));
            assert_eq!(a.switch_to(target.key).await, Err(AccountError::NeedsLogin));
        }
    }
    #[tokio::test]
    async fn a_signed_out_or_damaged_live_file_does_not_block_switching() {
        for damaged in [false, true] {
            let t = tempfile::tempdir().unwrap();
            let (a, target) = setup(t.path(), usize::MAX);
            let left: &[u8] = if damaged { b"{\"claudeAiOauth\":" } else { br#"{"mcpOAuth":{"kept":true}}"# };
            fs::write(&a.live.credentials, left).unwrap();
            a.switch_to(target.key).await.unwrap();
            assert!(a.verified(&a.live).await.unwrap().1.organization_uuid == "org-b");
            assert_eq!(read_object(&a.live.credentials).unwrap()["mcpOAuth"]["kept"] == true, !damaged);
            assert_eq!(a.store.root.join("recovery/unclaimed").exists(), damaged);
        }
    }
    #[tokio::test]
    async fn an_interrupted_switch_is_finished_by_the_next_one() {
        let t = tempfile::tempdir().unwrap();
        let (a, target) = setup(t.path(), usize::MAX);
        a.save_live(None).await.unwrap();
        let old = CredentialDocument::read(&a.live.credentials).unwrap();
        let old_id = old.identity(&a.live.global_config).unwrap();
        let next = CredentialDocument::read(&target.dir.join(".credentials.json")).unwrap();
        let next_id = account_metadata::load(&target.dir).unwrap().claude_identity.unwrap();
        let root = a.store.root.join("recovery/switch");
        Transaction::prepare_checked(&a.live, &target.dir.join(".credentials.json"), &target.dir.join("oauth-account.json"), &root,
            super::super::transaction::Expected { live: Live::Verified(&old, &old_id), target: (&next, &next_id) }).unwrap()
            .interrupt_after_credentials().unwrap_err();
        a.switch_to(target.key).await.unwrap();
        assert!(a.verified(&a.live).await.unwrap().1.organization_uuid == "org-b");
        assert!(!a.store.root.join("recovery/unclaimed").exists(), "both logins are already saved");
        for entry in crate::recovery::list(&a.store).unwrap() {
            crate::recovery::discard(&a.store, &entry.id, true).unwrap();
        }
    }
    #[tokio::test]
    async fn a_damaged_slot_does_not_block_the_other_accounts() {
        let t = tempfile::tempdir().unwrap();
        let (a, target) = setup(t.path(), usize::MAX);
        let active = a.save_live(None).await.unwrap();
        fs::write(target.dir.join(".credentials.json"), b"corrupt").unwrap();
        assert_eq!(a.switch_to(target.key.clone()).await, Err(AccountError::NeedsLogin));
        let again = profile(&t.path().join("again"), "org-b");
        a.store.save_claude(&again, None).unwrap();
        a.switch_to(target.key).await.unwrap();
        a.switch_to(active.key).await.unwrap();
    }
    #[tokio::test]
    async fn a_new_sign_in_replaces_only_a_dead_live_login() {
        for (dead, expired) in [(false, false), (true, false), (false, true)] {
            let t = tempfile::tempdir().unwrap();
            let (mut a, _) = setup(t.path(), usize::MAX);
            let active = a.save_live(None).await.unwrap();
            let mut live = read_object(&a.live.credentials).unwrap();
            if dead { live["fixtureOrg"] = "revoked".into(); }
            if expired { live["claudeAiOauth"]["expiresAt"] = 1_000.into(); }
            write_atomic(&a.live.credentials, &serde_json::to_vec(&live).unwrap()).unwrap();
            let mut signed_in = read_object(&active.dir.join(".credentials.json")).unwrap();
            signed_in["claudeAiOauth"]["accessToken"] = "synthetic-signed-in".into();
            signed_in["claudeAiOauth"]["refreshToken"] = "synthetic-signed-in-grant".into();
            let signed_in = CredentialDocument { value: signed_in };
            write_atomic(&active.dir.join(".credentials.json"), &serde_json::to_vec(&signed_in.value).unwrap()).unwrap();
            if expired { super::super::grant_binding::record(&active.dir, &CredentialDocument { value: live.clone() }, None).unwrap(); }
            Arc::get_mut(&mut a).unwrap().probe = Arc::new(Unproven("revoked"));
            a.renew_live(&active.key).await;
            assert_eq!(CredentialDocument::read(&a.live.credentials).unwrap().same_as(&signed_in), dead || expired, "{dead} {expired}");
        }
    }
    #[tokio::test]
    async fn an_older_live_login_never_replaces_a_newer_saved_one() {
        for newer_saved in [true, false] {
            let t = tempfile::tempdir().unwrap();
            let (a, target) = setup(t.path(), usize::MAX);
            let active = a.save_live(None).await.unwrap();
            let saved_path = active.dir.join(".credentials.json");
            let expiring = |path: &Path, name: &str, at: i64| {
                let mut value = read_object(path).unwrap();
                value["claudeAiOauth"]["accessToken"] = format!("synthetic-{name}").into();
                value["claudeAiOauth"]["refreshToken"] = format!("synthetic-{name}-grant").into();
                value["claudeAiOauth"]["expiresAt"] = at.into();
                write_atomic(path, &serde_json::to_vec(&value).unwrap()).unwrap();
                CredentialDocument { value }
            };
            let base = (crate::poller::unix_now() + 3600) * 1000;
            let saved = expiring(&saved_path, "saved", if newer_saved { base + 1000 } else { base });
            let live = expiring(&a.live.credentials, "live", if newer_saved { base } else { base + 1000 });
            let owner = live.identity(&a.live.global_config).unwrap();
            let expected = if newer_saved { &saved } else { &live };
            a.remember_live(&live, &owner).await;
            assert!(CredentialDocument::read(&saved_path).unwrap().same_as(expected), "poll {newer_saved}");
            a.switch_to(target.key).await.unwrap();
            assert!(CredentialDocument::read(&saved_path).unwrap().same_as(expected), "switch {newer_saved}");
            a.switch_to(active.key).await.unwrap();
            assert!(CredentialDocument::read(&a.live.credentials).unwrap().same_as(expected), "back {newer_saved}");
        }
    }
    #[tokio::test]
    async fn a_damaged_refresh_backup_of_one_account_keeps_the_proof_of_another() {
        let t = tempfile::tempdir().unwrap();
        let (a, target, expired) = expired_target(t.path());
        super::super::grant_binding::record(&target.dir, &expired, Some(1)).unwrap();
        let owner = account_metadata::load(&target.dir).unwrap();
        let identity = owner.claude_identity.unwrap();
        let dir = a.store.root.join("recovery/refresh").join(uuid::Uuid::new_v4().to_string());
        super::super::private_fs::private_dir(&dir).unwrap();
        fs::write(dir.join("predecessor"), b"corrupt").unwrap();
        for (id, vouched) in [(uuid::Uuid::new_v4(), true), (owner.id, false)] {
            write_atomic(&dir.join("manifest.json"), serde_json::json!({"version":1,"account_id":id,"state":"pending"}).to_string().as_bytes()).unwrap();
            assert_eq!(a.vouched(&expired, &identity, 2_000), vouched);
        }
        fs::remove_file(dir.join("manifest.json")).unwrap();
        assert!(a.vouched(&expired, &identity, 2_000), "never sent");
    }
    #[tokio::test]
    async fn missing_live_home_can_activate_a_verified_target() {
        let t = tempfile::tempdir().unwrap();
        let (a, target) = setup(t.path(), 0);
        let mut a = Arc::try_unwrap(a).ok().unwrap();
        a.live = ClaudePaths::resolve(&t.path().join("missing"), None, None).unwrap();
        let a = Arc::new(a);
        a.switch_to(target.key).await.unwrap();
        assert!(a.verified(&a.live).await.unwrap().1.organization_uuid == "org-b");
    }
    #[tokio::test]
    async fn target_identity_mismatch_refuses_without_touching_live() {
        let t = tempfile::tempdir().unwrap();
        let (a, target) = setup(t.path(), 0);
        let before = fs::read(&a.live.credentials).unwrap();
        let mut wrong = read_object(&target.dir.join(".credentials.json")).unwrap();
        wrong["fixtureOrg"] = "foreign".into();
        write_atomic(
            &target.dir.join(".credentials.json"),
            &serde_json::to_vec(&wrong).unwrap(),
        )
        .unwrap();
        assert_eq!(
            a.switch_to(target.key).await,
            Err(AccountError::UnknownIdentity)
        );
        assert!(fs::read(&a.live.credentials).unwrap() == before);
    }
    #[tokio::test]
    async fn leftovers_of_a_refresh_are_settled_before_activation() {
        for (own, answered, expected) in [(false, false, Ok(())), (true, true, Ok(())), (true, false, Err(AccountError::NeedsLogin))] {
            let t = tempfile::tempdir().unwrap();
            let (mut a, target) = setup(t.path(), usize::MAX);
            Arc::get_mut(&mut a).unwrap().sessions = Arc::new(SessionFixture(SessionState::Owned));
            let before = fs::read(&a.live.credentials).unwrap();
            let sent = CredentialDocument::read(&target.dir.join(".credentials.json")).unwrap();
            let issued = sent.successor(&serde_json::json!({"access_token":"synthetic-issued","refresh_token":"synthetic-issued-grant","expires_in":3600}), crate::poller::unix_now()).unwrap();
            let id = if own { account_metadata::load(&target.dir).unwrap().id } else { uuid::Uuid::new_v4() };
            let dir = a.store.root.join("recovery/refresh").join(uuid::Uuid::new_v4().to_string());
            super::super::private_fs::private_dir(&dir).unwrap();
            write_atomic(&dir.join("predecessor"), &serde_json::to_vec(&sent.value).unwrap()).unwrap();
            if answered { write_atomic(&dir.join("successor"), &serde_json::to_vec(&issued.value).unwrap()).unwrap(); }
            write_atomic(&dir.join("manifest.json"), serde_json::json!({"version":1,"account_id":id,"state":"pending"}).to_string().as_bytes()).unwrap();
            assert_eq!(a.switch_to(target.key).await, expected);
            let live = CredentialDocument::read(&a.live.credentials).unwrap();
            assert_eq!(live.bearer() == "synthetic-issued", answered);
            assert_eq!(dir.exists(), !answered);
            assert_eq!(fs::read(&a.live.credentials).unwrap() == before, expected.is_err());
        }
    }
}
