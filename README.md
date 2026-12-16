# gameui

A desktop game library on top of the `wingame` CLI, written with [Rune](https://github.com/anomalyco/rune).
`wingame` stays in charge: this app reads its configs (`~/.config/wingame/*.conf`) and art
(`~/.cache/wingame/art`) and starts games with `wingame run <slug>`. The window never writes to
either; only `gameui set` changes configs, and only titles and covers.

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

With the mouse: the selection follows the pointer, and a double click launches.

The window opens on "General": games without a category. The others, and "All", are one step away,
and the search covers the selected one.

Games run in their own session, so they survive closing the app. Ones started elsewhere, such as in
a terminal, also show as running; that comes from `/proc`, checked every 3 seconds.

A launched cover crackles with electricity while Proton gets ready, and glows once the game's window
is open (asked from niri; without a window to match, 20 seconds after the game's process appears, and
at the latest after two minutes).

## Fixing titles and covers with an LLM

The binary carries its own instructions, so an agent needs nothing else:

```sh
claude "$(gameui llm)"                     # games in General
claude "$(gameui llm --category NAME)"     # another category; --all for everything
gameui llm some-slug other-slug            # just these, for any LLM that can run commands
```

It prints what to do, followed by the games as JSON: title, slug, path, and where each cover came
from. `wingame` saves every cover at 528x704, so covers count as bad when they're missing, were
composed from an icon or title screen, or come from a `COVER=` image less than 480 pixels wide (the
widest tile on a 2x display). Titles in other categories stay out unless you ask for them, since all
this goes to whoever runs the LLM.

The agent applies its changes with `gameui set <slug> --name <title> --cover <image>`, which also
works by hand. That checks the image and copies it to `~/.local/share/gameui/covers`, changes `NAME=`
and `COVER=` in the config, and runs `wingame art <slug>`, which updates Lutris too. Each config's
first version is kept in `~/.local/share/gameui/original-configs`. A config that can't be changed
without affecting something else is left alone.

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
- `src/curate.rs` judges covers and changes titles and covers; `src/cli.rs` is the commands, and
  `src/llm.md` what an LLM is told.
- `src/ui/` is the window. `backend.rs` runs the above on threads; `view.rs` is how it looks,
  `effects.rs` the light around covers, `backdrop.rs` the blurred picture behind them.

Rune is pinned to one `dev` revision in `Cargo.toml`, with a note there on why not a newer one. To
move it, change every `rev`, compare `[patch.crates-io]` with Rune's own, and open a real window:
the bug that set this pin doesn't show in headless snapshots.
