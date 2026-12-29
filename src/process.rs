//! Starting games from the window, seeing which ones run, and reading their logs. `launch` is what
//! really runs them, in a process of its own.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime};

use crate::launch;
use crate::library::{Game, Paths};
use crate::waydroid;

/// The most of a log worth showing; Proton logs can grow to hundreds of megabytes.
const LOG_TAIL: u64 = 256 * 1024;

/// A game that closes sooner than this, even without an error, most likely didn't start.
const TOO_QUICK: Duration = Duration::from_secs(5);

/// SIGINT, SIGKILL and SIGTERM: someone stopped the game on purpose.
const STOP_SIGNALS: [i32; 3] = [2, 9, 15];

/// The same as exit codes, which is how `hako run` passes them on.
fn stopped(code: i32) -> bool {
    STOP_SIGNALS.iter().any(|s| code == 128 + s)
}

/// Where things go that only matter until the next login.
pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from).join("hako")
}

#[derive(Clone, Debug)]
pub struct Runner {
    command: OsString,
    paths: Paths,
    /// What it prints before there's a log of the game's own, per slug.
    launch_dir: PathBuf,
}

impl Runner {
    pub fn new(command: OsString, paths: Paths, launch_dir: PathBuf) -> Runner {
        Runner { command, paths, launch_dir }
    }

    pub fn from_env(paths: Paths) -> Runner {
        Runner::new(crate::library::run_command(), paths, runtime_dir())
    }

    /// Starts `<command> run <slug>` in its own session, so neither closing this app nor Ctrl+C in
    /// the terminal it runs in reaches the game.
    pub fn launch(&self, slug: &str) -> io::Result<Launch> {
        fs::create_dir_all(&self.launch_dir)?;
        // A file and not a pipe: a pipe would break once this app closes.
        let output = File::create(self.launch_output(slug))?;
        let child = Command::new("setsid")
            .arg(&self.command)
            .args(["run", slug])
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .spawn()?;
        Ok(Launch { child, started: Instant::now(), output: self.launch_output(slug) })
    }

    fn launch_output(&self, slug: &str) -> PathBuf {
        self.launch_dir.join(format!("{slug}.launch"))
    }

    pub fn log_path(&self, slug: &str) -> PathBuf {
        self.paths.log(slug)
    }

    /// What there is to read about the last run: wingame's own messages, then the game's log.
    /// A log older than the last launch from here belongs to an earlier run, and is left out.
    pub fn log(&self, slug: &str) -> String {
        let (launch, log) = (self.launch_output(slug), self.log_path(slug));
        let mut text = tail(&launch).unwrap_or_default();
        let stale = matches!((modified(&launch), modified(&log)), (Some(launched), Some(logged)) if logged < launched);
        if !stale {
            text.push_str(&tail(&log).unwrap_or_default());
        }
        text
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

fn tail(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let skip = len.saturating_sub(LOG_TAIL);
    file.seek(SeekFrom::Start(skip))?;
    let mut bytes = Vec::new();
    file.take(LOG_TAIL).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(match text.split_once('\n') {
        // The first line is most likely cut in the middle.
        Some((_, rest)) if skip > 0 => format!("[… {} KB skipped]\n{rest}", skip / 1024),
        _ => text.into_owned(),
    })
}

/// A started `hako run`, which lives as long as its game.
#[derive(Debug)]
pub struct Launch {
    child: Child,
    started: Instant,
    output: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Exit {
    /// The player closed it, or someone stopped it.
    Closed,
    Failed { title: &'static str, reason: String },
}

impl Launch {
    /// Blocks until the game ends.
    pub fn wait(mut self) -> Exit {
        match self.child.wait() {
            Ok(status) => self.judge(status, self.started.elapsed()),
            Err(e) => failed("lost track of the game", e.to_string()),
        }
    }

    fn judge(&self, status: ExitStatus, ran: Duration) -> Exit {
        if status.signal().is_some_and(|s| STOP_SIGNALS.contains(&s)) || status.code().is_some_and(stopped) {
            return Exit::Closed;
        }
        let quick = ran < TOO_QUICK;
        if status.success() {
            return if quick { failed("closed right away", "It ended without an error.".into()) } else { Exit::Closed };
        }
        let said = tail(&self.output).unwrap_or_default();
        let said = said.lines().rev().find(|l| !l.trim().is_empty());
        let reason = match (said, status.code()) {
            (Some(line), _) => line.trim().to_owned(),
            (None, Some(code)) => format!("Exit code {code}."),
            (None, None) => format!("Crashed ({status})."),
        };
        failed(if quick { "failed to start" } else { "ended with an error" }, reason)
    }
}

fn failed(title: &'static str, reason: String) -> Exit {
    Exit::Failed { title, reason }
}

/// How far along a running game is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// Only its launcher runs: umu is fetching the runtime, Proton is setting up the prefix.
    Launcher,
    /// The game's own process runs. Its window can still take a while.
    Game,
}

/// What a look at everything that runs tells about a game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// Only `hako run`, which looks after an Android game also while that has no window.
    Runner,
    Running,
    /// Running, and there for the player to see.
    Ready,
}

/// The `games` that run now, however they were started. `proc` is `/proc`.
///
/// Launching marks every process of a game through the environment: `WINEPREFIX` is named after
/// the slug, and native games get `SDL_APP_ID=wingame_<slug>`. Other commands (cfg, ce) share the
/// prefix, so the process must also be about the game's own executable.
/// Android apps can outlive their windows, as can the runner looking after ALAS.
/// Only fall back to the runner when the desktop cannot list windows.
pub fn running(games: &[Game], proc: &Path, windows: Option<&[String]>) -> BTreeMap<String, Stage> {
    let mut found = BTreeMap::new();
    if let Some(ids) = windows {
        for game in games.iter().filter(|g| g.is_android()) {
            if ids.iter().any(|id| owns_window(game, id)) {
                found.insert(game.slug.clone(), Stage::Game);
            }
        }
    }
    for (_, slug, stage) in processes(games, proc, windows.is_none()) {
        let best = found.entry(slug).or_insert(stage);
        *best = stage.max(*best);
    }
    found
}

/// The Android games that a `hako run` looks after, with a window or without.
pub fn looked_after(games: &[Game], proc: &Path) -> BTreeSet<String> {
    let android: Vec<&Game> = games.iter().filter(|g| g.is_android()).collect();
    if android.is_empty() {
        return BTreeSet::new();
    }
    let pids = fs::read_dir(proc).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok());
    let game = |pid| {
        let args = waydroid::arguments(proc, pid);
        android.iter().find(|g| runs(&args, g)).map(|g| g.slug.clone())
    };
    pids.filter_map(game).collect()
}

/// Whether it's `hako run <slug>`, or a script that stands in for it.
fn runs(args: &[String], game: &Game) -> bool {
    args.iter().skip(1).take(3).collect::<Vec<_>>().windows(2).any(|a| a[0] == "run" && *a[1] == game.slug)
}

fn processes(games: &[Game], proc: &Path, include_android: bool) -> Vec<(u32, String, Stage)> {
    let Ok(entries) = fs::read_dir(proc) else { return Vec::new() };
    let android: Vec<&Game> = games.iter().filter(|g| include_android && g.is_android()).collect();
    let apps: BTreeSet<String> = if android.is_empty() { BTreeSet::new() } else { programs(proc) };
    let about = |dir: fs::DirEntry| {
        let pid = dir.file_name().to_str()?.parse().ok()?;
        if !android.is_empty() {
            let args = waydroid::arguments(proc, pid);
            if let Some(game) = android.iter().find(|g| runs(&args, g)) {
                let stage = if apps.contains(&game.android) { Stage::Game } else { Stage::Launcher };
                return Some((pid, game.slug.clone(), stage));
            }
        }
        // Processes of other users, and ones that just ended, can't be read.
        let (slug, native) = marked(&fs::read(dir.path().join("environ")).ok()?)?;
        let game = games.iter().find(|g| g.slug == slug && !g.is_android())?;
        let cmdline = fs::read(dir.path().join("cmdline")).unwrap_or_default();
        let args: Vec<_> = cmdline.split(|b| *b == 0).map(String::from_utf8_lossy).collect();
        let stage = if native { native_stage(&game.exe, &args) } else { windows_stage(&game.exe, &args) };
        Some((pid, slug, stage?))
    };
    entries.flatten().filter_map(about).collect()
}

/// What every process calls itself, which for Android apps is their package.
fn programs(proc: &Path) -> BTreeSet<String> {
    let pids = fs::read_dir(proc).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok());
    pids.filter_map(|pid| waydroid::arguments(proc, pid).into_iter().next()).collect()
}

/// The slug in a process's environment, and whether it's marked as a native game.
fn marked(environ: &[u8]) -> Option<(String, bool)> {
    let var = |name: &str| {
        let value = environ.split(|b| *b == 0).find_map(|v| v.strip_prefix(name.as_bytes()))?;
        Some(String::from_utf8_lossy(value).into_owned())
    };
    if let Some(id) = var("SDL_APP_ID=") && let Some(slug) = id.strip_prefix("wingame_") {
        return Some((slug.to_owned(), true));
    }
    // Proton points its own processes at the `pfx` inside the prefix.
    let prefix = PathBuf::from(var("WINEPREFIX=")?);
    let prefix = if prefix.ends_with("pfx") { prefix.parent()? } else { &prefix };
    Some((prefix.file_name()?.to_str()?.to_owned(), false))
}

/// `sh <dir>/Game.sh`, or the binary in `<dir>` that it becomes.
fn native_stage(exe: &str, args: &[impl AsRef<str>]) -> Option<Stage> {
    let dir = Path::new(exe).parent()?;
    args.iter().any(|a| Path::new(a.as_ref()).starts_with(dir)).then_some(Stage::Game)
}

/// The game, whose first argument Wine makes a Windows path, or `umu-run <exe>` and its helpers.
fn windows_stage(exe: &str, args: &[impl AsRef<str>]) -> Option<Stage> {
    let program = args.first()?.as_ref().replace('\\', "/").to_lowercase();
    if program.get(1..3) == Some(":/") && file_name(&program) == file_name(exe) {
        return Some(Stage::Game);
    }
    args.iter().any(|a| a.as_ref() == exe).then_some(Stage::Launcher)
}

fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or_default().to_lowercase()
}

/// Decides when a starting game is there for the player to see.
#[derive(Debug, Default)]
pub struct Readiness {
    games: BTreeMap<String, Progress>,
}

#[derive(Debug)]
struct Progress {
    since: Instant,
    /// When its own process appeared.
    process: Option<Instant>,
    ready: bool,
}

impl Readiness {
    /// How long after its process appeared a game counts as ready when no window can be matched to
    /// it, as when a launcher opens the real game under another name.
    const WINDOW_GRACE: Duration = Duration::from_secs(20);
    /// Nothing counts as starting for longer than this.
    pub const GIVE_UP: Duration = Duration::from_secs(120);

    /// Whether some game hasn't shown up yet, so it's worth looking often and at windows.
    pub fn waiting(&self) -> bool {
        self.games.values().any(|p| !p.ready)
    }

    /// Takes in what runs at `now` and the app ids of all open windows (`None` when the compositor
    /// can't say; the process alone decides then). Returns the games that are ready.
    pub fn update(
        &mut self,
        games: &[Game],
        running: &BTreeMap<String, Stage>,
        windows: Option<&[String]>,
        now: Instant,
    ) -> BTreeSet<String> {
        self.games.retain(|slug, _| running.contains_key(slug));
        for (slug, stage) in running {
            let p = self.games.entry(slug.clone()).or_insert(Progress { since: now, process: None, ready: false });
            if *stage == Stage::Game {
                p.process.get_or_insert(now);
            }
            let shown = || match (windows, games.iter().find(|g| g.slug == *slug)) {
                (Some(ids), Some(game)) => ids.iter().any(|id| owns_window(game, id)),
                _ => false,
            };
            let grace = if windows.is_some() { Self::WINDOW_GRACE } else { Duration::ZERO };
            p.ready = p.ready
                || p.process.is_some_and(|at| now - at >= grace)
                || now - p.since >= Self::GIVE_UP
                || shown();
        }
        self.games.iter().filter(|(_, p)| p.ready).map(|(slug, _)| slug.clone()).collect()
    }
}

/// Whether a window with this app id is the game's. Wine falls back to naming it after the
/// executable when a game was started without an id.
pub fn owns_window(game: &Game, app_id: &str) -> bool {
    let id = app_id.to_lowercase();
    if game.is_android() {
        return id == launch::window_id(game).to_lowercase();
    }
    id == launch::window_id(game) || id == file_name(&game.exe)
}

/// The process of the game itself, the newest if there are several.
pub fn main_pid(game: &Game, proc: &Path) -> Option<u32> {
    let found = processes(std::slice::from_ref(game), proc, true);
    found.into_iter().filter(|(.., stage)| *stage == Stage::Game).map(|(pid, ..)| pid).max()
}

/// The processes of a running game.
pub fn pids(game: &Game, proc: &Path) -> Vec<u32> {
    let found = processes(std::slice::from_ref(game), proc, true);
    found.into_iter().map(|(pid, ..)| pid).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_running_follows_the_package_window() {
        let proc = tempfile::tempdir().unwrap();
        let process = |pid: u32, args: &[&str]| {
            let dir = proc.path().join(pid.to_string());
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("cmdline"), args.join("\0")).unwrap();
            fs::write(dir.join("environ"), "").unwrap();
        };
        let games = [Game { slug: "azur".into(), android: "com.example.Azur".into(), ..Game::default() }];
        let open = ["waydroid.com.example.Azur".to_owned()];
        let closed = ["Waydroid".to_owned(), "waydroid.com.example.Other".to_owned()];
        let mut readiness = Readiness::default();
        let mut observe = |ids: &[String]| {
            let stages = running(&games, proc.path(), Some(ids));
            let ready = readiness.update(&games, &stages, Some(ids), Instant::now());
            (stages.contains_key("azur"), ready.contains("azur"))
        };
        assert_eq!(observe(&open), (true, true), "opened outside Hako");
        process(7, &["com.example.Azur"]);
        process(8, &["hako", "stop", "azur"]);
        process(9, &["hako", "run", "azure"]);
        assert!(running(&games, proc.path(), None).is_empty());
        process(10, &["/bin/hako", "run", "azur"]);
        assert_eq!(observe(&closed), (false, false), "runner and package still alive");
        assert_eq!(looked_after(&games, proc.path()), ["azur".to_owned()].into());
        assert_eq!(observe(&open), (true, true));
        assert_eq!(observe(&[]), (false, false));
        assert_eq!(running(&games, proc.path(), None), [("azur".to_owned(), Stage::Game)].into());
        assert_eq!(pids(&games[0], proc.path()), [10]);
    }

    fn fake(dir: &Path) -> Runner {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bin/wingame");
        let paths = Paths { configs: dir.join("config"), cache: dir.to_owned() };
        Runner::new(fixtures.into(), paths, dir.join("launch"))
    }

    fn reason(exit: Exit) -> (&'static str, String) {
        match exit {
            Exit::Failed { title, reason } => (title, reason),
            Exit::Closed => panic!("should have failed"),
        }
    }

    #[test]
    fn a_failure_before_the_game_starts_says_what_wingame_said() {
        let dir = tempfile::tempdir().unwrap();
        let wingame = fake(dir.path());
        // wingame stops before touching the log, which is still the last run's.
        fs::write(wingame.log_path("broken-compass"), "an earlier run").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let exit = wingame.launch("broken-compass").unwrap().wait();
        let (title, reason) = reason(exit);
        assert_eq!(title, "failed to start");
        assert!(reason.contains("no GE-Proton"), "{reason}");
        let log = wingame.log("broken-compass");
        assert!(log.contains("no GE-Proton") && !log.contains("an earlier run"), "{log}");
    }

    #[test]
    fn a_missing_wingame_is_a_failure_too() {
        let dir = tempfile::tempdir().unwrap();
        let wingame = Runner { command: "/nonexistent/wingame".into(), ..fake(dir.path()) };
        assert!(reason(wingame.launch("any").unwrap().wait()).1.contains("/nonexistent/wingame"));
    }

    #[test]
    fn exits_are_judged_by_status_and_time() {
        let dir = tempfile::tempdir().unwrap();
        let launch = fake(dir.path()).launch("broken-compass").unwrap();
        fs::write(&launch.output, "").unwrap();
        let code = |n: i32| ExitStatus::from_raw(n << 8);
        let (short, long) = (Duration::from_secs(1), Duration::from_secs(600));
        assert_eq!(launch.judge(code(0), long), Exit::Closed);
        assert_eq!(reason(launch.judge(code(0), short)).0, "closed right away");
        assert_eq!(reason(launch.judge(code(53), short)), ("failed to start", "Exit code 53.".into()));
        assert_eq!(reason(launch.judge(code(1), long)).0, "ended with an error");
        assert_eq!(launch.judge(ExitStatus::from_raw(15), short), Exit::Closed);
        assert_eq!(launch.judge(code(launch::STOPPED), long), Exit::Closed);
        assert_eq!(reason(launch.judge(ExitStatus::from_raw(11), long)).0, "ended with an error");
    }

    #[test]
    fn long_logs_are_cut_at_a_line() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("log");
        fs::write(&file, "0123456789\n".repeat(50_000)).unwrap();
        let text = tail(&file).unwrap();
        assert!(text.len() as u64 <= LOG_TAIL + 50);
        assert_eq!(text.lines().nth(1), Some("0123456789"));
    }

    /// A `/proc` with one process per (environment, arguments).
    fn proc(processes: &[(&[&str], &[&str])]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (i, (environ, args)) in processes.iter().enumerate() {
            let process = dir.path().join((100 + i).to_string());
            fs::create_dir(&process).unwrap();
            fs::write(process.join("environ"), environ.join("\0") + "\0").unwrap();
            fs::write(process.join("cmdline"), args.join("\0") + "\0").unwrap();
        }
        dir
    }

    fn running_in(processes: &[(&[&str], &[&str])]) -> Vec<(String, Stage)> {
        let game = |slug: &str, exe: &str| Game { slug: slug.into(), exe: exe.into(), ..Game::default() };
        let games = [game("moss", "/games/Moss/Game.exe"), game("iron", "/games/Iron/Game.exe"), game("tide", "/games/Tide/Tide.sh")];
        running(&games, proc(processes).path(), None).into_iter().collect()
    }

    #[test]
    fn finds_windows_games_by_prefix_and_executable() {
        assert_eq!(running_in(&[(&["A=1", "WINEPREFIX=/p/moss"], &["python3", "/usr/bin/umu-run", "/games/Moss/Game.exe"])]), [("moss".into(), Stage::Launcher)]);
        // Once the launcher is gone, only the game is left, under its Windows path. Both games here
        // have the same file name; the prefix tells them apart.
        assert_eq!(running_in(&[(&["WINEPREFIX=/p/iron/pfx/"], &[r"Z:\games\Iron\Game.exe", "-x"])]), [("iron".into(), Stage::Game)]);
    }

    #[test]
    fn finds_native_games_by_their_mark() {
        let mark: &[&str] = &["SDL_APP_ID=wingame_tide"];
        assert_eq!(running_in(&[(mark, &["sh", "/games/Tide/Tide.sh"])]), [("tide".into(), Stage::Game)]);
        assert_eq!(running_in(&[(mark, &["/games/Tide/lib/py3-linux-x86_64/Tide"])]), [("tide".into(), Stage::Game)]);
        // A browser the game opened inherits the mark.
        assert!(running_in(&[(mark, &["/usr/bin/browser", "https://example.com"])]).is_empty());
    }

    #[test]
    fn prefix_tools_and_unrelated_processes_are_not_games() {
        assert!(running_in(&[
            (&["WINEPREFIX=/p/moss"], &["python3", "/usr/bin/umu-run", "winecfg"]),
            (&["WINEPREFIX=/p/moss"], &["./cheatengine-x86_64"]),
            (&["WINEPREFIX=/p/moss"], &[r"C:\windows\system32\services.exe"]),
            (&["WINEPREFIX=/p/unknown"], &["umu-run", "/games/Moss/Game.exe"]),
            (&["HOME=/home/me"], &["nano", "/games/Moss/Game.exe"]),
        ])
        .is_empty());
    }

    #[test]
    fn a_game_is_ready_once_its_window_opens() {
        let games = [Game { slug: "moss".into(), exe: "/games/Moss/Moss.exe".into(), appid: "42".into(), ..Game::default() }];
        let at = |stage| BTreeMap::from([("moss".to_owned(), stage)]);
        let start = Instant::now();
        let after = |secs| start + Duration::from_secs(secs);
        let ids = |id: &str| vec!["firefox".to_owned(), id.to_owned()];

        for id in ["Moss.exe", "steam_app_42"] {
            let mut r = Readiness::default();
            assert!(r.update(&games, &at(Stage::Launcher), Some(&ids("x")), start).is_empty());
            assert!(r.update(&games, &at(Stage::Game), Some(&ids("x")), after(50)).is_empty());
            assert!(r.waiting());
            assert_eq!(r.update(&games, &at(Stage::Game), Some(&ids(id)), after(55)).len(), 1, "{id}");
            // It stays ready, whatever happens to the window, until it ends.
            assert_eq!(r.update(&games, &at(Stage::Launcher), Some(&[]), after(56)).len(), 1);
            assert!(!r.waiting());
            assert!(r.update(&games, &BTreeMap::new(), Some(&[]), after(57)).is_empty());
            assert!(r.update(&games, &at(Stage::Launcher), Some(&[]), after(58)).is_empty(), "a new launch starts over");
        }
    }

    #[test]
    fn a_game_without_a_known_window_is_ready_after_a_while() {
        let at = |stage| BTreeMap::from([("moss".to_owned(), stage)]);
        let start = Instant::now();
        let after = |secs| start + Duration::from_secs(secs);
        let mut r = Readiness::default();
        assert!(r.update(&[], &at(Stage::Game), Some(&[]), start).is_empty());
        assert_eq!(r.update(&[], &at(Stage::Game), Some(&[]), after(20)).len(), 1);
        // Without a compositor to ask, the process is all there is to go by.
        assert_eq!(Readiness::default().update(&[], &at(Stage::Game), None, start).len(), 1);
        let mut stuck = Readiness::default();
        assert!(stuck.update(&[], &at(Stage::Launcher), None, start).is_empty());
        assert_eq!(stuck.update(&[], &at(Stage::Launcher), None, after(120)).len(), 1);
    }
}
