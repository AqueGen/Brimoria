use std::collections::BTreeSet;

const LIB: &str = include_str!("lib.rs");
const FIXTURE: &str = include_str!("visual_fixture.rs");
const BUILD: &str = include_str!("../build.rs");
const DEFAULT: &str = include_str!("../capabilities/default.json");
const POPUP: &str = include_str!("../capabilities/popup.json");
const FIXTURE_CAP: &str = include_str!("../capabilities/visual-fixture.json");
const TASKBAR: &str = include_str!("../capabilities/taskbar.json");

fn handler_names(src: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for part in src.split("generate_handler![").skip(1) {
        let body = &part[..part.find(']').unwrap()];
        for item in body.split(',').map(str::trim).filter(|i| !i.is_empty()) {
            names.insert(item.rsplit("::").next().unwrap().to_string());
        }
    }
    names
}

fn manifest_names() -> BTreeSet<String> {
    let body = &BUILD[BUILD.find("commands(&[").unwrap()..];
    let body = &body[..body.find("])").unwrap()];
    body.split('"').skip(1).step_by(2).map(String::from).collect()
}

fn json(src: &str) -> serde_json::Value {
    serde_json::from_str(src).unwrap()
}

fn strings(value: &serde_json::Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
}

#[test]
fn every_registered_command_is_in_the_manifest() {
    let mut registered = handler_names(LIB);
    registered.extend(handler_names(FIXTURE));
    let mut manifest = manifest_names();
    assert!(manifest.remove("taskbar_view") && manifest.remove("taskbar_click"));
    assert_eq!(registered, manifest);
}

#[test]
fn taskbar_capability_is_exact() {
    let cap = json(TASKBAR);
    assert_eq!(strings(&cap["windows"]), ["taskbar"]);
    assert_eq!(strings(&cap["permissions"]), ["allow-taskbar-view", "allow-taskbar-click"]);
    for other in [DEFAULT, POPUP, FIXTURE_CAP] {
        assert!(!strings(&json(other)["windows"]).contains(&"taskbar".to_string()));
        assert!(!other.contains("allow-taskbar"));
    }
}

#[test]
fn main_and_popup_keep_every_command() {
    let cap = json(DEFAULT);
    assert_eq!(strings(&cap["windows"]), ["main", "popup"]);
    let granted: BTreeSet<String> = strings(&cap["permissions"]).into_iter().collect();
    for name in handler_names(LIB) {
        assert!(granted.contains(&format!("allow-{}", name.replace('_', "-"))), "{name}");
    }
}
