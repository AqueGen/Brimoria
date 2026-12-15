export const LANGS = ["en", "uk", "ru"];

export function pickLang(saved, languages) {
  if (LANGS.includes(saved)) return saved;
  for (const tag of languages ?? []) {
    const primary = String(tag).toLowerCase().split("-")[0];
    if (LANGS.includes(primary)) return primary;
  }
  return "en";
}
