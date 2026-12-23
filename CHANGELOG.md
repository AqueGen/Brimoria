# Changelog

## [0.3.3](https://github.com/AqueGen/Brimoria/compare/v0.3.2...v0.3.3) (2026-12-23)


### Bug Fixes

* **login:** finish Claude and Codex sign-in in the browser without a code ([#27](https://github.com/AqueGen/Brimoria/issues/27)) ([88ad8a0](https://github.com/AqueGen/Brimoria/commit/88ad8a0ff9513158b36e9a2aa36efa1dee177597))
* saved accounts can always be switched to or say what to do ([#25](https://github.com/AqueGen/Brimoria/issues/25)) ([33067d4](https://github.com/AqueGen/Brimoria/commit/33067d494b75ac142bd7a867bd5ce0c68e57477e))
* **ui:** keep names, tabs and buttons whole in a narrow window ([#28](https://github.com/AqueGen/Brimoria/issues/28)) ([8caf477](https://github.com/AqueGen/Brimoria/commit/8caf4771745dcb19b22de300ec60aa9013268eb7))

## [0.3.2](https://github.com/AqueGen/Brimoria/compare/v0.3.1...v0.3.2) (2026-12-21)


### Bug Fixes

* **claude:** say when a leftover login backup blocks switching ([#22](https://github.com/AqueGen/Brimoria/issues/22)) ([210f3bf](https://github.com/AqueGen/Brimoria/commit/210f3bf9e3a93c2d1f83298d14400104572f8d63))
* **claude:** show last known limits and an unopened 5h window instead of no data ([#23](https://github.com/AqueGen/Brimoria/issues/23)) ([a2efc72](https://github.com/AqueGen/Brimoria/commit/a2efc72e5b7d40567b29aeaf7ecd5b3f297497f2))

## [0.3.1](https://github.com/AqueGen/Brimoria/compare/v0.3.0...v0.3.1) (2026-12-15)


### Bug Fixes

* **login:** let Claude sign-in finish in the CLI tab without a code ([#15](https://github.com/AqueGen/Brimoria/issues/15)) ([c5bd47d](https://github.com/AqueGen/Brimoria/commit/c5bd47d55f967813972830e8242f633e96a8589f))
* taskbar strip no longer blinks when switching apps ([#13](https://github.com/AqueGen/Brimoria/issues/13)) ([3f024bd](https://github.com/AqueGen/Brimoria/commit/3f024bd0bf47ea9ac836e1a6b0b3ad75e4fdf999))

## [0.3.0](https://github.com/AqueGen/Brimoria/compare/v0.2.0...v0.3.0) (2026-12-15)


### Features

* show the current limit in the tray icon and on the taskbar ([#10](https://github.com/AqueGen/Brimoria/issues/10)) ([5a1c8be](https://github.com/AqueGen/Brimoria/commit/5a1c8be5d1dae7f40aeefe97434433c6a1a8947e))
* taskbar strip shows the 5h and weekly limit of each provider ([#12](https://github.com/AqueGen/Brimoria/issues/12)) ([efe454d](https://github.com/AqueGen/Brimoria/commit/efe454d35bb810fafcc47b26e25ca1c12b6bc998))

## [0.2.0](https://github.com/AqueGen/Brimoria/compare/v0.1.0...v0.2.0) (2026-12-14)


### Features

* adaptive limit check interval for any plan size ([#9](https://github.com/AqueGen/Brimoria/issues/9)) ([75c188e](https://github.com/AqueGen/Brimoria/commit/75c188ef00d91e1122f25a5de0eafb8f92089b3d))
* show all switching settings at once ([#8](https://github.com/AqueGen/Brimoria/issues/8)) ([57eff4d](https://github.com/AqueGen/Brimoria/commit/57eff4d73ffc81ee542551e2753c1ddad0a876f7))


### Bug Fixes

* compact tray popup and tray menu above the taskbar ([#6](https://github.com/AqueGen/Brimoria/issues/6)) ([fb872ae](https://github.com/AqueGen/Brimoria/commit/fb872aef0d994e51a3704f4896279785b74a54a7))
* less noise - manual switch on unreadable limits, 5 min checks, one-time Codex restart notice ([#3](https://github.com/AqueGen/Brimoria/issues/3)) ([efe14da](https://github.com/AqueGen/Brimoria/commit/efe14da5d64c9d0b07486ac092cb9f3c47653773))
* tray shows the switch target without an active account and wraps the no-ready line ([#7](https://github.com/AqueGen/Brimoria/issues/7)) ([e47cdce](https://github.com/AqueGen/Brimoria/commit/e47cdce8eb5364f71b40f140921ff48c97759e02))

## 0.1.0 (2026-12-05)


### Features

* Brimoria, a tray app that switches Claude Code and Codex accounts ([d2fe6b2](https://github.com/AqueGen/brimoria/commit/d2fe6b2ffa3a77c8ee45bfb0ebbd98e712a822f2))
