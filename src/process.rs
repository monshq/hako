//! Launching games through `wingame run`, seeing which ones run, and reading their logs.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime};

use crate::library::{Game, Paths};

/// The most of a log worth showing; Proton logs can grow to hundreds of megabytes.
const LOG_TAIL: u64 = 256 * 1024;

/// A game that closes sooner than this, even without an error, most likely didn't start.
const TOO_QUICK: Duration = Duration::from_secs(5);

/// SIGINT, SIGKILL and SIGTERM: someone stopped the game on purpose.
const STOP_SIGNALS: [i32; 3] = [2, 9, 15];

#[derive(Clone, Debug)]
pub struct Wingame {
    command: OsString,
    paths: Paths,
    /// What wingame prints before it hands over to the game's own log, per slug.
    launch_dir: PathBuf,
}

impl Wingame {
    pub fn new(command: OsString, paths: Paths, launch_dir: PathBuf) -> Wingame {
        Wingame { command, paths, launch_dir }
    }

    pub fn from_env(paths: Paths) -> Wingame {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
        Wingame::new(crate::library::wingame_command(), paths, runtime.join("gameui"))
    }

    /// Starts `wingame run <slug>` in its own session, so neither closing this app nor Ctrl+C in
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

/// A started `wingame run`, which becomes the game itself.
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
        if status.signal().is_some_and(|s| STOP_SIGNALS.contains(&s)) {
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

/// The slugs of `games` that run now, however they were started. `proc` is `/proc`.
///
/// `wingame run` marks every process of a game through the environment: `WINEPREFIX` is named after
/// the slug, and native games get `SDL_APP_ID=wingame_<slug>`. Other commands (cfg, ce) share the
/// prefix, so the process must also be about the game's own executable.
pub fn running(games: &[Game], proc: &Path) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let Ok(entries) = fs::read_dir(proc) else { return found };
    for dir in entries.flatten() {
        if !dir.file_name().as_encoded_bytes().iter().all(u8::is_ascii_digit) {
            continue;
        }
        // Processes of other users, and ones that just ended, can't be read.
        let Ok(environ) = fs::read(dir.path().join("environ")) else { continue };
        let Some((slug, native)) = marked(&environ) else { continue };
        if found.contains(&slug) {
            continue;
        }
        let Some(game) = games.iter().find(|g| g.slug == slug) else { continue };
        let cmdline = fs::read(dir.path().join("cmdline")).unwrap_or_default();
        let args: Vec<_> = cmdline.split(|b| *b == 0).map(String::from_utf8_lossy).collect();
        if if native { runs_native(&game.exe, &args) } else { runs_windows(&game.exe, &args) } {
            found.insert(slug);
        }
    }
    found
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
fn runs_native(exe: &str, args: &[impl AsRef<str>]) -> bool {
    let Some(dir) = Path::new(exe).parent() else { return false };
    args.iter().any(|a| Path::new(a.as_ref()).starts_with(dir))
}

/// `umu-run <exe>` and its helpers, or the game, whose first argument Wine makes a Windows path.
fn runs_windows(exe: &str, args: &[impl AsRef<str>]) -> bool {
    if args.iter().any(|a| a.as_ref() == exe) {
        return true;
    }
    let Some(program) = args.first().map(|a| a.as_ref().replace('\\', "/").to_lowercase()) else { return false };
    let name = |path: &str| path.rsplit('/').next().unwrap_or_default().to_lowercase();
    program.get(1..3) == Some(":/") && name(&program) == name(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake(dir: &Path) -> Wingame {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/bin/wingame");
        let paths = Paths { configs: dir.join("config"), cache: dir.to_owned() };
        Wingame::new(fixtures.into(), paths, dir.join("launch"))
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
        let wingame = Wingame { command: "/nonexistent/wingame".into(), ..fake(dir.path()) };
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

    fn running_in(processes: &[(&[&str], &[&str])]) -> Vec<String> {
        let game = |slug: &str, exe: &str| Game { slug: slug.into(), exe: exe.into(), ..Game::default() };
        let games = [game("moss", "/games/Moss/Game.exe"), game("iron", "/games/Iron/Game.exe"), game("tide", "/games/Tide/Tide.sh")];
        running(&games, proc(processes).path()).into_iter().collect()
    }

    #[test]
    fn finds_windows_games_by_prefix_and_executable() {
        assert_eq!(running_in(&[(&["A=1", "WINEPREFIX=/p/moss"], &["python3", "/usr/bin/umu-run", "/games/Moss/Game.exe"])]), ["moss"]);
        // Once the launcher is gone, only the game is left, under its Windows path. Both games here
        // have the same file name; the prefix tells them apart.
        assert_eq!(running_in(&[(&["WINEPREFIX=/p/iron/pfx/"], &[r"Z:\games\Iron\Game.exe", "-x"])]), ["iron"]);
    }

    #[test]
    fn finds_native_games_by_their_mark() {
        let mark: &[&str] = &["SDL_APP_ID=wingame_tide"];
        assert_eq!(running_in(&[(mark, &["sh", "/games/Tide/Tide.sh"])]), ["tide"]);
        assert_eq!(running_in(&[(mark, &["/games/Tide/lib/py3-linux-x86_64/Tide"])]), ["tide"]);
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
}
