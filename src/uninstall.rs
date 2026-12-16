//! Removing a game: its files, its prefix if that's wanted too, and its entry here.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::folders;
use crate::launch::Launcher;
use crate::library::{self, Game, Library};
use crate::process;
use crate::trash;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub dir: PathBuf,
    pub size: u64,
}

/// What uninstalling a game can remove.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// The game's folder, or why its files have to stay.
    pub files: Result<Place, String>,
    /// The folder around it, when that has more in it and belongs to no other game.
    pub around: Option<Place>,
    pub prefix: Option<Place>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Choice {
    /// Also everything around the game, if there's any.
    pub around: bool,
    pub prefix: bool,
    /// Instead of moving things to the trash.
    pub permanently: bool,
}

fn measured(dir: PathBuf) -> Place {
    Place { size: folders::size(&dir).unwrap_or(0), dir }
}

impl Launcher {
    pub fn plan_uninstall(&self, slug: &str) -> Result<Plan, String> {
        let library = library::load(&self.dirs.paths).map_err(|e| e.to_string())?;
        let game = library.get(slug).ok_or_else(|| format!("no game has the slug “{slug}”"))?;
        let folders = self.removable(game, &library);
        let prefix = self.prefix(slug);
        let is_folder = fs::symlink_metadata(&prefix).is_ok_and(|m| m.is_dir());
        let prefix = (is_folder && !slug.is_empty()).then_some(prefix).map(measured);
        Ok(match folders {
            Ok((own, around)) => Plan { files: Ok(measured(own)), around: around.map(measured), prefix },
            Err(why) => Plan { files: Err(why), around: None, prefix },
        })
    }

    /// The folder of the game alone, and the one around it if that can go as well.
    fn removable(&self, game: &Game, library: &Library) -> Result<(PathBuf, Option<PathBuf>), String> {
        if game.is_android() {
            return Err("Android games are uninstalled in Android itself.".into());
        }
        if !Path::new(&game.exe).is_file() {
            return Err(format!("{} isn't there. If it's on a drive that isn't mounted, it stays there.", game.exe));
        }
        let home = folders::home(game, &self.settings.game_folders);
        let own = folders::core(&home, Path::new(&game.exe));
        self.guard(&own, game, library)?;
        let around = Some(home).filter(|home| *home != own && self.guard(home, game, library).is_ok());
        Ok((own, around))
    }

    /// Refuses folders that hold more than this game.
    fn guard(&self, dir: &Path, game: &Game, library: &Library) -> Result<(), String> {
        let shown = dir.display();
        let refuse = |why: &str| Err(format!("{shown} {why}, so its files stay. Remove them yourself if you want to."));
        let meta = fs::symlink_metadata(dir).map_err(|e| format!("{shown}: {e}"))?;
        let Some(parent) = dir.parent() else { return refuse("is everything there is") };
        if !meta.is_dir() {
            return refuse("is a link to somewhere else");
        }
        if parent.metadata().is_ok_and(|p| p.dev() != meta.dev()) {
            return refuse("is a whole drive");
        }
        let home = std::env::home_dir().unwrap_or_default();
        let dirs = [&self.dirs.paths.configs, &self.dirs.paths.cache, &self.dirs.data, &self.dirs.config, &self.settings.prefixes];
        let ours = dirs.into_iter().chain(self.settings.game_folders.iter().map(|f| &f.path));
        if parent == home || ours.chain([&home]).any(|d| d.starts_with(dir)) {
            return refuse("is for more than this game");
        }
        let other = library.games.iter().find(|g| g.slug != game.slug && Path::new(&g.exe).starts_with(dir));
        if let Some(other) = other {
            return refuse(&format!("also has {} in it", other.name));
        }
        // In a folder full of games it's known where each starts. Elsewhere this could be all downloads.
        let listed = self.settings.game_folders.iter().any(|f| dir.starts_with(&f.path));
        if !listed && folders::is_collection(dir) {
            return refuse("has other games in it");
        }
        Ok(())
    }

    /// Removes a game, and returns what to tell about it. The playtime stays, and saves do unless
    /// the prefix they're in is to go.
    pub fn uninstall(&self, slug: &str, choice: Choice) -> Result<String, String> {
        // Looked at again, since things may have changed while the question was on screen.
        let library = library::load(&self.dirs.paths).map_err(|e| e.to_string())?;
        let game = library.get(slug).ok_or_else(|| format!("no game has the slug “{slug}”"))?;
        if !process::pids(game, Path::new("/proc")).is_empty() {
            return Err(format!("{} is running", game.name));
        }
        let remove = |dir: &Path| {
            let done = if choice.permanently { fs::remove_dir_all(dir) } else { trash::throw_away(dir) };
            done.map_err(|e| format!("{}: {e}", dir.display()))
        };
        let mut news = format!("{} is no longer in the library", game.name);
        if let Ok((own, around)) = self.removable(game, &library) {
            let dir = around.filter(|_| choice.around).unwrap_or(own);
            let kept = self.rescue_saves(game, &dir).map_err(|e| format!("nothing is removed, since its saves couldn't be copied: {e}"))?;
            remove(&dir)?;
            self.remove_empty_parents(&dir);
            news = match choice.permanently {
                true => format!("{} is deleted", game.name),
                false => format!("{} is in the trash", game.name),
            };
            if let Some(kept) = kept {
                news.push_str(&format!(". Its saves are in {}", kept.display()));
            }
        }
        let prefix = self.prefix(slug);
        if choice.prefix && fs::symlink_metadata(&prefix).is_ok_and(|m| m.is_dir()) {
            remove(&prefix)?;
        }
        self.forget(slug)?;
        Ok(news)
    }

    /// What's left of "Moss/Week 1" once the game in it is gone. Stays below folders full of games.
    fn remove_empty_parents(&self, dir: &Path) {
        let Some(top) = self.settings.game_folders.iter().map(|f| &f.path).find(|f| dir.starts_with(f)) else { return };
        for parent in dir.ancestors().skip(1).take_while(|p| *p != top) {
            if fs::remove_dir(parent).is_err() {
                return; // Not empty.
            }
        }
    }

    /// Takes a game out of the library. Its config moves to our own folder, for when it comes back.
    fn forget(&self, slug: &str) -> Result<(), String> {
        let config = self.dirs.paths.configs.join(format!("{slug}.conf"));
        let kept = self.uninstalled().join(format!("{slug}.conf"));
        fs::create_dir_all(self.uninstalled()).and_then(|()| fs::copy(&config, &kept)).map_err(|e| e.to_string())?;
        fs::remove_file(&config).map_err(|e| format!("{}: {e}", config.display()))?;
        fs::remove_dir_all(self.art(slug)).ok();
        fs::remove_file(self.dirs.paths.log(slug)).ok();
        Ok(())
    }

    /// Where the configs of uninstalled games are.
    pub(crate) fn uninstalled(&self) -> PathBuf {
        self.dirs.data.join("uninstalled")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::testing::Setup;
    use crate::settings::GameFolder;

    const GONE: Choice = Choice { around: false, prefix: false, permanently: true };

    /// Games under `games/`, each registered by the path of its program.
    fn setup(files: &[&str], games: &[(&str, &str)]) -> Setup {
        let mut s = Setup::new();
        for file in files {
            let file = s.dir.path().join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "x").unwrap();
        }
        for (slug, exe) in games {
            s.game(slug, &format!("NAME={slug}\nEXE='{{dir}}/{exe}'"));
        }
        s.launcher.settings.game_folders = vec![GameFolder { path: s.dir.path().join("games"), category: None }];
        s
    }

    fn left(s: &Setup) -> Vec<String> {
        let mut found = Vec::new();
        let mut open = vec![s.dir.path().join("games")];
        while let Some(dir) = open.pop() {
            for entry in fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() { open.push(path) } else { found.push(path.strip_prefix(s.dir.path().join("games")).unwrap().to_str().unwrap().to_owned()) }
            }
        }
        found.sort();
        found
    }

    #[test]
    fn one_game_of_a_series_goes_alone() {
        let files = ["games/Moss/Week 1/Moss/moss.exe", "games/Moss/Week 1/patch.zip", "games/Moss/Week 2/m.exe", "games/Iron/iron.exe"];
        let s = setup(&files, &[("one", "games/Moss/Week 1/Moss/moss.exe"), ("two", "games/Moss/Week 2/m.exe")]);
        let plan = s.launcher.plan_uninstall("one").unwrap();
        assert!(plan.files.unwrap().dir.ends_with("Week 1/Moss") && plan.around.unwrap().dir.ends_with("Moss/Week 1"));
        s.launcher.uninstall("one", Choice { around: true, ..GONE }).unwrap();
        assert_eq!(left(&s), ["Iron/iron.exe", "Moss/Week 2/m.exe"]);
        assert!(s.launcher.game("one").is_err() && s.launcher.game("two").is_ok());
        s.launcher.uninstall("two", GONE).unwrap();
        assert!(!s.dir.path().join("games/Moss").exists(), "no empty folder stays");
        assert_eq!(left(&s), ["Iron/iron.exe"]);
    }

    #[test]
    fn what_else_is_in_the_folder_goes_only_if_wanted() {
        let files = ["games/Moss/Eng/S1/moss-pc/moss.exe", "games/Moss/Eng/S2/moss-2.zip"];
        let s = setup(&files, &[("moss", "games/Moss/Eng/S1/moss-pc/moss.exe")]);
        assert!(s.launcher.plan_uninstall("moss").unwrap().around.unwrap().dir.ends_with("games/Moss"));
        s.launcher.uninstall("moss", GONE).unwrap();
        assert_eq!(left(&s), ["Moss/Eng/S2/moss-2.zip"]);
        // With nothing beside it, there's nothing to ask.
        let s = setup(&["games/Moss/Moss v1/moss.exe"], &[("moss", "games/Moss/Moss v1/moss.exe")]);
        let plan = s.launcher.plan_uninstall("moss").unwrap();
        assert!(plan.files.unwrap().dir.ends_with("games/Moss") && plan.around.is_none());
        // Unreal Engine's own folder is part of the game.
        let s = setup(&["games/U/P/Binaries/Win64/p.exe", "games/U/Engine/x"], &[("u", "games/U/P/Binaries/Win64/p.exe")]);
        let plan = s.launcher.plan_uninstall("u").unwrap();
        assert!(plan.files.unwrap().dir.ends_with("games/U") && plan.around.is_none());
    }

    #[test]
    fn files_that_arent_only_this_games_stay() {
        let files = ["games/loose.exe", "games/Moss/moss.exe", "dl/kite.exe", "dl/A/a.exe", "dl/B/b.exe", "dl/C/c.exe", "two/x.exe", "two/y.exe"];
        let games = [("loose", "games/loose.exe"), ("kite", "dl/kite.exe"), ("x", "two/x.exe"), ("y", "two/y.exe"), ("gone", "games/Gone/g.exe")];
        let s = setup(&files, &games);
        for (slug, why) in [("loose", "more than"), ("kite", "other games"), ("x", "has y in it"), ("gone", "isn't there")] {
            let refusal = s.launcher.plan_uninstall(slug).unwrap().files.unwrap_err();
            assert!(refusal.contains(why), "{slug}: {refusal}");
            s.launcher.uninstall(slug, Choice { around: true, ..GONE }).unwrap();
            assert!(s.launcher.game(slug).is_err(), "but it leaves the library");
        }
        assert!(files.iter().all(|f| s.dir.path().join(f).is_file()));
    }

    #[test]
    fn saves_and_the_prefix_stay_unless_the_prefix_is_to_go() {
        let files = ["games/Moss/moss.exe", "games/Moss/www/save/1.rpgsave", "prefixes/moss/drive_c/x"];
        let s = setup(&files, &[("moss", "games/Moss/moss.exe")]);
        let prefix = s.launcher.plan_uninstall("moss").unwrap().prefix.unwrap();
        assert_eq!(prefix.size, 1);
        let news = s.launcher.uninstall("moss", GONE).unwrap();
        assert!(news.contains("data/saves/moss") && prefix.dir.is_dir(), "{news}");
        assert!(s.dir.path().join("data/saves/moss/www/save/1.rpgsave").is_file());
        let s = setup(&files, &[("moss", "games/Moss/moss.exe")]);
        s.launcher.uninstall("moss", Choice { prefix: true, ..GONE }).unwrap();
        assert!(!s.dir.path().join("prefixes/moss").exists() && s.dir.path().join("prefixes").exists());
    }
}
