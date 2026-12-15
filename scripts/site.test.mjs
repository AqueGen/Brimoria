import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { pickAssets, detectOs } from "../site/release.js";
import { pickLang } from "../site/lang.js";
import { DICT } from "../site/i18n.js";

const base = "https://github.com/AqueGen/Brimoria/releases/download/v0.3.0/";
const names = [
  "Brimoria_0.3.0_aarch64.app.tar.gz", "Brimoria_0.3.0_aarch64.app.tar.gz.sig", "Brimoria_0.3.0_aarch64.dmg",
  "Brimoria_0.3.0_x64-setup.exe", "Brimoria_0.3.0_x64-setup.exe.sig", "Brimoria_0.3.0_x64.app.tar.gz",
  "Brimoria_0.3.0_x64.app.tar.gz.sig", "Brimoria_0.3.0_x64.dmg", "Brimoria_0.3.0_x64_en-US.msi",
  "Brimoria_0.3.0_x64_en-US.msi.sig", "latest.json",
];
const release = { tag_name: "v0.3.0", assets: names.map((name, i) => ({ name, size: 1000 + i, browser_download_url: base + name })) };

test("pickAssets finds the four installers and the version", () => {
  const r = pickAssets(release);
  assert.equal(r.version, "0.3.0");
  assert.equal(r.exe.name, "Brimoria_0.3.0_x64-setup.exe");
  assert.equal(r.msi.name, "Brimoria_0.3.0_x64_en-US.msi");
  assert.equal(r.dmgArm.name, "Brimoria_0.3.0_aarch64.dmg");
  assert.equal(r.dmgIntel.name, "Brimoria_0.3.0_x64.dmg");
  assert.equal(r.exe.url, base + "Brimoria_0.3.0_x64-setup.exe");
  assert.equal(r.exe.size, 1003);
});

test("pickAssets leaves a missing installer null and keeps the rest", () => {
  const r = pickAssets({ ...release, assets: release.assets.filter((a) => !a.name.endsWith(".msi")) });
  assert.equal(r.msi, null);
  assert.ok(r.exe);
});

test("pickAssets rejects links outside the project", () => {
  const assets = release.assets.map((a) => a.name.endsWith("-setup.exe") ? { ...a, browser_download_url: "https://evil.example/x.exe" } : a);
  assert.equal(pickAssets({ ...release, assets }).exe, null);
});

test("pickAssets rejects ambiguous matches", () => {
  const extra = { name: "Brimoria_0.2.0_x64-setup.exe", size: 1, browser_download_url: base + "Brimoria_0.2.0_x64-setup.exe" };
  assert.equal(pickAssets({ ...release, assets: [...release.assets, extra] }).exe, null);
});

test("pickAssets keeps installers when the tag has build metadata", () => {
  const r = pickAssets({ ...release, tag_name: "v0.3.0+build.1" });
  assert.equal(r.version, "0.3.0+build.1");
  assert.ok(r.exe);
  assert.equal(pickAssets({ ...release, tag_name: "v0.3.0-rc.1+build.1" }).version, "0.3.0-rc.1+build.1");
  assert.equal(pickAssets({ ...release, tag_name: "nightly" }).version, null);
  assert.ok(pickAssets({ ...release, tag_name: "nightly" }).exe);
});

test("pickAssets returns nothing for an error payload", () => {
  assert.deepEqual(pickAssets({ message: "API rate limit exceeded" }), { version: null, exe: null, msi: null, dmgArm: null, dmgIntel: null });
  assert.deepEqual(pickAssets(null), { version: null, exe: null, msi: null, dmgArm: null, dmgIntel: null });
});

test("detectOs", () => {
  assert.equal(detectOs({ userAgent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)" }), "windows");
  assert.equal(detectOs({ userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", maxTouchPoints: 0 }), "mac");
  assert.equal(detectOs({ userAgent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)", maxTouchPoints: 5 }), "other");
  assert.equal(detectOs({ userAgent: "Mozilla/5.0 (Linux; Android 14)" }), "other");
  assert.equal(detectOs({ userAgent: "", userAgentData: { platform: "Windows" } }), "windows");
});

test("pickLang", () => {
  assert.equal(pickLang("ru", ["en"]), "ru");
  assert.equal(pickLang("xx", ["uk-UA", "en"]), "uk");
  assert.equal(pickLang(null, ["be", "ru"]), "ru");
  assert.equal(pickLang(null, ["be"]), "en");
  assert.equal(pickLang(null, undefined), "en");
});

test("dictionaries match each other and the page", () => {
  const keys = (o) => Object.keys(o).sort();
  assert.deepEqual(keys(DICT.uk), keys(DICT.en));
  assert.deepEqual(keys(DICT.ru), keys(DICT.en));
  const html = readFileSync(new URL("../site/index.html", import.meta.url), "utf8");
  const used = [...html.matchAll(/data-i18n(?:-[a-z-]+)?="([^"]+)"/g)].map((m) => m[1]);
  assert.ok(used.length > 10);
  for (const k of used) assert.ok(k in DICT.en, `missing key ${k}`);
});
