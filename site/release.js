export const RELEASES = "https://github.com/AqueGen/Brimoria/releases/latest";
const TRUSTED = "https://github.com/AqueGen/";
const SUFFIX = { exe: "_x64-setup.exe", msi: "_x64_en-US.msi", dmgArm: "_aarch64.dmg", dmgIntel: "_x64.dmg" };

export function pickAssets(release) {
  const assets = Array.isArray(release?.assets) ? release.assets : null;
  const out = { version: null, exe: null, msi: null, dmgArm: null, dmgIntel: null };
  if (!assets) return out;
  for (const [key, suffix] of Object.entries(SUFFIX)) {
    const hits = assets.filter((a) => typeof a?.name === "string" && a.name.startsWith("Brimoria_") && a.name.endsWith(suffix));
    const url = hits[0]?.browser_download_url;
    if (hits.length === 1 && typeof url === "string" && url.startsWith(TRUSTED)) {
      out[key] = { url, name: hits[0].name, size: Number(hits[0].size) || 0 };
    }
  }
  const tag = typeof release.tag_name === "string" ? release.tag_name.replace(/^v/, "") : "";
  if (/^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$/.test(tag) && Object.values(out).some(Boolean)) out.version = tag;
  return out;
}

export function detectOs(nav) {
  const platform = nav?.userAgentData?.platform ?? "";
  const ua = nav?.userAgent ?? "";
  if (/android|iphone|ipad|ipod/i.test(ua)) return "other";
  if (/^windows$/i.test(platform) || /windows nt/i.test(ua)) return "windows";
  if (/^macos$/i.test(platform) || /macintosh|mac os x/i.test(ua)) return (nav.maxTouchPoints ?? 0) > 1 ? "other" : "mac";
  return "other";
}

export function formatSize(bytes) {
  return bytes > 0 ? `${(bytes / 1048576).toFixed(1)} MB` : "";
}
