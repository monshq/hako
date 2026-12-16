# gameui

A desktop game library on top of the `wingame` CLI, written with [Rune](https://github.com/anomalyco/rune).
`wingame` stays in charge: this app reads its configs (`~/.config/wingame/*.conf`) and art
(`~/.cache/wingame/art`), starts games with `wingame run <slug>`, and never writes to either.

## Build and run

Needs a Rust toolchain (1.99), `bash`, `setsid` (util-linux) and Vulkan drivers.

```sh
cargo build --release      # several minutes the first time: Rune is built from source
target/release/gameui
```

`XDG_CONFIG_HOME` and `XDG_CACHE_HOME` work as they do for `wingame`. `GAMEUI_WINGAME` picks another
`wingame` script; otherwise it's the one on `PATH`, then `~/.local/bin/wingame`.
The window's app id, for niri rules, is `gameui`.

## Keys

| Key | Does |
| --- | --- |
| Typing | Searches; the search field has the focus from the start |
| Arrows, Page Up/Down, Home, End | Move the selection |
| Enter | Launches the selected game |
| Escape | Clears the search, or closes the log |
| Ctrl+Tab, Ctrl+Shift+Tab | Next, previous category |
| Ctrl+L | Opens the log of the latest failure, else of the selected game |
| Ctrl+R | Reloads the configs; switching back to the window does too |
| Tab | Moves to the categories and notices |

With the mouse: click selects, double click or the play button on a cover launches.

The window opens on "General": games without a category. The others, and "All", are one step away,
and the search covers the selected one.

Games run in their own session, so they survive closing the app. Ones started elsewhere, such as in
a terminal, also show as running; that comes from `/proc`, checked every 3 seconds.

A launched cover crackles with electricity while Proton gets ready, and glows once the game's window
is open (asked from niri; without a window to match, 20 seconds after the game's process appears, and
at the latest after two minutes). The glow stands still while this window isn't focused.

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
fixtures/snap.sh           # renders every scene of a made-up library into snaps/
```

To try the app itself on the made-up library, where launching starts a fake `wingame` (Broken
Compass and Static Bloom fail, the rest "run" for a minute):

```sh
(source fixtures/env && cargo run)
```

- `src/library.rs` evaluates the configs with bash and finds art.
- `src/filter.rs` decides what the grid shows: the category and the search.
- `src/process.rs` launches games, sees which ones run, and reads logs.
- `src/ui/` is the window. `backend.rs` runs the above on threads; `view.rs` is how it looks,
  `effects.rs` the light around covers, `backdrop.rs` the blurred picture behind them.

Rune is pinned to one `dev` revision in `Cargo.toml`, with a note there on why not a newer one. To
move it, change every `rev`, compare `[patch.crates-io]` with Rune's own, and open a real window:
the bug that set this pin doesn't show in headless snapshots.
