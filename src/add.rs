//! Registering games: from a folder, from a folder full of them, or from an installer.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::folders::{self, Found};
use crate::launch::Launcher;
use crate::library::{self, Game};
use crate::settings::GameFolder;

/// Names of programs that come with games but aren't the game.
const NOT_GAMES: [&str; 24] = [
    "unins", "crash", "report", "redist", "setup", "dotnet", "helper", "error", "prereq", "loader", "dowser", "agent",
    "update", "installer", "anticheat", "cefsharp", "cefsubprocess", "overlay", "runtime", "handler", "uploader",
    "dxwebsetup", "vcredist", "touchup",
];

/// Lowercase letters and digits joined by dashes; what's in round brackets is left out.
pub fn slugify(name: &str) -> String {
    let mut depth = 0;
    let kept = name.chars().filter(|c| {
        match c {
            '(' => depth += 1,
            ')' if depth > 0 => {
                depth -= 1;
                return false;
            }
            _ => {}
        }
        depth == 0
    });
    let kept: String = kept.collect::<String>().to_lowercase();
    let words: Vec<&str> = kept.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        // A name without any Latin letters or digits still needs a file name, the same each time.
        let hash = name.bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
        return format!("game-{hash:08x}");
    }
    words.join("-")
}

/// A folder's name as a title: "Some.Game_v1 (GOG)" becomes "Some Game v1".
pub(crate) fn title(folder: &str) -> String {
    let mut name = folder.to_owned();
    while let Some((open, close)) = name.find('(').and_then(|o| Some((o, o + name[o..].find(')')?))) {
        name.replace_range(open..=close, "");
    }
    if let Some((before, build)) = name.rsplit_once(".Build.") && build.chars().all(|c| c.is_ascii_digit()) {
        name = before.to_owned();
    }
    let name = name.replace(['.', '_'], " ");
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Files up to `depth` folders below `dir`.
fn files(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        match entry.file_type() {
            Ok(kind) if kind.is_dir() && depth > 1 => found.extend(files(&entry.path(), depth - 1)),
            Ok(kind) if kind.is_file() => found.push(entry.path()),
            _ => {}
        }
    }
    found.sort();
    found
}

fn lower_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// The program that most likely is the game: near the top, named like the folder, and large.
fn guess_exe(dir: &Path) -> Option<PathBuf> {
    let near = files(dir, 2);
    // Goldberg's loader has to be started instead of the game it wraps.
    if near.iter().any(|f| lower_name(f) == "coldclientloader.ini") {
        let loader = near.iter().find(|f| lower_name(f).starts_with("steamclient_loader") && has_extension(f, "exe"));
        if let Some(loader) = loader {
            return Some(loader.clone());
        }
    }
    let key = |name: &str| slugify(name).replace('-', "");
    let start = |text: &str| text.chars().take(6).collect::<String>();
    let folder = key(&dir.file_name()?.to_string_lossy());
    let score = |file: &PathBuf| {
        let name = key(&file.file_stem().unwrap_or_default().to_string_lossy());
        let megabytes = file.metadata().map_or(0, |m| m.len() / 1_048_576).min(9_999) as i64;
        let depth = file.strip_prefix(dir).map_or(0, |rest| rest.components().count()) as i64;
        let alike = name.contains(&start(&folder)) || folder.contains(&start(&name));
        megabytes + if alike { 10_000 } else { 0 } - depth * 2_000
    };
    files(dir, 5).into_iter().filter(|f| is_game_program(f)).max_by_key(score)
}

/// Whether a file could be what starts a game, going by its name.
pub(crate) fn is_game_program(file: &Path) -> bool {
    let name = lower_name(file);
    has_extension(file, "exe") && !name.starts_with("7z") && !NOT_GAMES.iter().any(|n| name.contains(n))
}

fn has_extension(file: &Path, extension: &str) -> bool {
    file.extension().is_some_and(|e| e.eq_ignore_ascii_case(extension))
}

/// The script of a game that also runs natively: Ren'Py puts one beside its `lib/*linux-x86_64`,
/// named like the .exe.
fn native_script(dir: &Path, exe: Option<&Path>) -> Option<PathBuf> {
    let libraries = fs::read_dir(dir.join("lib")).ok()?;
    libraries.flatten().find(|l| l.file_name().to_string_lossy().ends_with("linux-x86_64"))?;
    let twin = exe.map(|e| e.with_extension("sh")).filter(|s| s.is_file());
    twin.or_else(|| files(dir, 1).into_iter().find(|f| has_extension(f, "sh")))
}

/// The Steam app id from the files that emulators and cracks leave.
fn guess_appid(dir: &Path) -> String {
    let files = files(dir, 3);
    let digits = |text: &str| {
        let start = text.find(|c: char| c.is_ascii_digit())?;
        Some(text[start..].chars().take_while(char::is_ascii_digit).collect::<String>())
    };
    let read = |f: &PathBuf| fs::read(f).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    if let Some(id) = files.iter().filter(|f| lower_name(f) == "steam_appid.txt").find_map(|f| digits(&read(f))) {
        return id;
    }
    let small = |f: &&PathBuf| f.metadata().is_ok_and(|m| m.len() < 65_536);
    let settings = files.iter().filter(|f| has_extension(f, "ini") || has_extension(f, "cfg")).filter(small);
    let line = |l: &str| {
        let (name, value) = l.split_once('=')?;
        matches!(name.trim().to_lowercase().as_str(), "appid" | "app_id").then(|| digits(value))?
    };
    settings.filter_map(|f| read(f).lines().find_map(line)).next().unwrap_or_default()
}

#[derive(Clone, Debug, Default)]
pub struct New {
    pub dir: PathBuf,
    /// Instead of the ones guessed.
    pub exe: Option<PathBuf>,
    pub name: Option<String>,
    pub category: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Added {
    New(String),
    /// Some game in this folder is registered already.
    Known(String),
}

impl Launcher {
    /// Registers the game in a folder.
    pub fn add(&self, new: &New, known: &[Game]) -> Result<Added, String> {
        let dir = new.dir.canonicalize().map_err(|e| format!("{}: {e}", new.dir.display()))?;
        if new.exe.is_none() && let Some(game) = known.iter().find(|g| Path::new(&g.exe).starts_with(&dir)) {
            return Ok(Added::Known(game.slug.clone()));
        }
        let folder = dir.file_name().map(OsStr::to_string_lossy).unwrap_or_default();
        let exe = new.exe.clone().or_else(|| {
            let exe = guess_exe(&dir);
            let script = native_script(exe.as_deref().and_then(Path::parent).unwrap_or(&dir), exe.as_deref());
            script.or(exe)
        });
        let exe = exe.ok_or_else(|| format!("found no game in {}", dir.display()))?;
        let exe = exe.canonicalize().map_err(|e| format!("{}: {e}", exe.display()))?;
        let name = new.name.clone().unwrap_or_else(|| title(&folder));
        let slug = slugify(&name);
        let config = self.dirs.paths.configs.join(format!("{slug}.conf"));
        if config.exists() {
            return Ok(Added::Known(slug));
        }
        fs::create_dir_all(&self.dirs.paths.configs).map_err(|e| e.to_string())?;
        let exe = exe.to_str().ok_or("the game's path isn't UTF-8")?;
        fs::write(&config, template(&name, exe, &guess_appid(&dir), new.category.as_deref())).map_err(|e| e.to_string())?;
        // Bash has the last word on whether that's a proper config.
        let written = library::load(&self.dirs.paths).map_err(|e| e.to_string())?;
        if written.get(&slug).is_none_or(|g| g.exe != exe || g.name != name) {
            fs::remove_file(&config).ok();
            return Err(format!("couldn't write a config for {}", dir.display()));
        }
        Ok(Added::New(slug))
    }

    /// Registers every new game in a folder that's named after a game or a series of them.
    pub fn add_all(&self, dir: &Path, category: Option<&str>, known: &[Game]) -> Result<Vec<Added>, String> {
        let dir = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
        let found = folders::games_in(&dir);
        let category = category.map(str::to_owned);
        if found.len() < 2 {
            // `add` also knows games that folders don't show, such as ones with only a script.
            return Ok(vec![self.add(&New { dir, category, ..New::default() }, known)?]);
        }
        let new = |f: Found| New { dir: f.dir, name: Some(f.title), category: category.clone(), exe: None };
        found.into_iter().map(|f| self.add(&new(f), known)).collect()
    }

    /// Registers every new game in the subfolders of `folder`. Returns the new slugs, and what went
    /// wrong with which folder.
    pub fn scan(&self, folder: &GameFolder) -> Result<(Vec<String>, Vec<String>), String> {
        let known = library::load(&self.dirs.paths).map(|l| l.games).unwrap_or_default();
        let entries = fs::read_dir(&folder.path).map_err(|e| format!("{}: {e}", folder.path.display()))?;
        let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        let (mut added, mut problems) = (Vec::new(), Vec::new());
        for dir in dirs {
            match self.add_all(&dir, folder.category.as_deref(), &known) {
                Ok(games) => added.extend(games.into_iter().filter_map(|g| match g {
                    Added::New(slug) => Some(slug),
                    Added::Known(_) => None,
                })),
                Err(problem) => problems.push(problem),
            }
        }
        Ok((added, problems))
    }

    /// Runs a GOG-style (Inno Setup) installer, and the DLC installers beside it, in the game's own
    /// prefix, then registers what it installed into `parent`.
    pub fn install(&self, setup: &Path, parent: &Path, name: Option<&str>) -> Result<String, String> {
        let setup = setup.canonicalize().map_err(|e| format!("{}: {e}", setup.display()))?;
        let name = name.map_or_else(|| installer_title(&setup), str::to_owned);
        let target = parent.join(&name);
        let to = target.to_str().ok_or("the target's path isn't UTF-8")?.replace('/', "\\");
        let game = Game { slug: slugify(&name), name: name.clone(), gpu: "nvidia".into(), exe: "setup.exe".into(), ..Game::default() };
        let dlc = setup.parent().map(|d| files(&d.join("DLC"), 1)).unwrap_or_default();
        for installer in std::iter::once(setup.clone()).chain(dlc.into_iter().filter(|f| has_extension(f, "exe"))) {
            let mut arguments = vec![installer.to_string_lossy().into_owned()];
            arguments.extend(["/SP-", "/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/NOICONS"].map(String::from));
            arguments.push(format!("/DIR=Z:{to}"));
            let code = self.run_for(&game, &arguments)?;
            if code != 0 {
                return Err(format!("{} failed with code {code}", installer.display()));
            }
        }
        if !target.is_dir() {
            return Err(format!("the installer finished, but {} isn't there", target.display()));
        }
        match self.add(&New { dir: target, name: Some(name), ..New::default() }, &[])? {
            Added::New(slug) | Added::Known(slug) => Ok(slug),
        }
    }

    /// Opens Cheat Engine, attached to the game if it runs. Fetches it the first time.
    pub fn cheat_engine(&self, slug: &str) -> Result<(), String> {
        const SOURCE: &str = "https://cheatengine.org/download/CheatEngineLinux773.zip";
        let home = std::env::home_dir().unwrap_or_default();
        let folder = home.join(".local/opt/cheatengine");
        let program = folder.join("cheatengine-x86_64");
        let sh = |script: &str| {
            let status = Command::new("bash").args(["-euo", "pipefail", "-c", script, "gameui"]).arg(&folder).arg(SOURCE).status();
            status.is_ok_and(|s| s.success())
        };
        if !program.is_file() {
            let fetch = r#"tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
                curl -fsSL -o "$tmp/ce.zip" "$2"; mkdir -p "$1"
                7z x -y -bso0 -bsp0 -o"$1" "$tmp/ce.zip"; chmod +x "$1"/*-x86_64"#;
            if !sh(fetch) {
                return Err(format!("couldn't fetch Cheat Engine from {SOURCE}"));
            }
        }
        // It runs autorun/*.lua when it starts; this one opens the process it's told.
        const ATTACH: &str = "-- Written by gameui: attach to the game it was started for.\n\
            local pid = tonumber(os.getenv('WINGAME_CE_PID') or '')\n\
            if pid then\n  local t = createTimer(nil)\n  t.Interval = 500\n\
            \x20 t.OnTimer = function(timer) timer.destroy(); openProcess(pid) end\nend\n";
        fs::write(folder.join("autorun/wingame.lua"), ATTACH).map_err(|e| e.to_string())?;
        let library = library::load(&self.dirs.paths).map_err(|e| e.to_string())?;
        let game = library.get(slug).ok_or_else(|| format!("no game has the slug “{slug}”"))?;
        let pid = crate::process::main_pid(game, Path::new("/proc"));
        let mut command = Command::new("setsid");
        command.arg("-f").arg(&program).current_dir(&folder).stdout(std::process::Stdio::null());
        command.stderr(std::process::Stdio::null()).env("WINGAME_CE_PID", pid.map(|p| p.to_string()).unwrap_or_default());
        command.status().map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// "setup_iron_harbor_1.2_(74894).exe" becomes "Iron Harbor".
fn installer_title(setup: &Path) -> String {
    let name = title(&setup.file_stem().unwrap_or_default().to_string_lossy());
    let mut words: Vec<&str> = name.split(' ').collect();
    if words.len() > 1 && words[0].eq_ignore_ascii_case("setup") {
        words.remove(0);
    }
    // Versions follow the name; a number right after it can belong to it.
    while words.len() > 1 && words.last().is_some_and(|w| w.chars().all(|c| c.is_ascii_digit())) && words.len() > 2 {
        words.pop();
    }
    let capital = |w: &&str| w.chars().take(1).flat_map(char::to_uppercase).chain(w.chars().skip(1)).collect::<String>();
    words.iter().map(capital).collect::<Vec<_>>().join(" ")
}

fn template(name: &str, exe: &str, appid: &str, category: Option<&str>) -> String {
    let quote = crate::curate::quote;
    format!(
        r#"NAME={}
# A .sh here runs natively; the Proton settings below then don't apply.
EXE={}
# Steam app id: brings umu's fixes for this game along. Empty if unknown.
APPID={}
# A GE-Proton build by name; empty = the newest installed.
PROTON=""
# The graphics card to use, if there are several: nvidia, amd or intel.
GPU="nvidia"
# Extra arguments for the game.
ARGS=()
# An image to make the cover from; portrait is best.
COVER=""
CATEGORIES=({})
# Anything else, e.g.:
# export PROTON_USE_WINED3D=1      # old DX9 games with DXVK glitches
# export WINEDLLOVERRIDES="dinput8=n,b"   # mod loaders
# export MANGOHUD=1                # FPS overlay
"#,
        quote(name),
        quote(exe),
        quote(appid),
        category.map(quote).unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Paths;
    use crate::settings::{Dirs, Settings};

    struct Setup {
        dir: tempfile::TempDir,
        launcher: Launcher,
    }

    impl Setup {
        fn new() -> Setup {
            let dir = tempfile::tempdir().unwrap();
            let at = |name: &str| dir.path().join(name);
            let paths = Paths { configs: at("configs"), cache: at("cache") };
            let dirs = Dirs { paths, data: at("data"), config: at("config") };
            let launcher = Launcher { dirs, settings: Settings::default(), protons: at("protons"), cards: Vec::new(), online: false };
            Setup { dir, launcher }
        }

        /// Makes files under `games/`, as (path, contents).
        fn files(&self, files: &[(&str, &str)]) -> PathBuf {
            let games = self.dir.path().join("games");
            for (path, contents) in files {
                let file = games.join(path);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, contents).unwrap();
            }
            games
        }

        fn add(&self, dir: PathBuf) -> Game {
            let Ok(Added::New(slug)) = self.launcher.add(&New { dir, ..New::default() }, &[]) else { panic!("not added") };
            library::load(&self.launcher.dirs.paths).unwrap().get(&slug).unwrap().clone()
        }
    }

    #[test]
    fn slugs_and_titles_come_from_folder_names() {
        assert_eq!(slugify("Paper Dynasty 134592 (64bit)"), "paper-dynasty-134592");
        assert_eq!(slugify("It's: A (Test) Game!"), "it-s-a-game");
        assert!(slugify("星の渡し舟").starts_with("game-") && slugify("星の渡し舟") != slugify("星"));
        assert_eq!(title("Moss.Eats.Hills.Build.1234567"), "Moss Eats Hills");
        assert_eq!(title("Some_Game v1 (GOG) (2024)"), "Some Game v1");
        let installer = |n: &str| installer_title(Path::new(n));
        assert_eq!(installer("/x/setup_iron_harbor2_77.00_(74894).exe"), "Iron Harbor2");
        assert_eq!(installer("/x/Moss.exe"), "Moss");
    }

    #[test]
    fn the_game_is_told_from_what_comes_with_it() {
        let s = Setup::new();
        let big = "x".repeat(3_000_000);
        let games = s.files(&[
            ("Iron.Harbor-GROUP/IronHarbor.exe", "stub"),
            ("Iron.Harbor-GROUP/crs-handler.exe", &big),
            ("Iron.Harbor-GROUP/UnityCrashHandler64.exe", &big),
            ("Iron.Harbor-GROUP/Engine/Redist/vcredist_x64.exe", &big),
            ("Iron.Harbor-GROUP/Engine/Binaries/Win64/Other.exe", &big),
            ("Iron.Harbor-GROUP/steam_settings/steam_appid.txt", "4242\n"),
            ("Odd/bin/Main.exe", &big),
            ("Odd/conf.ini", "[x]\nAppId = 77\n"),
            ("Empty/readme.txt", ""),
        ]);
        let game = s.add(games.join("Iron.Harbor-GROUP"));
        assert!(game.exe.ends_with("/IronHarbor.exe"), "{}", game.exe);
        assert_eq!((game.name.as_str(), game.appid.as_str(), game.gpu.as_str()), ("Iron Harbor-GROUP", "4242", "nvidia"));
        let odd = s.add(games.join("Odd"));
        assert!(odd.exe.ends_with("Main.exe") && odd.appid == "77");
        let empty = s.launcher.add(&New { dir: games.join("Empty"), ..New::default() }, &[]);
        assert!(empty.unwrap_err().contains("found no game"));
    }

    #[test]
    fn wrappers_and_native_builds_win() {
        let s = Setup::new();
        let games = s.files(&[
            ("Wrapped/Wrapped.exe", ""),
            ("Wrapped/steamclient_loader_x64.exe", ""),
            ("Wrapped/ColdClientLoader.ini", ""),
            ("Tale/Tale.exe", ""),
            ("Tale/Tale.sh", ""),
            ("Tale/another.sh", ""),
            ("Tale/lib/py3-linux-x86_64/Tale", ""),
        ]);
        assert!(s.add(games.join("Wrapped")).exe.ends_with("steamclient_loader_x64.exe"));
        assert!(s.add(games.join("Tale")).exe.ends_with("Tale.sh"));
    }

    #[test]
    fn scanning_finds_each_game_of_a_series_also_after_the_first() {
        let s = Setup::new();
        let games = s.files(&[("Moss/Week 1/Moss/moss.exe", ""), ("Iron/Iron/iron.exe", "")]);
        let folder = GameFolder { path: games.clone(), category: Some("Puzzle".into()) };
        assert_eq!(s.launcher.scan(&folder).unwrap(), (vec!["iron".to_owned(), "moss".into()], vec![]));
        s.files(&[("Moss/Week 2/Moss/moss.exe", "")]);
        assert_eq!(s.launcher.scan(&folder).unwrap().0, ["moss-week-2"]);
        let library = library::load(&s.launcher.dirs.paths).unwrap();
        let second = library.get("moss-week-2").unwrap();
        assert!(second.exe.ends_with("Week 2/Moss/moss.exe") && second.categories == ["Puzzle"]);
        assert!(s.launcher.scan(&folder).unwrap().0.is_empty());
    }

    #[test]
    fn scanning_adds_only_what_is_new() {
        let s = Setup::new();
        let games = s.files(&[("A \"$x\" `y`/a.exe", ""), ("B/b.exe", ""), ("None/x.txt", "")]);
        let folder = GameFolder { path: games.clone(), category: Some("Puzzle".into()) };
        let (added, problems) = s.launcher.scan(&folder).unwrap();
        assert_eq!((added.len(), problems.len()), (2, 1));
        let library = library::load(&s.launcher.dirs.paths).unwrap();
        assert_eq!(library.games[0].name, "A \"$x\" `y`");
        assert_eq!(library.games[0].categories, ["Puzzle"]);
        // Renaming a game, as the LLM does, mustn't make a scan add it again.
        fs::rename(s.launcher.dirs.paths.configs.join("b.conf"), s.launcher.dirs.paths.configs.join("renamed.conf")).unwrap();
        assert_eq!(s.launcher.scan(&folder).unwrap().0.len(), 0);
    }
}
