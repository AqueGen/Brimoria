import { DICT } from "./i18n.js";
import { LANGS, pickLang } from "./lang.js";
import { detectOs, formatSize, pickAssets } from "./release.js";

const API = "https://api.github.com/repos/AqueGen/Brimoria/releases/latest";
const LANG_KEY = "brimoria-site-lang";
const CACHE_KEY = "brimoria-site-release";
const CACHE_MS = 3600_000;
const root = document.documentElement;

function storage(kind, key, value) {
  try {
    const s = window[kind];
    if (value === undefined) return s.getItem(key);
    s.setItem(key, value);
  } catch { return null; }
  return null;
}

function applyLang(lang) {
  const dict = DICT[lang];
  root.lang = lang;
  for (const el of document.querySelectorAll("[data-i18n]")) el.textContent = dict[el.dataset.i18n];
  for (const el of document.querySelectorAll("[data-i18n-alt]")) el.alt = dict[el.dataset.i18nAlt];
  for (const el of document.querySelectorAll("[data-i18n-content]")) el.content = dict[el.dataset.i18nContent];
  for (const el of document.querySelectorAll("[data-i18n-aria-label]")) el.setAttribute("aria-label", dict[el.dataset.i18nAriaLabel]);
  for (const b of document.querySelectorAll("[data-lang]")) b.setAttribute("aria-pressed", String(b.dataset.lang === lang));
  root.classList.remove("i18n-pending");
}

const KINDS = ["exe", "msi", "dmgArm", "dmgIntel"];

function showRelease(r) {
  for (const a of document.querySelectorAll("[data-asset]")) {
    const asset = r?.[a.dataset.asset];
    const file = a.querySelector(".file");
    if (asset) {
      a.href = asset.url;
      delete file.dataset.i18n;
      file.textContent = [asset.name, formatSize(asset.size)].filter(Boolean).join("\n");
    } else {
      file.dataset.i18n = "dl.onGitHub";
    }
  }
  if (r?.version) {
    document.getElementById("version").textContent = r.version;
    document.querySelector(".version").classList.add("ready");
  }
  document.querySelector(".dl-status").hidden = KINDS.some((k) => r?.[k]);
  applyLang(root.lang);
}

function slim(json) {
  return {
    tag_name: json?.tag_name,
    assets: Array.isArray(json?.assets) ? json.assets.filter((a) => a && typeof a === "object").map(({ name, size, browser_download_url }) => ({ name, size, browser_download_url })) : null,
  };
}

async function loadRelease() {
  try {
    const cached = JSON.parse(storage("sessionStorage", CACHE_KEY) ?? "null");
    if (cached && Date.now() - cached.at < CACHE_MS) {
      const release = pickAssets(cached.raw);
      if (KINDS.some((k) => release[k])) return release;
    }
  } catch { /* fall through to the network */ }
  const abort = new AbortController();
  const timer = setTimeout(() => abort.abort(), 5000);
  try {
    const response = await fetch(API, { signal: abort.signal, headers: { Accept: "application/vnd.github+json" } });
    if (!response.ok) return null;
    const raw = slim(await response.json());
    const release = pickAssets(raw);
    if (KINDS.some((k) => release[k])) storage("sessionStorage", CACHE_KEY, JSON.stringify({ at: Date.now(), raw }));
    return release;
  } finally {
    clearTimeout(timer);
  }
}

const languages = navigator.languages?.length ? navigator.languages : [navigator.language];
applyLang(pickLang(storage("localStorage", LANG_KEY), languages));
for (const b of document.querySelectorAll("[data-lang]")) {
  b.addEventListener("click", () => {
    if (!LANGS.includes(b.dataset.lang)) return;
    storage("localStorage", LANG_KEY, b.dataset.lang);
    applyLang(b.dataset.lang);
  });
}
root.dataset.os = detectOs(navigator);
loadRelease().then(showRelease, () => showRelease(null));
