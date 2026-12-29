<img src="assets/icon.svg" alt="" width="96" align="right">

# hako

*Hako* (箱) is Japanese for “box”, which is where games used to come in.

A launcher for Windows games (through umu and GE-Proton), native ones and Android ones (through
Waydroid), written with
[Rune](https://github.com/anomalyco/rune). One program is both the window and a set of terminal
commands.

## Build and run

Needs a Rust toolchain (1.99), a C compiler, `bash`, `setsid` (util-linux) and Vulkan drivers. To run
Windows games: `umu-launcher`. Optional: `7z` and `curl` for Cheat Engine,
`waydroid` and `adb` for Android games.

```sh
cargo build --release      # several minutes the first time: Rune is built from source
target/release/hako
target/release/hako help # the terminal commands: run, stop, list, add, scan, install, set, …
```

To install it for your user, with a `.desktop` file and an icon (needs [just](https://just.systems)):

```sh
just install               # into ~/.local; elsewhere with `just prefix=/some/folder install`
just uninstall             # games and settings stay
```

| Where | What |
| --- | --- |
| `~/.config/wingame/*.conf` | the games |
| `~/.config/hako/settings.json` | the settings |
| `~/.local/share/hako` | playtime, how long games take to start, chosen covers, the first version of each changed config |
| `~/.cache/wingame` | covers and logs |
| `~/Games/prefixes/<slug>` | a Wine prefix per game (`prefixes` in the settings file) |

## Adding games

“Add game” takes the folder of one game, “Add folder…” in the settings one that's full of them, each with
a category for what's found there. A folder full of games is also kept in the settings, so “Look for new
games” finds later arrivals. Either way you get a list to correct before anything is added.

Each folder inside counts as one game, however deep its program sits. If it has several games in folders
of their own, such as the seasons of a series, each becomes a game. `src/folders.rs` has the rules; they
also decide which folder a game's size is measured in, which one “Show in file manager” opens, and what
uninstalling removes.

With an LLM chosen in the settings, it goes over the list first: it corrects titles and programs, and
finds covers, Steam ids and save folders. That runs `claude`, `codex` or `opencode` with any model they
offer, for OpenCode also local ones. It can only read in the folders searched, and search the web; names of games do end up in those
searches. What it's told is in `src/discover.md`, and its last question and answer in
`~/.local/share/hako/llm`.

`hako scan` does the same in the terminal without showing the list first; `hako add` adds a folder
without any LLM.

## Android games

They run in [Waydroid](https://waydro.id), where they have to be installed already. Their configs are
written by hand, with the app's package instead of a program:

```sh
NAME="Azur Lane"
ANDROID="com.YoStarEN.AzurLane"
ALAS="$HOME/projects/AzurLaneAutoScript" # optional
HEMOLANE="$HOME/projects/hemolane"       # optional, with ALAS
CATEGORIES=("Android")
```

Launching one starts Waydroid if need be, waits until Android can reach the app's files, and opens its
window. On niri, Hako counts the game as running while its own window is open, even if launched
outside Hako. Enable per-app windows with `waydroid prop set persist.waydroid.multi_windows true`
so Hako can identify the game. A shared Waydroid window doesn't count.
With its window closed while ALAS plays on, it can be stopped but not started again.
Stopping it stops Waydroid too, unless another app is open in it. With `ALAS=`,
the page of [AzurLaneAutoScript](https://github.com/LmeSzinc/AzurLaneAutoScript) opens along with the game;
playing starts with the button there, and all of it stops with the game. Its instance has to be the one
called `alas`. What it plays doesn't count as playtime.

With `HEMOLANE=`, the window of [Hemolane](https://github.com/monshq/hemolane) opens instead, which has
to be built in that folder with `just build`. It doesn't start while ALAS's own page still runs, since
both could play at once.

Closing Hemolane's window ends ALAS, along with what it plays, and so does closing its own page on
niri. The game stays open.

A paused Waydroid is restarted before that: Android doesn't always survive waking up.

Once there's an Android game, how Waydroid does and what ALAS is doing shows above the games, with
buttons to restart and stop them. `hako restart <slug>` restarts Waydroid and then the game.

## Uninstalling

“Uninstall…” in a game's menu moves its folder to the trash, or deletes it. If other things lie around the
game, such as patches or archives, it asks whether they go too. It never touches a folder that has another
game in it. The Wine prefix stays unless you tick it, and playtime always does. Saves in the game's
folder are copied to `~/.local/share/hako/saves` first. When a game of the same title is added again, it
gets its old playtime and prefix back.

## Save folders

`SAVES=` in a config says where a game's saves are, the way game wikis write it: `%APPDATA%\Studio\Game`,
`%GAME%\save` (beside the program), or `~/.config/game` for native games. “Show save files” in the menu
opens it. The LLM finds it for new games; for those you have, `hako llm` (below) asks for it too.

## Where games open

Every game's window gets a predictable app id: `steam_app_<steam id or slug>`, or `wingame_<slug>` for
native games. A window rule on those is the best way to choose a workspace, since it applies before
the window appears. For niri:

```
window-rule {
    match app-id="^(steam_app|wingame)_"
    open-on-workspace "game"
}
```

The settings can also move games to a workspace once they open. That needs some code per desktop, in
`src/desktop.rs`; so far there's niri. Everything else works on any of them. The window's own app id
is `hako`.

## Playtime

`hako run`, which the window uses too, stays with the game and records how long it ran, not counting
time asleep. `hako import-lutris` takes over Lutris's hours; importing again replaces them.

## Keys

| Key | Does |
| --- | --- |
| Typing | Searches; the search field has the focus from the start |
| Arrows, Page Up/Down, Home, End | Move the selection |
| Enter | Launches the selected game |
| Escape | Clears the search, or closes the log |
| Ctrl+Tab, Ctrl+Shift+Tab | Next, previous category |
| Ctrl+L | Opens the log of the latest failure, else of the selected game |
| Ctrl+E | Opens the game's page: title, categories, graphics card, Proton, tools |
| Ctrl+R | Reloads the configs; switching back to the window does too |
| Tab | Moves to the categories and notices |

With the mouse: the selection follows the pointer, a double click launches, and a right click opens the
game's menu.

The window opens on "General": games without a category. The others, and "All", are one step away,
and the search covers the selected one.

Games run in their own session, so they survive closing the app. Ones started elsewhere, such as in
a terminal, also show as running; that comes from `/proc`, checked every 3 seconds.

A launched cover crackles with electricity while Proton gets ready, and glows once the game's window
is open (asked from niri; without a window to match, 20 seconds after the game's process appears, and
at the latest after two minutes). How long that took is remembered, so from the second time on a bar on
the cover shows how far along it is, going by the middle one of the last five starts.
The corner of a cover has the usual time, or a stopwatch during the very first start.
Android games have a time for each way to find Waydroid: running, stopped, or paused, when it has to stop first.

## The launcher

`hako launcher` shows the games above whatever is on the screen, fullscreen windows included. One click
(or Enter) starts a game, and the launcher goes away once the game is there. If it fails to start, the
launcher stays and says why. Escape, a click outside or the same command again hide it.

It keeps running in the background, so it opens at once the next time. A click on its tray icon opens
the library, or the launcher if the settings say so, and the icon's menu has both, and quits, which closes the library too. For niri:

```kdl
spawn-at-startup "hako" "launcher" "--hidden"

binds {
    Mod+G hotkey-overlay-title="Games" { spawn "hako" "launcher"; }
}
```

It needs a compositor with layer-shell, which GNOME isn't.

## Fixing titles and covers with an LLM

The binary carries its own instructions, so an agent needs nothing else:

```sh
claude "$(hako llm)"                               # games in General
claude "$(hako llm) Only the category Puzzle."     # or whatever else you'd like
```

It prints what to do, for any LLM that can run commands. No games are in there: the LLM asks for them
with `hako games [--category NAME | --all | SLUG...]`, which prints their titles, slugs, paths, and
where each cover came from. All covers are saved at 528x704, so covers count as bad when they're missing, were
composed from an icon or title screen, or come from a `COVER=` image less than 480 pixels wide (the
widest tile on a 2x display). It's told to leave other categories alone
unless you mention them, since what it reads goes to whoever runs it.

The agent applies its changes with `hako set <slug> --name <title> --cover <image>`, which also
works by hand. That checks the image and copies it to `~/.local/share/hako/covers`, changes `NAME=`
and `COVER=` in the config, and makes the cover again. Each config's
first version is kept in `~/.local/share/hako/original-configs`. A config that can't be changed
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

- `src/library.rs` evaluates the configs with bash, `curate.rs` changes them, `add.rs` writes new ones.
- `src/folders.rs` tells which folder is which game's, and `cards.rs` which graphics cards there are.
- `src/discover.rs` has the LLM check new games; `saves.rs`, `uninstall.rs` and `trash.rs` do what they're called.
- `src/launch.rs` runs and stops games; `process.rs` is the window's side of that: starting
  `hako run`, seeing which games run, reading logs.
- `src/waydroid.rs` is all about Android, and `alas.rs` about ALAS.
- `src/playtime.rs`, `startup.rs` (how long starts take), `settings.rs`, `art.rs` (covers), `proton.rs` (GE-Proton builds) and
  `desktop.rs` (workspaces) do what they're called.
- `src/filter.rs` decides what the grid shows: the category and the search.
- `src/cli.rs` is the commands, and `src/llm.md` what an LLM is told.
- `src/ui/` is the window. `backend.rs` runs the above on threads; `view.rs` is the grid, `panels.rs`
  the settings and the game page, `bolts.rs` the digits of start times, `effects.rs` the light around covers, `backdrop.rs` the blurred
  picture behind them, `popup.rs` the launcher with its tray icon, `android.rs` what's
  above Android games. `phase.rs` tells how far along a game is, from its launch to its end.

Rune is pinned to one `dev` revision in `Cargo.toml`, with a note there on why not a newer one. To
move it, change every `rev`, compare `[patch.crates-io]` with Rune's own, and open a real window:
the bug that set this pin doesn't show in headless snapshots.
