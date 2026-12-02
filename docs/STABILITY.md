# What stays stable

diskdiet runs unattended (the background service, cron jobs, scripts that read
`--json`), so some names must not change under people. This page lists them.
`tests/compat.rs` checks every item here on each pull request.

diskdiet is still **beta**. Until 1.0, the rules are:

- Nothing below is removed or renamed without first working under both names
  for at least one release, with a warning that says what to use instead.
- New commands, flags, config keys and JSON fields may be added at any time.
  Scripts should ignore JSON fields they don't know.
- Anything **not** listed here (the picker layout, colors, wording of
  messages, the desktop app's screens) can change in any release.

From 1.0 on, changing anything listed here needs a major version.

## Commands and flags

| Command | Flags |
|---|---|
| `diskdiet scan [paths]` | `--json` `--older-than` `--min-size` `--no-projects` `--no-caches` `--no-docker` `--big` `--no-git` `--no-ai` `--no-ai-tools` `--apps` `--dupes` `--personal` `--vms` `--installers` `--screenshots` |
| `diskdiet clean [paths]` | the `scan` filters, plus `-y/--yes` `--dry-run` `--trash` `--tui` `--wipe-caches` `--docker-all` `--docker-volumes` `--notify` |
| `diskdiet big [paths]` | `--min-size` and the `clean` flags |
| `diskdiet docker` | `--prune` and the `clean` flags |
| `diskdiet dupes [paths]` | `--min-size` `--list` `--similar` and the `clean` flags |
| `diskdiet report [paths]` | the `scan` filters, plus `--format` `-o/--output` `--anonymize` |
| `diskdiet watch [path]` | |
| `diskdiet undo` | `--list` `--id` `-y/--yes` |
| `diskdiet diff` | `--since` `--json` |
| `diskdiet archive <path>` | `-y/--yes` |
| `diskdiet unarchive <file>` | |
| `diskdiet mcp` | (MCP server on stdin/stdout; see below) |
| `diskdiet alert` | `--below` `--no-notify` |
| `diskdiet stats` | `--json` |
| `diskdiet config init / path / show` | |
| `diskdiet service install [paths]` | `--every` `--older-than` `--with-docker` `--no-caches` `--trash` `--alert-below` `--alert-every` `--clean-before-full` |
| `diskdiet service uninstall / status` | |

Sizes (`10MB`, `1.5G`) and durations (`30d`, `2w`, `12h`) keep their formats.
Exit status is `0` on success and `1` on error.

## Config file

`~/.config/diskdiet/config.toml` (or `$XDG_CONFIG_HOME/diskdiet/config.toml`).

Keys: `paths` `protected` `exclude` `older_than` `min_size` `trash` `picker`
`smart_caches` `skip_caches` `big_min_size` `big_paths` `update_check`
`keep_docker` `notify_after_clean` `ai_history_days` `unused_apps_days`
`dupes_min_size` `dupes_paths` `similar_distance` `vm_unused_days` `installers`
`screenshots` `screenshots_days` `archive_dir` `clean_before_full`, `[[rules]]` with `dir` `markers` `kind`, and
`[[project]]` with `path` `keep` `older_than`.

Unknown keys are an error on purpose, so a typo never silently turns off a
safety setting.

## JSON output

`diskdiet scan --json`: `version` `free_space` `reclaimable` `auto_reclaimable`
(what `clean --yes` would remove) `needs_full_disk_access` `items[]`.
Each item has `category` (`project` `cache` `docker` `big` `ai` `dupes` `apps`
`personal` `vms` `files`) `kind` `label`
`path` `size` (bytes; `0` when unknown, like Time Machine snapshots) `age_days`
`note` `default_selected` `git`.

`diskdiet stats --json`: `total_freed` `total_trashed` `items_removed` `runs`
`first_run` `last_run` `history[]` (`at` `freed` `trashed` `items` `source`).

`diskdiet diff --json`: `since_days` `from` `to` (Unix seconds, `null` without
two scans) `folders[]` (`path` `before` `after` `change`).

## MCP server

`diskdiet mcp` speaks MCP (JSON-RPC 2.0, one message per line, protocol
version `2025-06-18`). Tools and their arguments:

- `scan`: `paths` `older_than` `min_size` `no_projects` `no_caches`
  `no_docker` `no_git` `no_ai` `no_ai_tools` `big` `apps` `dupes` `personal`
  `vms` `installers` `screenshots`. Returns `free_space` `reclaimable`
  `auto_reclaimable` `warnings` `items[]` (the `scan --json` item fields plus
  `id` and `trashable`).
- `clean`: `ids` `dry_run` (default `true`). Returns `dry_run` `refused[]`
  and either `would_clean` `size` or `cleaned` `trashed` `freed` `errors`.
- `stats` (like `stats --json`), `forecast` (`free_space` `threshold`
  `per_day` `days_left`), `diff`: `since_days` (`from` `to` `folders[]`).

## Files and background jobs

| What | Where |
|---|---|
| Stats | `<data dir>/diskdiet/stats.json` |
| Undo log | `<data dir>/diskdiet/undo.json` |
| Update check cache | `<data dir>/diskdiet/update.json` |
| Free-space history | `<data dir>/diskdiet/space.jsonl` (one JSON object per line: `at` `free` `total`, and `by` after a scan) |
| Folder sizes per scan | `<data dir>/diskdiet/scans/<YYYY-MM-DD>.json` (`at` `folders[]` with `path` `size`; the biggest 200, the last 12 days with a scan) |
| Last clean-before-full | `<data dir>/diskdiet/before-full` (Unix seconds) |
| Archives | `<name>.tar.zst` next to the project, or in `archive_dir`; listed in the undo log as `archives[]` (`archive` `original` `size` `restored`) |
| macOS jobs | launchd agents `dev.diskdiet.agent` (clean) and `dev.diskdiet.alert` |
| Menu bar icon (macOS) | launchd agent `dev.diskdiet.menubar` (starts it at login) |
| Tray icon (Linux) | `~/.config/autostart/diskdiet-menubar.desktop` (starts it at login) |
| Linux jobs | systemd user timers `diskdiet.timer` and `diskdiet-alert.timer` |

`<data dir>` is `~/Library/Application Support` on macOS and
`~/.local/share` on Linux.

## The safety rules

These are promises, not just defaults, and `tests/safety.rs` checks them:

- Symlinks are never followed, while scanning or deleting.
- A folder only counts as build output when its build file sits next to it.
- Projects with uncommitted git changes are never removed by `--yes` or the service.
- Big files and the Trash are never removed automatically. Unused tagged images and Docker volumes only with `--docker-all` / `--docker-volumes`.
- `protected` and `exclude` paths are never listed. Neither is anything hidden with "Never show this again".
- AI models and AI chat history are never removed by `--yes` or the service. Chat history means old session logs only: settings, logins, memory, skills and plugins are never listed.
- Nothing belonging to a running app is removed; its rows say "close it first".
- Scanning never runs Xcode's tools (they can ask to install software); only deleting a simulator item does, after checking Xcode is set up.
- Duplicates, unused apps, leftovers of deleted apps, iOS backups, Mail, Messages, Time Machine snapshots and git branches are never selected for you, and never removed by `--yes` or the service. Of each set of identical files, one copy always stays.
- Mail and Messages attachments, old Snap revisions and old kernels are only shown, with what to do; diskdiet won't remove them even when picked.
- Other apps' sandboxes (`~/Library/Containers`, `Group Containers`) are never read while scanning, since macOS would ask for permission.
- Git worktrees are only offered when their branch is merged and nothing in them is uncommitted. Branches are removed with `git branch -d`, which refuses unmerged work.
- `[[project]]` rules are applied to every scan, including `--yes` and the service.
- A toolchain version that is the tool's default, or that a project under the scanned folders pins (`.nvmrc`, `.node-version`, `.python-version`, `rust-toolchain(.toml)`, `go.mod`, `.sdkmanrc`), is never listed. A pin diskdiet can't resolve keeps every version of that language.
- Old toolchains, virtual machines, installers, screenshots and similar photos are never selected for you, and never removed by `--yes` or the service. VMs, installers, screenshots and similar photos always go to the Trash.
- `clean --yes`, `--dry-run` and the service never look for installers or screenshots (they read folders macOS asks permission for), even when the config turns them on.
- Logs and crash reports are only removed from your own folders (`~/Library/Logs`, `~/.cache/*/logs`, `~/.local/state/*/logs`) and only when older than 30 days. `/Library/Logs`, `/var/log` and the system journal are never touched.
- `diskdiet archive` refuses a project with uncommitted git changes, and removes the project only after reading the whole archive back and finding the same number of files and bytes.
- MCP `clean` only takes items from the last `scan` that are selected by default and can go to the Trash, always uses the Trash, and does nothing unless `dry_run` is `false`.
