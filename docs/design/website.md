# Brimoria website

## Intent

A public landing page at `https://aquegen.github.io/brimoria/` for people who hear about Brimoria for the first time, for example from a post or a chat link. The page explains what Brimoria does, shows it, and gives a download of the latest version for the visitor's system.

## Goals

- Explain the problem in one screen: several Claude Code or Codex accounts, limits run out, switching by hand is slow.
- Show the app: main window, tray popup and taskbar strip, with fictional accounts only.
- Download buttons for the latest release: Windows installer (`*_x64-setup.exe`, with `.msi` as a second link) and macOS (`*_aarch64.dmg`, `*_x64.dmg`).
- Install notes from the README: SmartScreen "Run anyway" and the macOS "Open Anyway" step, because the builds are not signed.
- Privacy section from the README: credentials stay local, no telemetry.
- English, Ukrainian and Russian with a switcher. Default is the browser language, then English. The choice is kept in `localStorage`.

## Non-goals

- No blog, docs site, changelog page or analytics. The changelog link goes to GitHub Releases.
- No custom domain for now.
- No change to the app or to the release process.

## Approaches

- A: plain static HTML, CSS and a small JS file in `site/`, deployed by a GitHub Pages workflow. No build step and no new dependency. Picked.
- B: a Vite multi-page entry next to the app. It would let the site reuse app CSS, but it ties the site build to the app toolchain for little gain.
- C: a static site generator (Astro, VitePress). Too much machinery for one page.

Download links (owner decision): the page calls `https://api.github.com/repos/AqueGen/brimoria/releases/latest` and fills the buttons with the matching asset URLs and the version number. If the call fails (rate limit of 60 requests per hour per IP, offline, no matching asset) the buttons link to `https://github.com/AqueGen/brimoria/releases/latest`, so a download always works. The rejected option B baked links in at release time and needed a new release-workflow step.

## Design

- Files: `site/index.html`, `site/style.css`, `site/app.js`, `site/i18n.js` (three dictionaries), `site/img/*.png`, `site/favicon` from the app icon.
- Page order: hero (name, one-line pitch, primary download button for the detected OS, secondary "other platforms" link, version), the problem in three short points, screenshots, features (from the README list), install steps per OS, privacy, footer (GitHub repo, licence, releases).
- OS detection from `navigator.userAgentData.platform` or `navigator.userAgent`. Windows and macOS each get their own primary button. Linux and phones see both buttons and a note that Brimoria is for Windows and macOS. The macOS note says that Claude Code account management is Windows-only (README).
- Look: dark theme with the app's colours (`src/redesign.css` tokens copied as values), system font stack, no external fonts or scripts. Works without JS: the static HTML holds the English text and the releases fallback links.
- Text in `i18n.js` uses `data-i18n` keys. `<html lang>` follows the chosen language.
- Screenshots: rendered from the app's dev build in a browser with the built-in mock data (fictional accounts such as darya@example.com), at 1.5x scale, saved as PNG. The tray popup and the taskbar strip come from `popup.html` and `taskbar.html` in the same dev build.
- Deploy: `.github/workflows/pages.yml` on push to `main` with `paths: site/**` and on `workflow_dispatch`. It uses `actions/configure-pages`, `actions/upload-pages-artifact` (path `site`) and `actions/deploy-pages`, with `pages: write` and `id-token: write`. The repository Pages source is set to "GitHub Actions" once.
- The README gets a link to the site.

## Review results (Codex and Fable, 2026-12-15)

Both reviewers agreed with the approach. Their findings are folded in below.

- Mac: CPU type cannot be detected (Safari and Firefox on Apple Silicon report Intel; iPad Safari reports macOS). macOS shows two equal buttons, "Apple Silicon" and "Intel", with a hint (Apple menu > About This Mac). Detection only orders the choices. Linux, phones and unknown platforms see all choices.
- Asset matching: a pure function, `endsWith` on the full suffix (`_x64-setup.exe`, `_x64_en-US.msi`, `_aarch64.dmg`, `_x64.dmg`), exactly one match each, link from `browser_download_url`, accepted only if it starts with `https://github.com/AqueGen/`. Each button resolves on its own. Version from `tag_name`. File name and size are shown next to each button.
- Fallback: every button is a working `releases/latest` link in the static HTML and is upgraded in place. The fetch checks `response.ok` and `Array.isArray(assets)`, times out after 5 s, and on failure leaves the links as they are and hides the version. The resolved links are cached in `sessionStorage` for one hour. A "View all releases on GitHub" link stays visible.
- DOM: API data goes in only through `href` and `textContent`, never `innerHTML`.
- Language: a saved valid choice, then the first entry of `navigator.languages` whose primary subtag is `en`, `uk` or `ru`, then English. Storage access is in try/catch. The language script runs in `<head>` before the body, so the page shows no English flash. It sets `<html lang>`, the title, the meta description, `alt` and `aria-label`. Open Graph tags stay English. A `node --test` check compares the three dictionaries' key sets and the `data-i18n` keys in `index.html`, and tests asset matching on the v0.3.0 asset list.
- Copy: the macOS "Codex accounts only" note sits next to the Mac buttons. The taskbar strip is captioned as a Windows 11 feature. The footer says Brimoria is an independent project, not affiliated with Anthropic or OpenAI, with no vendor logos. The privacy text says Brimoria itself has no telemetry; the site has no analytics, and GitHub Pages logs visitor IP addresses. The SmartScreen and Gatekeeper steps keep the README wording and note that in-app updates are signed.
- Screenshots: from the Vite dev build in a plain browser with a fresh profile, never from `pnpm tauri dev`, with explicit `?state=` values that show both Claude Code and Codex accounts. Shot in English once, with translated captions. Every PNG is checked for any address that is not `example.*` before commit.
- Theme: dark only, `color-scheme: dark`, the dark half of each `light-dark()` token in `src/redesign.css`. Real buttons and links for the language switcher, visible focus, `alt` on every image, and an `og:image` for link previews.
- Pages workflow: `contents: read`, `pages: write`, `id-token: write`, the `github-pages` environment, `concurrency: pages`, path filter `site/**` and `.github/workflows/pages.yml`, actions pinned to exact tags, dispatch from `main` only. All asset paths are relative. Before the first run, Pages is switched to the "GitHub Actions" source once with `gh api -X POST repos/AqueGen/Brimoria/pages -f build_type=workflow`. The README link is added after a smoke test of the deployed URL. The repository name is `Brimoria` with a capital B, so the real URL comes from the deploy output.
- Release flow: site PRs use `docs(site):` titles, so release-please does not cut an app release for them. CI path filters stay as they are for now.

## Left to the builder

- Exact copy wording within the README facts. No claims the README does not support.
- Layout details, checked by the ui-visual-gate at 1440 px and 375 px in all three languages.
