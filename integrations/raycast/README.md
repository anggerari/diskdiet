# Disk Diet for Raycast

Two commands on top of the `diskdiet` CLI:

- **Disk Space**: a menu bar item with free space, what can be reclaimed, what is safe to clean now, and the free-space trend. Refreshes every 30 minutes.
- **Clean Safe Items**: asks first, then runs `diskdiet clean --yes --trash` and shows what it moved to the Trash. Undo with `diskdiet undo`.

Both skip project folders (`--no-projects`) so they stay quick; they look at caches, Docker and AI tool caches.

## Install

1. Install the CLI: `brew install anggerari/diskdiet/diskdiet` (or `cargo install`). The extension looks for it in `/opt/homebrew/bin`, `/usr/local/bin` and `~/.cargo/bin`.
2. In this folder run `npm install` and then `npm run dev`. Raycast imports the extension and keeps it after you stop the dev server.
3. In Raycast, search for **Disk Space** and turn it on to show it in the menu bar.

This extension isn't built in CI and isn't in the Raycast Store.
