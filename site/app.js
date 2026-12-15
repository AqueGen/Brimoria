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

function showRelease(r) {
  for (const a of document.querySelectorAll("[data-asset]")) {
    const asset = r[a.dataset.asset];
    if (!asset) continue;
    a.href = asset.url;
    a.querySelector(".file").textContent = [asset.name, formatSize(asset.size)].filter(Boolean).join("\n");
  }
  if (r.version) {
    document.getElementById("version").textContent = r.version;
    document.querySelector(".version").classList.add("ready");
  }
}

async function loadRelease() {
  try {
    const cached = JSON.parse(storage("sessionStorage", CACHE_KEY) ?? "null");
    if (cached && Date.now() - cached.at < CACHE_MS) return cached.release;
  } catch { /* fall through to the network */ }
  const response = await fetch(API, { signal: AbortSignal.timeout(5000), headers: { Accept: "application/vnd.github+json" } });
  if (!response.ok) return null;
  const release = pickAssets(await response.json());
  if (release.version) storage("sessionStorage", CACHE_KEY, JSON.stringify({ at: Date.now(), release }));
  return release;
}

applyLang(pickLang(storage("localStorage", LANG_KEY), navigator.languages));
for (const b of document.querySelectorAll("[data-lang]")) {
  b.addEventListener("click", () => {
    if (!LANGS.includes(b.dataset.lang)) return;
    storage("localStorage", LANG_KEY, b.dataset.lang);
    applyLang(b.dataset.lang);
  });
}
root.dataset.os = detectOs(navigator);
const failed = () => {
  document.querySelector(".dl-status").hidden = false;
  for (const f of document.querySelectorAll("[data-asset] .file")) f.dataset.i18n = "dl.onGitHub";
  applyLang(root.lang);
};
loadRelease().then((r) => (r?.version ? showRelease(r) : failed())).catch(failed);
