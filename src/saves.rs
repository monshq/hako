//! Where games keep their saves.
//!
//! Configs say it in `SAVES=`, the way game wikis do: `%APPDATA%\Studio\Game`. That's true before the
//! game's prefix exists and stays true when prefixes move. Linux paths (`/…`, `~/…`) work as well.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::launch::Launcher;
use crate::library::Game;

/// The names that can come first, with their folder in the prefix. `%GAME%` is the program's folder.
const PLACES: [(&str, &str); 8] = [
    ("APPDATA", "users/steamuser/AppData/Roaming"),
    ("LOCALAPPDATA", "users/steamuser/AppData/Local"),
    ("LOCALLOW", "users/steamuser/AppData/LocalLow"),
    ("USERPROFILE", "users/steamuser"),
    ("DOCUMENTS", "users/steamuser/Documents"),
    ("SAVEDGAMES", "users/steamuser/Saved Games"),
    ("PROGRAMDATA", "ProgramData"),
    ("PUBLIC", "users/Public"),
];

/// Folders beside a game's program that hold saves, by the engines that make them.
const USUAL: [&str; 6] = ["game/saves", "www/save", "save", "saves", "savedata", "savegames"];

/// Finds `%NAME%` and what follows it.
fn parts(saves: &str) -> Option<(String, String)> {
    let (name, rest) = saves.strip_prefix('%')?.split_once('%')?;
    Some((name.to_uppercase(), rest.replace('\\', "/").trim_matches('/').to_owned()))
}

/// Whether `saves` is something [`Launcher::saves`] understands.
pub fn is_valid(saves: &str) -> bool {
    let climbs = saves.replace('\\', "/").split('/').any(|p| p == "..");
    let known = match parts(saves) {
        Some((name, rest)) => name == "GAME" || (PLACES.iter().any(|(n, _)| *n == name) && !rest.is_empty()),
        None => saves.starts_with("~/") || (saves.starts_with('/') && saves.len() > 1),
    };
    known && !climbs && !saves.chars().any(char::is_control)
}

/// `base/rest`, taking names that differ only in case for the same, as Windows does.
fn join(base: &Path, rest: &str) -> PathBuf {
    let mut path = base.to_owned();
    for name in rest.split('/').filter(|p| !p.is_empty()) {
        let exact = path.join(name);
        let same = |e: &fs::DirEntry| e.file_name().to_string_lossy().to_lowercase() == name.to_lowercase();
        path = if exact.exists() {
            exact
        } else {
            fs::read_dir(&path).into_iter().flatten().flatten().find(same).map_or(exact, |e| e.path())
        };
    }
    path
}

impl Launcher {
    /// The folder with a game's saves, which may not be there yet. `None` if it isn't known.
    pub fn saves(&self, game: &Game) -> Option<PathBuf> {
        if !is_valid(&game.saves) {
            return None;
        }
        if let Some((name, rest)) = parts(&game.saves) {
            let base = match PLACES.iter().find(|(n, _)| *n == name) {
                Some((_, place)) => self.prefix(&game.slug).join("drive_c").join(place),
                None => Path::new(&game.exe).parent()?.to_owned(),
            };
            return Some(join(&base, &rest));
        }
        match game.saves.strip_prefix("~/") {
            Some(rest) => Some(std::env::home_dir()?.join(rest)),
            None => Some(PathBuf::from(&game.saves)),
        }
    }

    /// Copies the saves that lie in `doomed` to a folder of our own. Returns it if there were any.
    pub(crate) fn rescue_saves(&self, game: &Game, doomed: &Path) -> io::Result<Option<PathBuf>> {
        let beside = Path::new(&game.exe).parent().unwrap_or(Path::new("/"));
        let mut found: Vec<PathBuf> = USUAL.iter().map(|usual| join(beside, usual)).filter(|p| p.is_dir()).collect();
        let is_save = |p: &PathBuf| p.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("save"));
        // Older RPG Maker games put Save01.rvdata2 and the like right beside the program.
        let loose = fs::read_dir(beside).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file());
        found.extend(loose.filter(is_save));
        // With saves among the game's own files, the names above have to do.
        found.extend(self.saves(game).filter(|s| s.exists() && !beside.starts_with(s)));
        found.retain(|p| p.starts_with(doomed) && fs::read_dir(p).map_or(p.is_file(), |mut d| d.next().is_some()));
        found.sort();
        found.dedup_by(|inner, outer| inner.starts_with(outer));
        if found.is_empty() {
            return Ok(None);
        }
        let folder = unused(&self.dirs.data.join("saves"), &game.slug);
        for path in found {
            let place = path.strip_prefix(doomed).map_err(io::Error::other)?;
            copy(&path, &folder.join(place))?;
        }
        Ok(Some(folder))
    }
}

/// `parent/name`, or with a number after it if that's taken.
fn unused(parent: &Path, name: &str) -> PathBuf {
    let numbered = (2..).map(|n| parent.join(format!("{name}-{n}")));
    std::iter::once(parent.join(name)).chain(numbered).find(|p| !p.exists()).unwrap_or_default()
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            if !entry.file_type()?.is_symlink() {
                copy(&entry.path(), &to.join(entry.file_name()))?;
            }
        }
        return Ok(());
    }
    if let Some(parent) = to.parent().filter(|p| !matches!(p.components().next_back(), Some(Component::RootDir))) {
        fs::create_dir_all(parent)?;
    }
    fs::copy(from, to).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::testing::Setup;

    #[test]
    fn places_resolve_like_on_windows() {
        let s = Setup::new();
        let studio = s.dir.path().join("prefixes/moss/drive_c/users/steamuser/AppData/LocalLow/Studio");
        fs::create_dir_all(&studio).unwrap();
        let mut game = Game { slug: "moss".into(), exe: "/g/Moss/moss.exe".into(), ..Game::default() };
        let mut at = |saves: &str| {
            game.saves = saves.into();
            s.launcher.saves(&game)
        };
        assert_eq!(at(r"%LocalLow%\studio\Moss"), Some(studio.join("Moss")), "whatever the case");
        assert_eq!(at(r"%GAME%\www\save"), Some("/g/Moss/www/save".into()));
        assert_eq!(at("/saves/moss"), Some("/saves/moss".into()));
        assert!(at("~/.renpy/Moss-1").unwrap().ends_with(".renpy/Moss-1"));
        for bad in ["", "saves", "%APPDATA%", "%NOPE%\\x", r"%GAME%\..\other", "/a/../b", "/"] {
            assert_eq!(at(bad), None, "{bad}");
        }
    }

    #[test]
    fn saves_in_the_games_folder_are_kept_and_nothing_else() {
        let s = Setup::new();
        let file = |path: &str| {
            let file = s.dir.path().join("Moss").join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, path).unwrap();
        };
        let files = ["moss.exe", "Save01.rvdata2", "game/saves/1.save", "game/script.rpa", "own/place/a", "www/data/x"];
        files.into_iter().for_each(file);
        fs::create_dir_all(s.dir.path().join("Moss/Saves")).unwrap();
        let exe = s.dir.path().join("Moss/moss.exe").to_str().unwrap().to_owned();
        let game = Game { slug: "moss".into(), exe, saves: r"%GAME%\Own\place".into(), ..Game::default() };
        let doomed = s.dir.path().join("Moss");
        let kept = s.launcher.rescue_saves(&game, &doomed).unwrap().unwrap();
        assert!(kept.ends_with("data/saves/moss"));
        for path in ["Save01.rvdata2", "game/saves/1.save", "own/place/a"] {
            assert_eq!(fs::read_to_string(kept.join(path)).unwrap(), path);
        }
        assert_eq!(fs::read_dir(&kept).unwrap().count(), 3);
        assert!(s.launcher.rescue_saves(&game, &doomed).unwrap().unwrap().ends_with("moss-2"), "never replaced");
        let elsewhere = Game { exe: "/nonexistent/x.exe".into(), ..game };
        assert_eq!(s.launcher.rescue_saves(&elsewhere, &doomed).unwrap(), None);
    }
}
