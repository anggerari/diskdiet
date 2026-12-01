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
| `diskdiet scan [paths]` | `--json` `--older-than` `--min-size` `--no-projects` `--no-caches` `--no-docker` `--big` `--no-git` `--no-ai` `--no-ai-tools` `--apps` `--dupes` `--personal` |
| `diskdiet clean [paths]` | the `scan` filters, plus `-y/--yes` `--dry-run` `--trash` `--tui` `--wipe-caches` `--docker-all` `--docker-volumes` `--notify` |
| `diskdiet big [paths]` | `--min-size` and the `clean` flags |
| `diskdiet docker` | `--prune` and the `clean` flags |
| `diskdiet dupes [paths]` | `--min-size` `--list` and the `clean` flags |
| `diskdiet report [paths]` | the `scan` filters, plus `--format` `-o/--output` `--anonymize` |
| `diskdiet watch [path]` | |
| `diskdiet undo` | `--list` `--id` `-y/--yes` |
| `diskdiet alert` | `--below` `--no-notify` |
| `diskdiet stats` | `--json` |
| `diskdiet config init / path / show` | |
| `diskdiet service install [paths]` | `--every` `--older-than` `--with-docker` `--no-caches` `--trash` `--alert-below` `--alert-every` |
| `diskdiet service uninstall / status` | |

Sizes (`10MB`, `1.5G`) and durations (`30d`, `2w`, `12h`) keep their formats.
Exit status is `0` on success and `1` on error.

## Config file

`~/.config/diskdiet/config.toml` (or `$XDG_CONFIG_HOME/diskdiet/config.toml`).

Keys: `paths` `protected` `exclude` `older_than` `min_size` `trash` `picker`
`smart_caches` `skip_caches` `big_min_size` `big_paths` `update_check`
`keep_docker` `notify_after_clean` `ai_history_days` `unused_apps_days`
`dupes_min_size` `dupes_paths`, `[[rules]]` with `dir` `markers` `kind`, and
`[[project]]` with `path` `keep` `older_than`.

Unknown keys are an error on purpose, so a typo never silently turns off a
safety setting.

## JSON output

`diskdiet scan --json`: `version` `free_space` `reclaimable` `auto_reclaimable`
(what `clean --yes` would remove) `needs_full_disk_access` `items[]`.
Each item has `category` (`project` `cache` `docker` `big` `ai` `dupes` `apps`
`personal`) `kind` `label`
`path` `size` (bytes; `0` when unknown, like Time Machine snapshots) `age_days`
`note` `default_selected` `git`.

`diskdiet stats --json`: `total_freed` `total_trashed` `items_removed` `runs`
`first_run` `last_run` `history[]` (`at` `freed` `trashed` `items` `source`).

## Files and background jobs

| What | Where |
|---|---|
| Stats | `<data dir>/diskdiet/stats.json` |
| Undo log | `<data dir>/diskdiet/undo.json` |
| Update check cache | `<data dir>/diskdiet/update.json` |
| Free-space history | `<data dir>/diskdiet/space.jsonl` (one JSON object per line: `at` `free` `total`, and `by` after a scan) |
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
