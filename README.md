<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
    <img src="docs/logo-light.svg" alt="Disk Diet" width="360">
  </picture>
</p>

<h3 align="center">Put your storage on a diet.</h3>

<p align="center">
  You build fast with AI. Your storage fills up just as fast.<br>
  Disk Diet finds the <code>node_modules</code>, build folders, package caches and Docker leftovers eating your storage,<br>
  shows you what each one costs, and lets you pick what goes. CLI + a small native desktop app, written in Rust.
</p>

<p align="center">
  <a href="https://github.com/anggerari/diskdiet/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/anggerari/diskdiet/ci.yml?branch=main&style=flat-square&label=CI"></a>
  <a href="https://github.com/anggerari/diskdiet/releases"><img alt="Release" src="https://img.shields.io/github/v/release/anggerari/diskdiet?include_prereleases&style=flat-square&label=release&color=1f8a4c"></a>
  <img alt="Status: beta" src="https://img.shields.io/badge/status-beta-d9a23a?style=flat-square">
  <a href="https://github.com/anggerari/homebrew-diskdiet"><img alt="Homebrew" src="https://img.shields.io/badge/homebrew-anggerari%2Fdiskdiet-1f8a4c?style=flat-square&logo=homebrew&logoColor=white"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/macOS%20%7C%20Linux-555?style=flat-square">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-555?style=flat-square"></a>
</p>

<p align="center">
  <b>
    <a href="#install">Install</a> ·
    <a href="#why-diskdiet-exists">Why</a> ·
    <a href="#desktop-app">Desktop app</a> ·
    <a href="#cli">CLI</a> ·
    <a href="#what-it-finds">What it finds</a> ·
    <a href="#safety">Safety</a> ·
    <a href="https://github.com/anggerari/diskdiet/releases">Download</a>
  </b>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="docs/screenshot-light.png">
    <img src="docs/screenshot.png" alt="diskdiet desktop app: projects, caches and Docker leftovers sorted by size" width="900">
  </picture>
</p>

> **Beta.** diskdiet works and is tested, but it is still young. Read the list before you delete, and report anything odd in [Issues](https://github.com/anggerari/diskdiet/issues).

## Why diskdiet exists

**You keep shipping with AI, and you forgot your storage is almost dead.**

AI coding tools made building ridiculously fast. An agent scaffolds a new app in minutes. Every task gets its own git worktree. Every worktree runs its own `npm install`. Every experiment pulls a fresh Docker image, every prototype builds a fresh `target/`, and then everyone moves on to the next idea.

The code gets reviewed. The leftovers never do.

A few weeks later your 256 GB or 512 GB laptop says *"Your disk is almost full"*. Builds slow down. Docker refuses to start. You end up digging through `~/Library` at midnight, trying to remember which of 40 `node_modules` folders still matter.

The fix is scattered across a dozen tools: `npm cache clean`, `docker system prune`, `cargo clean`, deleting Xcode's DerivedData by hand, `brew cleanup`… Each one cleans its own corner, and none of them shows you the whole picture.

**diskdiet puts it all on one screen:**

- **See**: one scan lists every project artifact, package-manager cache, Docker image, container and volume, and big forgotten file, sorted by size.
- **Choose**: you decide what goes. Nothing is deleted until you pick it and confirm, and projects with uncommitted work are flagged.
- **Stay lean**: an optional background job cleans projects you haven't touched in weeks and warns you before storage runs out.

Everything in the project and cache categories can be regenerated (`npm install`, `cargo build`, `docker pull`). You trade a few minutes of re-downloading for gigabytes back today.

## Install

**Prebuilt binaries** (macOS Apple Silicon / Intel, Linux x86_64):

```sh
curl -fsSL https://raw.githubusercontent.com/anggerari/diskdiet/main/install.sh | sh
```

This installs `diskdiet` (CLI) and `diskdiet-gui` (desktop app) into `~/.local/bin`. Each release also includes the **Disk Diet** app for macOS as a zip. The app is not notarized yet, so if you download it by hand, right-click it and choose **Open** the first time. The Homebrew cask handles this for you.

**Homebrew** (macOS and Linux):

```sh
brew install --cask anggerari/diskdiet/diskdiet    # macOS: "Disk Diet" app + the diskdiet command
brew install anggerari/diskdiet/diskdiet           # command line only (macOS and Linux)
```

Pick one. The cask puts **Disk Diet.app** in /Applications and links the `diskdiet` command onto your PATH, so you get both. The formula is for Linux, or if you only want the terminal tool. Installing both makes Homebrew stop with "already a binary at …/bin/diskdiet". To switch to the app, run `brew uninstall anggerari/diskdiet/diskdiet` first.

**Debian / Ubuntu** (x86_64): every release has a `.deb` with both commands, the **Disk Diet** app in your app menu, and its icon. Download it from [Releases](https://github.com/anggerari/diskdiet/releases), then:

```sh
sudo apt install ./diskdiet_*_amd64.deb
```

**From source** (Rust toolchain from [rustup.rs](https://rustup.rs)):

```sh
git clone https://github.com/anggerari/diskdiet && cd diskdiet
make install        # CLI only
make install-gui    # CLI + desktop app
make app            # macOS: build "dist/Disk Diet.app"
```

## Desktop app

The app is called **Disk Diet**. Open it from Applications, Spotlight or Launchpad, or from a terminal:

```sh
diskdiet-gui                 # open the app
diskdiet-gui --scan ~/code   # open and start scanning right away
```

It's a single native binary of a few megabytes, with no browser engine inside. It follows your system's light or dark theme.

- **A short welcome on first launch**: what "selected" and "needs a look" mean, which folders to scan, and whether to use the Trash.
- **Everything on one screen**, grouped into Projects, Caches, AI, Docker and Big files, with collapsible groups and counts in the sidebar. A bar on top splits your disk by what can be cleaned, with a one-line forecast ("at this rate you'll be below 20 GB in about 2 weeks").
- **Find** more space in its own sections, each turned on with one click and never selected for you:
  - **Duplicates**: identical files in Downloads, Desktop, Documents, Pictures and Movies, compared by content. The newest copy is kept; right-click a copy to **Keep this copy instead**.
  - **Apps**: apps you haven't opened in 90 days (with their support files), and what deleted apps left in `~/Library`.
  - **Personal**: iPhone/iPad backups with device name and date, Mail and Messages attachments (shown only), and Time Machine local snapshots, which macOS can thin. If macOS protects these, a card takes you to **Full Disk Access**.
  - **Virtual machines**: Parallels and VirtualBox machines you haven't started in 30 days, a note on where UTM and OrbStack keep theirs, and how to shrink Docker Desktop's disk file.
  - **Old files**: installers in Downloads whose app is already installed, and old screenshots and screen recordings grouped by month. macOS may ask for permission to read Downloads and Desktop the first time; once you turn it on, it stays on.
  - **Similar photos** (a switch in Duplicates): resized or re-saved copies of the same JPEG or PNG. The biggest one is kept.
- **Folder tree in Projects**: projects grouped by the folders they live in, with totals per folder, collapsible, and checkboxes that select a whole folder. Switch to a flat **List** any time.
- **Filter pills** by ecosystem (Node, Rust, Flutter, Python…), **search** by name or path, and **sort** by size, name or last touched.
- **Every row tells you why**: ecosystem badge, project name, full path, and status pills such as `uncommitted`, `merged worktree`, `may hold data` or `smart prune`.
- **Storage card**: live free space, plus how much you'll have *after* cleanup as you select.
- **Clean everything selected**, or a single item from its row. Reveal anything in Finder first.
- **Undo**: when Trash mode is on, the "Freed …" banner has an **Undo** button (`⌘Z`) and Stats has **Put back** for the last clean. Everything goes back to where it was.
- **Never show this again**: right-click a row (or use its eye button) to hide it from every future scan, with an **Undo** right away. **Settings → Hidden** lists everything hidden, each with **Unhide**.
- **Archive instead of deleting**: right-click a project to pack it into `<name>.tar.zst` (without its build output), check the archive, then remove the folder. **Undo** unpacks it.
- **Grew since last week**: a card on the overview with the folders that grew most since a scan about a week ago.
- **Per-project rules**: right-click a project to **Always keep node_modules in this project**, or to clean it only once it's been untouched for 3, 7, 14 or 30 days. **Settings → Rules** lists them.
- **Explore**: a map of what takes up space in any folder, sized by disk use, with the ten biggest listed beside it. Click a block to go inside, use the breadcrumb to go back, or reveal anything in Finder. Right-click a folder to never clean anything in it. It has no delete button on purpose: it's for finding things.
- **Automatic cleanup in Settings**: turn it on, pick daily / weekly / monthly, how long projects must be untouched, Docker, Trash, a low-space warning, **clean before the disk fills up** and a short "freed 6.2 GB" notification after each run. No terminal needed; it sets up the same job as `diskdiet service install`.
- **Menu bar icon** (macOS) and **tray icon** (Linux): turn on **Show in menu bar** in Settings to see free space at a glance (amber when low, red when critical) and where it's heading. Its menu shows what's reclaimable and has **Clean safe items…** (asks first, then removes only what `--yes` would), **Open Disk Diet**, **Rescan** and **Start at login**. It rescans at most every 6 hours, only while plugged in, and runs the scan as a separate `diskdiet` process so the icon itself stays small. On GNOME, tray icons need the AppIndicator extension.
- **Docker Desktop's disk file**: when Docker's VM file holds much more than Docker uses, the Docker view says how much is stuck and how to get it back. diskdiet never touches the file itself.
- **Stats**: free space over the last 30 days with the trend drawn ahead, what grew most this week, and all-time space freed with history.
- **Report**: save the scan as an HTML or Markdown page to share or keep (**Export…** at the top of any list). Your home folder is always written as `~`, and **Hide folder names** replaces the rest with `folder-1`, `folder-2`…
- **Notifications you can click**: "Disk Diet freed 6.2 GB" opens the app on Stats.
- **Settings** in tabs: General, What to scan, Automatic, Rules and Hidden.
- **Update notice**: once a day the app reads the public GitHub release list and shows a small card in the sidebar when there's a newer version. It never downloads anything. Turn it off in Settings or with `update_check = false`.

| Shortcut | Action |
|---|---|
| `⌘F` | Search |
| `⌘R` | Rescan |
| `⌘A` | Select / unselect everything visible |
| `⌘⌫` | Clean up the selection |
| `⌘Z` | Undo the clean you just did (Trash mode) |
| `⌘1` … `⌘9` | Switch views |
| `Esc` | Clear search / close dialog |

## CLI

```sh
diskdiet scan ~/code                    # read-only report
diskdiet clean ~/code                   # numbered picker: type "1 3 8" or "2-6"
diskdiet clean ~/code --tui             # full-screen picker: arrows + space
diskdiet clean ~ --older-than 30d       # only projects untouched for 30+ days
diskdiet clean ~/code --trash           # move to Trash instead of deleting
diskdiet undo                           # changed your mind? put the last --trash clean back
diskdiet undo --list                    # recent cleans you can still undo
diskdiet big                            # big files in Downloads, Desktop, Documents, Movies
diskdiet docker                         # pick Docker images / containers / volumes
diskdiet docker --prune --docker-all    # bulk prune, like docker system prune -a
diskdiet dupes                          # identical files: keep one, pick the copies to remove
diskdiet dupes --list                   # just list them
diskdiet dupes --similar                # also similar photos (JPEG, PNG; HEIC isn't read)
diskdiet scan ~ --vms                   # virtual machines not started in 30 days
diskdiet scan --installers --screenshots  # used installers, old screenshots (macOS may ask first)
diskdiet diff                           # which folders grew since a scan a week ago
diskdiet archive ~/code/old-app         # pack into old-app.tar.zst, check it, remove the folder
diskdiet unarchive ~/code/old-app.tar.zst
diskdiet scan ~ --apps --personal       # also unused apps, leftovers, backups, Mail, snapshots
diskdiet report ~/code -o report.html   # share a scan (add --anonymize to hide folder names)
diskdiet watch                          # live free space and which folders are growing
diskdiet stats                          # how much you've freed, and the free-space trend
diskdiet scan ~ --json | jq '.reclaimable'
```

```text
$ diskdiet clean ~/code

diskdiet clean  beta
21.4 GB free on disk. Found 84 item(s), ~58.3 GB reclaimable.

   #  sel  type          age        size  path
   1  [x]  Rust           3d      6.8 GB  ~/code/my-rust-api/target
   2  [x]  cache           -      5.1 GB  Go build cache · ~/Library/Caches/go-build
   3  [x]  Node          21d      2.4 GB  ~/code/old-landing-page/node_modules
   4  [ ]  Node           1d      1.1 GB  ~/code/shop/node_modules  ⚠ uncommitted changes
   5  [x]  Node           9d    730.0 MB  ~/code/shop-wt/fix-cart/node_modules  ✓ worktree 'fix-cart' already merged
   6  [x]  cache           -    640.0 MB  pnpm store · ~/Library/pnpm/store  smart: `pnpm store prune`
   7  [ ]  docker image   5w    980.0 MB  postgres:15 · unused
   8  [ ]  docker vol      -    415.0 MB  shop_db_data · unused, may hold data
  ...

  Selected: 61 item(s), ~41.7 GB

  Toggle by number (e.g. "1 3 8" or "2-6"), a = all, n = none, Enter = confirm, q = quit:
```

### Flags

| Flag | Meaning |
|---|---|
| `--older-than 30d` | Only projects untouched for at least this long (`s`, `m`, `h`, `d`, `w`) |
| `--min-size 100MB` | Hide anything smaller (default `1MB`) |
| `--no-projects` / `--no-caches` / `--no-docker` | Skip a category |
| `--big` | Also include big files |
| `--no-git` | Skip git checks (faster on huge trees) |
| `--no-ai` / `--no-ai-tools` | Skip AI models / AI coding tools |
| `--apps` / `--dupes` / `--personal` | Also look at unused apps and leftovers / duplicate files / backups, Mail, Messages and snapshots |
| `--vms` | Also virtual machines you haven't started in a while |
| `--installers` / `--screenshots` | Also installers whose app is installed / old screenshots and recordings. macOS may ask for permission to read Downloads and Desktop. `--yes` never looks for these. |
| `--trash` | Move to Trash instead of deleting permanently |
| `--tui` | Full-screen picker |
| `--wipe-caches` | Wipe caches even when a smarter prune command exists |
| `-y, --yes` | Delete without asking (only what is safe to delete automatically) |
| `--dry-run` | Show what `--yes` would delete |
| `--docker-all` | With `--yes`: also remove tagged images no container uses |
| `--docker-volumes` | With `--yes`: also remove unused volumes (⚠️ may contain database data) |
| `--notify` | Show a notification when done, if it freed 100 MB or more (the background job uses this) |

## What it finds

| Category | What |
|---|---|
| **Projects** | Node `node_modules` `.next` `.nuxt` `.output` `.svelte-kit` `.turbo` `.parcel-cache` `.angular` · Rust/Maven `target` · Gradle `build` `.gradle` · Flutter `build` `.dart_tool` · `Pods` · SwiftPM `.build` · Python `.venv` `venv` `__pycache__` `.pytest_cache` `.mypy_cache` `.ruff_cache` · Zig, Haskell, Elixir, Elm, Terraform · your own rules |
| **Caches** | npm, Yarn, pnpm, Bun, node-gyp, Cargo, pip, uv, Go, Gradle, Maven, Composer, Xcode DerivedData, simulator caches, CocoaPods, Homebrew, Playwright, Puppeteer, Electron, JetBrains, Trash |
| **Homebrew** | Old versions of each formula and cask (`brew cleanup`), and dependencies nothing installed needs anymore (`brew autoremove`) |
| **Toolchains** | Old Node versions (nvm, fnm), Python (pyenv), Rust toolchains (rustup), Go (goenv, gvm) and SDKMAN! candidates. The tool's default version and any version a project in the scanned folders pins (`.nvmrc`, `.node-version`, `.python-version`, `rust-toolchain(.toml)`, `go.mod`, `.sdkmanrc`) are kept. Removed with the tool's own command where it has one. |
| **Logs** | Log files and crash reports older than 30 days in `~/Library/Logs` (macOS) or `~/.cache/*/logs` (Linux). The system journal gets a note with the `journalctl` command. |
| **Xcode & Android** | Xcode device support for older iOS, watchOS and tvOS versions · simulators for iOS versions you no longer have · Android emulators (with when each was last used) · system images · older build-tools, NDKs and platforms · older Gradle versions. The newest of each is always kept. |
| **AI** | Models from Ollama, LM Studio, Hugging Face, Whisper, PyTorch, GPT4All, Jan, ComfyUI and Stable Diffusion web UI · AI coding tools: old Claude Code versions, Claude desktop / Cursor / Windsurf / Antigravity caches, opencode packages, Codex and Gemini temp files · old chat history from Claude Code and Codex, and opencode's old session files |
| **Git** | Worktrees whose branch is already merged and has nothing uncommitted · merged branches (`git branch -d`) |
| **Docker** | Every image (real unique size, used or unused), stopped container, unused volume, build cache |
| **Big files** | Installers (`.dmg` `.pkg` `.iso`), archives, videos, VM disks, app builds, iOS backups, Xcode archives |
| **Duplicates** | Identical files of 1 MB or more in Downloads, Desktop, Documents, Pictures and Movies (same size, same start and end, then the same full hash). Hard links count once; app bundles and photo libraries are never looked inside. |
| **Apps** (macOS) | Apps not opened in 90 days (`unused_apps_days`), with their support files · caches, preferences and support folders of apps that are no longer installed |
| **Personal** (macOS) | iPhone/iPad backups · Mail attachments and Mail Downloads · Messages attachments · Time Machine local snapshots |
| **Virtual machines** | Parallels (`~/Parallels`) and VirtualBox (`~/VirtualBox VMs`) machines not started in 30 days (`vm_unused_days`) · notes for UTM, OrbStack and Docker Desktop's `Docker.raw` |
| **Old files** | Installers (`.dmg` `.pkg` `.zip` `.xip`) in Downloads whose app is installed · screenshots and screen recordings older than 30 days (`screenshots_days`), found by Spotlight or by name in many languages |
| **Similar photos** | JPEG and PNG files that look the same (difference hash within `similar_distance` bits), in the duplicate folders. HEIC photos aren't read. |
| **Linux** | Flatpak app caches and unused runtimes · old Snap revisions and old kernels (shown with the `sudo` command to run) |

A project folder only counts when its build system file sits next to it. `target/` needs `Cargo.toml` or `pom.xml`, `build/` needs Gradle or Flutter files, and so on. A hand-made folder that happens to be called `build` is left alone.

## Safety

| | Picker default | Removed by `--yes` / the service |
|---|---|---|
| Project artifacts | selected | yes |
| Project with uncommitted git changes | **not selected**, flagged ⚠ | no |
| Caches | selected | yes |
| Trash | not selected | no |
| Dangling Docker images, build cache | selected | yes |
| Stopped containers | not selected | yes |
| Unused tagged images | not selected | only with `--docker-all` |
| Unused volumes | not selected | only with `--docker-volumes` |
| Images used by a container, running containers | not selected / not listed | never |
| Big files | not selected | never |
| AI models | not selected, "re-download needed" | never |
| AI chat history (older than 30 days) | not selected | never |
| AI tool caches, old Claude Code versions | selected | yes |
| Anything of an app that's running | not selected, "close it first" | no |
| Older Android build-tools / NDKs / platforms, older Gradle versions | selected | yes |
| Android system images no emulator uses | selected | no |
| Android emulators, system images an emulator uses | not selected | never |
| Simulators for iOS versions you no longer have | selected | no |
| Older Xcode device support | selected | yes |
| Old Homebrew versions | selected | no |
| Unused Homebrew dependencies | not selected | never |
| Merged git worktrees and branches | not selected | never |
| Duplicates (one copy always stays) | not selected | never |
| Unused apps, leftovers of deleted apps | not selected | never |
| iOS backups, Mail Downloads, Time Machine snapshots | not selected | never |
| Mail and Messages attachments, old Snap revisions, old kernels | shown only | never |
| Logs and crash reports older than 30 days (your own folders) | selected | yes |
| Old toolchain versions (never the default or a pinned one) | not selected | never |
| Virtual machines (to the Trash) | not selected | never |
| Installers, screenshots, similar photos (to the Trash) | not selected | never, and `--yes` doesn't look for them |

**AI models** are deleted with `ollama rm` when Ollama is installed. Without it, diskdiet removes the model's manifest and only the files no other model shares. **Chat history** means old session logs only. Settings, logins, `CLAUDE.md` / `AGENTS.md`, memory, skills and plugins are never listed, and sessions from the last 30 days (`ai_history_days`) are kept, so `--resume` still works.

Scanning never runs Xcode's tools, because they can pop up a system "install software" prompt. Only removing simulators does, and only once Xcode's first-launch setup is done. It never looks inside other apps' sandboxes (`~/Library/Containers`) either, since macOS would ask for permission. Mail, Messages and device backups are only read when you open **Personal**; without Full Disk Access, macOS just says no and Disk Diet tells you how to allow it.

With **smart cache cleanup** (on by default), diskdiet runs `pnpm store prune`, `brew cleanup --prune=all` and `uv cache prune` instead of wiping those caches. That way only stale entries are removed.

**Move to Trash** (`--trash`, or `trash = true` in the config) makes every deletion undoable. diskdiet remembers where each item came from, so `diskdiet undo` (or **Undo** in the app) puts it back in place, as long as you haven't emptied the Trash. If something new already sits at the old path, that item is skipped instead of overwritten. The catch is that space is only freed once you empty the Trash. Permanent deletes and Docker removals can't be undone.

## Config

`diskdiet config init` creates `~/.config/diskdiet/config.toml`:

```toml
paths = ["~/code", "~/projects"]      # default scan folders
protected = ["~/code/client-work"]    # never touch anything in here
exclude = ["keep-me"]                 # skip paths containing this folder name
older_than = "14d"
trash = false
picker = "tui"                        # or "numbers"
skip_caches = ["Maven repository"]
big_min_size = "500MB"
update_check = true                   # desktop app: daily "new version?" check
keep_docker = ["postgres:*"]          # Docker images to never list
notify_after_clean = true             # background cleanup: "freed 6.2 GB" notification
ai_history_days = 30                  # AI chat history older than this is offered
unused_apps_days = 90                 # apps not opened this long count as unused
dupes_min_size = "1MB"                # duplicates: smallest file worth it
similar_distance = 5                  # similar photos: hash bits that may differ (0-64)
vm_unused_days = 30                   # VMs not started this long are listed
installers = false                    # look for used installers in Downloads
screenshots = false                   # look for old screenshots
screenshots_days = 30
archive_dir = "~/Archives"            # where `diskdiet archive` writes (default: next to the project)
clean_before_full = "7d"              # alert job cleans safe items when the disk is full within 7 days

[[rules]]                             # your own junk folders
dir = "dist"
markers = ["vite.config.ts"]
kind = "Vite"

[[project]]                           # per-project rules (also set by right-clicking in the app)
path = "~/code/client-app"            # a project, a folder of projects, or a pattern with *
keep = ["node_modules"]               # never offer these here
older_than = "3d"                     # only once the project is untouched this long
```

## Background service

```sh
diskdiet service install ~/code --alert-below 20GB
#  weekly: clean projects untouched for 14d + caches
#  hourly: desktop notification if free space drops below 20 GB
diskdiet service install ~/code --every 3d --older-than 30d --with-docker --trash
# Or set it up in the app: Settings → Automatic cleanup
diskdiet service install ~/code --clean-before-full 7d
#  hourly: when the free-space trend says the disk is full within 7 days,
#  clean what `clean --yes` would and tell you (at most once a day)
diskdiet service status
diskdiet service uninstall
```

On macOS the jobs run as launchd agents and log to `~/Library/Logs/diskdiet.log`. On Linux they are systemd user timers (`journalctl --user -u diskdiet.service`).

## Archive old projects

```sh
diskdiet archive ~/code/old-app      # writes ~/code/old-app.tar.zst
diskdiet undo                        # or: diskdiet unarchive ~/code/old-app.tar.zst
```

Build output (`node_modules`, `target`, ...) is left out. The archive is read back and its file count and size compared with the project before the folder is removed. A project with uncommitted git changes is refused. Set `archive_dir` to collect archives in one folder.

## Use it from an AI assistant (MCP)

`diskdiet mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server on stdin/stdout. With Claude Code:

```sh
claude mcp add diskdiet -- diskdiet mcp
```

Tools: `scan` (the CLI's filters; returns items with ids), `clean`, `stats`, `forecast` and `diff`. `clean` only takes ids from the last scan, only items that are selected by default, always moves them to the Trash, and is a dry run unless `dry_run` is `false`.

## Raycast

[integrations/raycast](integrations/raycast) has a Raycast extension: free space in the menu bar and **Clean Safe Items**. See its README to import it.

## Make targets

```text
make scan | diet | tui | big | docker | stats     # use it (PATHS=~/code to change folders)
make gui | app                                    # desktop app / macOS .app bundle
make install | install-gui                        # install to ~/.cargo/bin
make service-install PATHS=~/code
make test | lint | fmt
```

## Notes

- **pnpm**: each project's `node_modules` is hard-linked from the shared store, so deleting one frees less than its listed size. Pruning the **pnpm store** is what actually frees that space.
- **Docker Desktop (macOS)** keeps images in a VM disk file. After pruning, the file usually shrinks on its own. If it doesn't, use Docker Desktop → Troubleshoot → *Clean / Purge data*.
- **Full Disk Access**: on macOS, emptying `~/.Trash` and measuring iOS backups from a terminal needs *Full Disk Access* for that terminal or app.

## Contributing & releases

PRs are squash-merged, and their titles follow [Conventional Commits](https://www.conventionalcommits.org) (`feat: …`, `fix: …`). [release-please](https://github.com/googleapis/release-please) turns those into a release PR with a version bump and changelog. Merging it publishes a beta release with binaries for macOS and Linux.

Command names, flags, config keys and `--json` fields that scripts rely on are listed in [docs/STABILITY.md](docs/STABILITY.md) and checked by `tests/compat.rs`. The safety rules are checked by `tests/safety.rs`.

## License

MIT
