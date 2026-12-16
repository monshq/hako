//! Which folder is which game's. One folder can hold several games, such as the seasons of a series,
//! and a game can sit some folders below the one named after it.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::add::{is_game_program, title};
use crate::library::Game;
use crate::settings::GameFolder;

/// Games are looked for this many folders below the one named after them.
const DEPTH: usize = 4;

/// Folders that are parts of the game around them: what's in them isn't a game of its own.
const PARTS: [&str; 18] = [
    "bin", "binaries", "engine", "win32", "win64", "x64", "x86", "x86_64", "system", "release", "retail", "win", "windows",
    "pc", "linux", "mac", "launcher", "game",
];

/// Folders with programs that aren't games.
const EXTRAS: [&str; 10] = [
    "uninstall", "redist", "_redist", "_commonredist", "commonredist", "__installer", "directx", "support", "tools", "extras",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub dir: PathBuf,
    /// What to call it: after the folder looked in, and if that has several games, its own too.
    pub title: String,
}

fn named(dir: &Path, names: &[&str]) -> bool {
    dir.file_name().is_some_and(|n| names.contains(&n.to_string_lossy().to_lowercase().as_str()))
}

/// Subfolders in order. Links are left out: they can lead anywhere, even around in circles.
fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut dirs: Vec<PathBuf> =
        entries.filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
    dirs.sort();
    dirs
}

fn has_program(dir: &Path) -> bool {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries.filter(|e| e.file_type().is_ok_and(|t| t.is_file())).any(|e| is_game_program(&e.path()))
}

/// The folders of the games in `dir`: itself when it holds just one, however deep.
fn split(dir: &Path, depth: usize) -> Vec<PathBuf> {
    if has_program(dir) {
        return vec![dir.to_owned()];
    }
    if depth == 0 {
        return Vec::new();
    }
    let mut games = Vec::new();
    for sub in subfolders(dir).iter().filter(|d| !named(d, &EXTRAS)) {
        let inside = split(sub, depth - 1);
        if !inside.is_empty() && named(sub, &PARTS) {
            return vec![dir.to_owned()];
        }
        games.extend(inside);
    }
    if games.len() == 1 { vec![dir.to_owned()] } else { games }
}

/// The games in a folder that's named after a game or a series.
pub fn games_in(dir: &Path) -> Vec<Found> {
    let name = |dir: &Path| title(&dir.file_name().unwrap_or_default().to_string_lossy());
    let top = name(dir);
    let title_of = |game: &Path| {
        let own = name(game);
        // "Week 2" says nothing without the series; "Moss 2" in "Moss" does.
        if game == dir || own.to_lowercase().starts_with(&top.to_lowercase()) { own } else { format!("{top} {own}") }
    };
    split(dir, DEPTH).into_iter().map(|game| Found { title: title_of(&game), dir: game }).collect()
}

/// The folder that holds a registered game and nothing of another one. Android games are in
/// Waydroid's own storage, out of reach.
pub fn home(game: &Game, game_folders: &[GameFolder]) -> PathBuf {
    let exe = Path::new(&game.exe);
    let parent = exe.parent().unwrap_or(Path::new("/"));
    // Inside a folder full of games, the next one down is named after the game or its series.
    let top = game_folders.iter().find_map(|f| {
        let first = exe.strip_prefix(&f.path).ok()?.components().next()?;
        Some(f.path.join(first)).filter(|top| top != exe)
    });
    if let Some(top) = top {
        let found = split(&top, DEPTH).into_iter().find(|dir| exe.starts_with(dir));
        return found.unwrap_or_else(|| parent.to_owned());
    }
    // Elsewhere only the folders that can't stand alone lead further up.
    let mut dir = parent;
    while named(dir, &PARTS) && let Some(up) = dir.parent() {
        dir = up;
    }
    match dir.parent() {
        // Unreal Engine: <game>/<project>/Binaries/Win64, with <game>/Engine beside the project.
        Some(up) if dir != parent && up.join("Engine").is_dir() => up.to_owned(),
        _ => dir.to_owned(),
    }
}

/// The folder in `home` with nothing but the game: `home` itself, unless other things lie beside the
/// game on the way down to it.
pub fn core(home: &Path, exe: &Path) -> PathBuf {
    let mut dir = home.to_owned();
    let mut core = home.to_owned();
    while !has_program(&dir) && let Some(next) = exe.strip_prefix(&dir).ok().and_then(|r| r.components().next()) {
        let next = dir.join(next);
        // Parts make the folder around them the game, and so does the engine beside the project.
        if !next.is_dir() || named(&next, &PARTS) || dir.join("Engine").is_dir() {
            break;
        }
        if fs::read_dir(&dir).is_ok_and(|entries| entries.count() > 1) {
            core = next.clone();
        }
        dir = next;
    }
    core
}

/// Whether a folder looks like one full of games, rather than like one game.
pub fn is_collection(dir: &Path) -> bool {
    let others = |d: &&PathBuf| !named(d, &PARTS) && !named(d, &EXTRAS) && !split(d, 1).is_empty();
    subfolders(dir).iter().filter(others).count() >= 3
}

/// The bytes of everything in a folder, or `None` when it isn't there.
pub fn size(dir: &Path) -> Option<u64> {
    let mut total = 0;
    for entry in fs::read_dir(dir).ok()?.flatten() {
        // Doesn't follow links, so nothing outside counts.
        let Ok(meta) = entry.metadata() else { continue };
        total += if meta.is_dir() { size(&entry.path()).unwrap_or(0) } else if meta.is_file() { meta.size() } else { 0 };
    }
    Some(total)
}

/// Bytes as people read them: "850 MB", "4.2 GB".
pub fn readable(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    match mb {
        ..1.0 => "under 1 MB".to_owned(),
        ..999.5 => format!("{mb:.0} MB"),
        ..9_950.0 => format!("{:.1} GB", mb / 1e3),
        _ => format!("{:.0} GB", mb / 1e3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for file in files {
            let file = dir.path().join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "12345").unwrap();
        }
        dir
    }

    /// The games found, as (folder, title).
    fn found(files: &[&str]) -> Vec<(String, String)> {
        let dir = tree(files);
        let short = |d: PathBuf| d.strip_prefix(dir.path()).unwrap().to_str().unwrap().to_owned();
        games_in(&dir.path().join("Moss")).into_iter().map(|f| (short(f.dir), f.title)).collect()
    }

    fn one(files: &[&str]) {
        assert_eq!(found(files), [("Moss".into(), "Moss".into())], "{files:?}");
    }

    #[test]
    fn a_single_game_owns_the_whole_folder_however_deep_it_sits() {
        one(&["Moss/moss.exe", "Moss/editor/editor.exe"]);
        one(&["Moss/Moss v1/moss.exe", "Moss/Moss.zip", "Moss/guide.pdf"]);
        one(&["Moss/Eng/Part 1/Moss-1.0-pc/moss.exe", "Moss/Eng/Part 2/Moss-2.zip"]);
        one(&["Moss/bin/moss.exe", "Moss/Uninstall/cleaner.exe"]);
        one(&["Moss/Moss/Binaries/Win64/moss.exe", "Moss/Engine/Binaries/Win64/other.exe"]);
        one(&["Moss/PC/moss.exe", "Moss/Linux/moss.exe"]);
        assert!(found(&["Moss/readme.txt", "Moss/unins000.exe"]).is_empty());
    }

    #[test]
    fn each_game_of_a_series_is_one() {
        let games = found(&[
            "Moss/Week 1/Moss 1.0/moss.exe",
            "Moss/Week 1/patch.zip",
            "Moss/Week 2/PC/moss.exe",
            "Moss/Moss 3/moss3.exe",
            "Moss/Week 4/moss.zip",
        ]);
        let expected = [("Moss/Moss 3", "Moss 3"), ("Moss/Week 1", "Moss Week 1"), ("Moss/Week 2", "Moss Week 2")];
        assert_eq!(games, expected.map(|(d, t)| (d.to_owned(), t.to_owned())));
    }

    #[test]
    fn a_game_never_owns_what_others_are_in() {
        let dir = tree(&[
            "games/Moss/Week 1/Moss 1.0/moss.exe",
            "games/Moss/Week 2/moss.exe",
            "games/Iron/bin/iron.exe",
            "games/loose.exe",
            "else/Kite/kite.exe",
            "else/Dust/Dust/Binaries/Win64/dust.exe",
            "else/Dust/Engine/x.txt",
        ]);
        let folders = [GameFolder { path: dir.path().join("games"), category: None }];
        let home = |exe: &str| {
            let exe = dir.path().join(exe).to_str().unwrap().to_owned();
            let home = home(&Game { exe, ..Game::default() }, &folders);
            home.strip_prefix(dir.path()).unwrap().to_str().unwrap().to_owned()
        };
        assert_eq!(home("games/Moss/Week 1/Moss 1.0/moss.exe"), "games/Moss/Week 1");
        assert_eq!(home("games/Moss/Week 2/moss.exe"), "games/Moss/Week 2");
        assert_eq!(home("games/Iron/bin/iron.exe"), "games/Iron");
        assert_eq!(home("games/loose.exe"), "games");
        assert_eq!(home("else/Kite/kite.exe"), "else/Kite");
        assert_eq!(home("else/Dust/Dust/Binaries/Win64/dust.exe"), "else/Dust");
    }

    #[test]
    fn sizes_add_up_and_read_well() {
        let dir = tree(&["a/1", "a/b/2"]);
        std::os::unix::fs::symlink("/usr", dir.path().join("a/link")).unwrap();
        assert_eq!((size(&dir.path().join("a")), size(&dir.path().join("nope"))), (Some(10), None));
        let read = [10, 850_400_000, 999_600_000, 4_230_000_000, 9_960_000_000, 161_000_000_000].map(readable);
        assert_eq!(read, ["under 1 MB", "850 MB", "1.0 GB", "4.2 GB", "10 GB", "161 GB"]);
    }
}
