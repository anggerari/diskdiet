# Changelog

## [0.1.0-beta.8](https://github.com/anggerari/diskdiet/compare/v0.1.0-beta.7...v0.1.0-beta.8) (2026-12-02)


### Features

* archive old projects to .tar.zst (diskdiet archive / unarchive), undoable ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))
* clean log files and crash reports older than 30 days ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))
* clean safe items before the disk fills up (clean_before_full) ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))
* find installers whose app is already installed (--installers) ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))
* find old screenshots and screen recordings (--screenshots) ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))
* find similar photos (diskdiet dupes --similar) ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))
* find virtual machines not started in a while (--vms), with notes for UTM, OrbStack and Docker.raw ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))
* list old toolchain versions (nvm, fnm, pyenv, rustup, goenv, gvm, SDKMAN!) and keep the default and pinned ones ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))
* MCP server for AI assistants (diskdiet mcp) ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))
* Raycast extension ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))
* show which folders grew since an earlier scan (diskdiet diff) ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))


### Bug Fixes

* **release:** build both Mac targets on one runner, fall back to Intel when no runner is free, check assets before updating the tap ([65b958d](https://github.com/anggerari/diskdiet/commit/65b958da5936b68c40ab60c9314367561910cd4b))

## [0.1.0-beta.7](https://github.com/anggerari/diskdiet/compare/v0.1.0-beta.6...v0.1.0-beta.7) (2026-12-01)


### Features

* duplicates, apps, personal files, forecast, reports, watch, Linux tray and a reworked app ([#21](https://github.com/anggerari/diskdiet/issues/21)) ([97b509e](https://github.com/anggerari/diskdiet/commit/97b509e7ab2eeb9285f4de4ef9681841bed67d6e))

## [0.1.0-beta.6](https://github.com/anggerari/diskdiet/compare/v0.1.0-beta.5...v0.1.0-beta.6) (2026-11-30)


### Features

* "Never show this again" with Settings → Hidden items and keep_docker ([ff62eb4](https://github.com/anggerari/diskdiet/commit/ff62eb4f70572a30d00e24c5e07cffe8a8389d61))
* AI section for models and AI coding tools (caches, old versions, old chat history) ([ff62eb4](https://github.com/anggerari/diskdiet/commit/ff62eb4f70572a30d00e24c5e07cffe8a8389d61))
* Explore view, a read-only map of what takes up space ([ff62eb4](https://github.com/anggerari/diskdiet/commit/ff62eb4f70572a30d00e24c5e07cffe8a8389d61))
* macOS menu bar icon with free space and quick cleanup ([ff62eb4](https://github.com/anggerari/diskdiet/commit/ff62eb4f70572a30d00e24c5e07cffe8a8389d61))
* notification after automatic cleans (--notify, notify_after_clean) ([ff62eb4](https://github.com/anggerari/diskdiet/commit/ff62eb4f70572a30d00e24c5e07cffe8a8389d61))
* report space stuck in Docker Desktop's disk file ([ff62eb4](https://github.com/anggerari/diskdiet/commit/ff62eb4f70572a30d00e24c5e07cffe8a8389d61))
* set up automatic cleanup from the app's Settings ([ff62eb4](https://github.com/anggerari/diskdiet/commit/ff62eb4f70572a30d00e24c5e07cffe8a8389d61))
* Xcode and Android leftovers (simulators, emulators, system images, old SDK and Gradle versions) ([ff62eb4](https://github.com/anggerari/diskdiet/commit/ff62eb4f70572a30d00e24c5e07cffe8a8389d61))

## [0.1.0-beta.5](https://github.com/anggerari/diskdiet/compare/v0.1.0-beta.4...v0.1.0-beta.5) (2026-11-28)


### Features

* daily update notice in the app ([be058fa](https://github.com/anggerari/diskdiet/commit/be058fa3c8f559e3b684af7dba332d611095018b))
* Debian package for Linux with the desktop app ([be058fa](https://github.com/anggerari/diskdiet/commit/be058fa3c8f559e3b684af7dba332d611095018b))
* first-run welcome screen in the app ([be058fa](https://github.com/anggerari/diskdiet/commit/be058fa3c8f559e3b684af7dba332d611095018b))
* undo cleans that used the Trash (diskdiet undo, Undo button, ⌘Z) ([be058fa](https://github.com/anggerari/diskdiet/commit/be058fa3c8f559e3b684af7dba332d611095018b))


### Bug Fixes

* a stuck Docker can no longer hang a scan ([be058fa](https://github.com/anggerari/diskdiet/commit/be058fa3c8f559e3b684af7dba332d611095018b))

## [0.1.0-beta.4](https://github.com/anggerari/diskdiet/compare/v0.1.0-beta.3...v0.1.0-beta.4) (2026-11-28)


### Features

* bundle the diskdiet CLI in Disk Diet.app and link it from the cask ([#11](https://github.com/anggerari/diskdiet/issues/11)) ([cdb21dc](https://github.com/anggerari/diskdiet/commit/cdb21dc6fa0ccb4f4d371a0f53c376441e32da98))

## [0.1.0-beta.3](https://github.com/anggerari/diskdiet/compare/v0.1.0-beta.2...v0.1.0-beta.3) (2026-11-27)


### Features

* collapsible folder tree in the Projects view ([#10](https://github.com/anggerari/diskdiet/issues/10)) ([6290f1b](https://github.com/anggerari/diskdiet/commit/6290f1b0e5e3a7f13c35d3bf20521bed5ad2a355))
* Disk Diet app name, app icon, review filter and smoother progress ([#7](https://github.com/anggerari/diskdiet/issues/7)) ([50e8523](https://github.com/anggerari/diskdiet/commit/50e852345dad75478971b3a14642b093a3005589))


### Bug Fixes

* smart cache cleanup works from the app and falls back if it can't ([#8](https://github.com/anggerari/diskdiet/issues/8)) ([c38b103](https://github.com/anggerari/diskdiet/commit/c38b103d44941cc691a7e5c4c66d3b4f7d70a2d4))

## [0.1.0-beta.2](https://github.com/anggerari/diskdiet/compare/v0.1.0-beta.1...v0.1.0-beta.2) (2026-11-27)


### Features

* redesigned desktop app and README ([#4](https://github.com/anggerari/diskdiet/issues/4)) ([681ff6e](https://github.com/anggerari/diskdiet/commit/681ff6ed37b51f04de1bb1dfc08dd626d713f3a2))


### Bug Fixes

* installer no longer depends on the GitHub API ([#6](https://github.com/anggerari/diskdiet/issues/6)) ([cbf4c15](https://github.com/anggerari/diskdiet/commit/cbf4c159468f322fd91605a91f12e3652b765a46))

## [0.1.0-beta.1](https://github.com/anggerari/diskdiet/compare/v0.1.0-beta.0...v0.1.0-beta.1) (2026-11-27)


### Features

* desktop app, git-aware safety, trash mode, big files, alerts and semantic releases ([#1](https://github.com/anggerari/diskdiet/issues/1)) ([276e083](https://github.com/anggerari/diskdiet/commit/276e0838ae9c9eee485a1b271a4e0e49792268f2))
* Homebrew tap anggerari/diskdiet with formula and desktop app cask ([#3](https://github.com/anggerari/diskdiet/issues/3)) ([351ae2b](https://github.com/anggerari/diskdiet/commit/351ae2b50cb601f28898e0198bf0f884c8fbdbdc))
