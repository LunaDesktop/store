# Luna Store

The Luna software store on libLuna: native package managers
(pacman, pag, apt, dnf, emerge), Flatpak and updates.

```bash
cargo run
cargo test

# PNG preview without Wayland
cargo run --bin store-render -- --dark /tmp/luna-store.png
```

Sources are described by `data/repositories.conf` (copied by the installer to
`/usr/share/luna/store/`, overridden by `~/.config/luna/store/repositories.conf`).
The background update checker is `luna-store-update` (systemd user timer
`luna-store-update.timer`); see `docs/store.md` for cache paths and manual commands.
Full documentation: [`docs/store.md`](https://github.com/LunaDesktop/monorepo/blob/main/docs/store.md).

Key features:

- repository list from a file, a single file for all distributions,
- catalogue caching and background work (the UI does not wait for package managers),
- headerbar in the style of Luna Files: sidebar (`Ctrl+B`), Back/Forward
  (`Alt+←`/`Alt+→`), search, refresh, **grid/list** and the ☰ menu,
- **global search** across all sources (ID, name, description) with its own
  results page — it also works from "Featured", where previously the filter only
  covered featured applications; shortcut `/` or `Ctrl+F`,
- clicking a card opens a **details panel** (a BottomSheet with animation and a clear
  card background) instead of installing right away; the button on the card still installs with one click,
- **multi-package selection** (✓ button in the headerbar, `Ctrl+A`, `Esc`)
  and "Install all (N)" in the bottom bar — the sequence runs one after another, with a single
  password, and the list is unlocked again when it finishes;
- **Update all** asks for confirmation and requires a password (`pkexec` → polkit),
  and the update runs in the background; the **Status** page shows the current operation,
  source states, history and the `~/.cache/luna/store/operations.log` journal,
- when `pkexec` is not setuid (code 127), the Store asks for the password in its own window
  and uses `sudo -S` — the password goes via `stdin`, never via `argv` or the log,
- **periodic background sync**: every `refresh_minutes` minutes (60 by default) the Store
  checks update statuses for all sources, and refreshes catalogues only
  when the cache is older; new updates trigger a notification, and a manual
  refresh resets the timer,
- **background update daemon** (`luna-store-update` + `luna-store-update.timer`,
  systemd user units): runs ~2 minutes after login and then hourly; refreshes stale
  catalogues, optionally refreshes repository metadata (`metadata_refresh_hours`),
  writes `$XDG_CACHE_HOME/luna/store/updates-state.json`, notifies about new updates,
  and synchronizes the state with an open Store; clicking the notification opens
  the Updates page (`luna-page=updates`),
- **system notifications** after installation/update, about available
  updates and about errors; clicking opens the Store or activates its
  existing window (`desktop-entry = eu.luna.Store.desktop`),
- "About" and **"Repository configuration"** open modal windows (path,
  source list, a button to open the file with `xdg-open`).
- in-memory filtering and a virtualised grid/list of cards,
- installation/removal/update via **`pkexec`** (the password is requested by Luna's polkit
  agent, `luna-polkit`) or Flatpak; a missing working authorisation tool produces a
  readable error, not a silent attempt to run the manager without privileges,
- `backend = custom` for any package manager.

## Screenshots

![Luna Store package list](docs/images/luna-store-list.png)

![Package details](docs/images/luna-store-details.png)

![Available updates](docs/images/luna-store-updates.png)

![Search results](docs/images/luna-store-search.png)

## License

GNU GPL v3.0 or later (`GPL-3.0-or-later`) — full text in [`LICENSE`](LICENSE).
© 2026 Luna Project.
