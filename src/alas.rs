//! AzurLaneAutoScript (ALAS), which plays Azur Lane by itself. It's a web page with a process
//! behind it; the one that plays is another, and exists only while it does.
//!
//! It has no interface for other programs: playing starts with a button on the page, which stops it
//! by killing the process that plays. What it's doing is in its log.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::waydroid::arguments;

/// The instance it makes by itself, which its config and logs are named after.
const INSTANCE: &str = "alas";
const PORT: u16 = 22267;
/// How much of the log to look at for the latest news.
const TAIL: u64 = 256 * 1024;
/// Browsers that can show a page as a window of its own.
const BROWSERS: [&str; 6] = ["helium-browser", "chromium", "google-chrome-stable", "brave", "vivaldi-stable", "microsoft-edge-stable"];

/// What it's doing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Doing {
    /// Nothing: it isn't running, or only its page is.
    #[default]
    Nothing,
    /// A task, if the log says which.
    Task(Option<String>),
    /// Waiting for a task's time.
    Waiting { task: String, until: String },
    /// It gave up, and wants someone to look at the game.
    NeedsYou { since: String },
}

impl Doing {
    /// Whether it's in charge of the game.
    pub fn plays(&self) -> bool {
        matches!(self, Doing::Task(_) | Doing::Waiting { .. })
    }

    /// In a few words, for a badge.
    pub fn short(&self) -> Option<String> {
        match self {
            Doing::Nothing => None,
            Doing::Task(None) => Some("ALAS".into()),
            Doing::Task(Some(task)) => Some(format!("ALAS: {task}")),
            Doing::Waiting { until, .. } => Some(format!("ALAS: {until}")),
            Doing::NeedsYou { .. } => Some("ALAS needs you".into()),
        }
    }

    pub fn long(&self) -> String {
        match self {
            Doing::Nothing => "Not playing; its page has the button to start it".into(),
            Doing::Task(None) => "Running".into(),
            Doing::Task(Some(task)) => format!("Doing {task}"),
            Doing::Waiting { task, until } => format!("Waiting for {task} at {until}"),
            Doing::NeedsYou { since } => format!("Gave up at {since} and needs you to look at the game"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Alas {
    /// Its folder, with `gui.py` and `.venv`.
    dir: PathBuf,
    proc: PathBuf,
}

impl Alas {
    pub fn new(dir: &str) -> Alas {
        Alas { dir: dir.into(), proc: "/proc".into() }
    }

    fn python(&self) -> PathBuf {
        self.dir.join(".venv/bin/python")
    }

    /// Every process of it: the page's, and the one that plays.
    fn pids(&self) -> Vec<u32> {
        let python = self.python();
        let entries = fs::read_dir(&self.proc).into_iter().flatten().flatten();
        let pids = entries.filter_map(|e| e.file_name().to_str()?.parse().ok());
        let ours = |pid: &u32| {
            let args = arguments(&self.proc, *pid);
            args.first().is_some_and(|a| Path::new(a) == python) && args.get(1).is_some_and(|a| a == "gui.py")
        };
        pids.filter(ours).collect()
    }

    /// The process that plays has the log open that it writes.
    fn player(&self) -> Option<u32> {
        let logs = self.dir.join("log");
        let writes = |pid: &u32| {
            let open = fs::read_dir(self.proc.join(format!("{pid}/fd"))).into_iter().flatten().flatten();
            open.filter_map(|fd| fs::read_link(fd.path()).ok()).any(|file| file.parent() == Some(&logs) && is_log(&file))
        };
        self.pids().into_iter().find(writes)
    }

    pub fn doing(&self) -> Doing {
        let news = self.newest_log().and_then(|log| tail(&log)).map(|log| read(&log)).unwrap_or_default();
        match (self.player().is_some(), news) {
            // The log's last word is of an earlier run, or of none.
            (true, Doing::Nothing | Doing::NeedsYou { .. }) => Doing::Task(None),
            (true, news) => news,
            (false, needs_you @ Doing::NeedsYou { .. }) => needs_you,
            (false, _) => Doing::Nothing,
        }
    }

    fn newest_log(&self) -> Option<PathBuf> {
        let files = fs::read_dir(self.dir.join("log")).ok()?.flatten().map(|e| e.path());
        // Their names start with the date.
        files.filter(|f| is_log(f)).max()
    }

    fn port(&self) -> u16 {
        let config = fs::read_to_string(self.dir.join("config/deploy.yaml")).unwrap_or_default();
        config.lines().find_map(|l| l.trim().strip_prefix("WebuiPort:")?.trim().parse().ok()).unwrap_or(PORT)
    }

    /// Starts its page, if it isn't there. Playing starts with a button on it.
    pub fn serve(&self) -> Result<(), String> {
        if !self.pids().is_empty() {
            return Ok(());
        }
        let python = self.python();
        if !python.is_file() {
            return Err(format!("{} isn't there", python.display()));
        }
        // It keeps logs of its own, with the same in them.
        let mut command = Command::new("setsid");
        command.arg("-f").arg(python).arg("gui.py").current_dir(&self.dir);
        // What's meant for the game is none of its business.
        command.env_remove("SDL_APP_ID").env_remove("WINEPREFIX");
        let status = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map_err(|e| format!("setsid: {e}"))?;
        if status.success() { Ok(()) } else { Err(format!("ALAS didn't start ({status})")) }
    }

    /// Has it stop playing, the way its own button does. The page stays.
    pub fn stop(&self) -> Result<(), String> {
        self.player().map_or(Ok(()), |pid| kill("-KILL", &[pid]))
    }

    /// Ends all of it.
    pub fn quit(&self) -> Result<(), String> {
        let began = Instant::now();
        let mut signal = "-TERM";
        loop {
            let pids = self.pids();
            if pids.is_empty() {
                return Ok(());
            }
            if began.elapsed() > Duration::from_secs(5) {
                signal = "-KILL";
            }
            if began.elapsed() > Duration::from_secs(10) {
                return Err("ALAS didn't stop".into());
            }
            // Some may have ended since they were found.
            kill(signal, &pids).ok();
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Opens its page, as a window of its own if there's a browser for that. Starts it if need be.
    pub fn open(&self) -> Result<(), String> {
        self.serve()?;
        let port = self.port();
        let began = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            if began.elapsed() > Duration::from_secs(60) {
                return Err("its page didn't come up".into());
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        let url = format!("http://127.0.0.1:{port}");
        let path = std::env::var_os("PATH").unwrap_or_default();
        let browser = BROWSERS.iter().find(|b| std::env::split_paths(&path).any(|dir| dir.join(b).is_file()));
        let mut command = Command::new("setsid");
        command.arg("-f");
        match browser {
            Some(browser) => command.arg(browser).arg(format!("--app={url}")),
            None => command.arg("xdg-open").arg(url),
        };
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map(drop).map_err(|e| format!("setsid: {e}"))
    }
}

/// Whether a window shows its page, as browsers name those of a single page.
pub fn is_window(app_id: &str) -> bool {
    app_id.contains("127.0.0.1")
}

fn is_log(file: &Path) -> bool {
    file.file_name().is_some_and(|n| n.to_string_lossy().ends_with(&format!("_{INSTANCE}.txt")))
}

fn kill(signal: &str, pids: &[u32]) -> Result<(), String> {
    let status = Command::new("kill").arg(signal).args(pids.iter().map(u32::to_string)).stderr(Stdio::null()).status();
    match status {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("couldn't stop ALAS: {status}")),
        Err(e) => Err(format!("kill: {e}")),
    }
}

fn tail(file: &Path) -> Option<String> {
    let mut file = fs::File::open(file).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The latest news in a log.
fn read(log: &str) -> Doing {
    let quoted = |text: &str| Some(text.split('`').nth(1)?.to_owned());
    // "2026-01-01 08:05:14…", of which the minute is enough.
    let time = |stamp: &str| Some(stamp.split_whitespace().nth(1)?.get(..5)?.to_owned());
    let news = |line: &str| {
        if let Some((_, task)) = line.split_once("Scheduler: Start task ") {
            return Some(Doing::Task(quoted(task)));
        }
        if line.contains("Scheduler: End task ") {
            return Some(Doing::Task(None));
        }
        if let Some((_, wait)) = line.split_once("Wait until ") {
            return Some(Doing::Waiting { task: quoted(wait)?, until: time(wait)? });
        }
        line.contains("Request human takeover").then(|| Doing::NeedsYou { since: time(line).unwrap_or_default() })
    };
    log.lines().rev().find_map(news).unwrap_or_default()
}

/// An ALAS that does nothing but be there, for tests here and elsewhere.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    pub fn fake(dir: &Path) -> Alas {
        let dir = dir.join("alas");
        for sub in [".venv/bin", "log", "config"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        // Keeps the name it's called by, and plays once there's a file for it.
        std::os::unix::fs::symlink("/bin/sh", dir.join(".venv/bin/python")).unwrap();
        fs::write(dir.join("gui.py"), "while :; do [ -e play ] && exec 3>>\"$PWD/log/2026-01-02_alas.txt\"; sleep 0.1; done\n").unwrap();
        Alas::new(dir.to_str().unwrap())
    }

    /// Presses the button on its page.
    pub fn play(alas: &Alas) {
        fs::write(alas.dir.join("play"), "").unwrap();
        wait(|| alas.doing().plays());
    }

    pub fn wait(done: impl Fn() -> bool) {
        let began = Instant::now();
        while !done() {
            assert!(began.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{fake, play, wait};
    use super::*;

    #[test]
    fn the_log_tells_what_its_doing() {
        let start = "2026-01-02 07:43:42.054 | INFO | Scheduler: Start task `Reward`     \n2026-01-02 07:43:43.000 | INFO | Click\n";
        assert_eq!(read(start), Doing::Task(Some("Reward".into())));
        let end = format!("{start}2026-01-02 07:44:00.000 | INFO | Scheduler: End task `Reward`  \n");
        assert_eq!(read(&end), Doing::Task(None));
        let wait = format!("{end}2026-01-02 07:44:01.000 | INFO | Wait until 2026-01-02 08:10:30 for task `Restart`\n");
        assert_eq!(read(&wait), Doing::Waiting { task: "Restart".into(), until: "08:10".into() });
        let lost = format!("{wait}2026-01-02 08:15:14.227 | CRITICAL | Request human takeover   \n2026-01-02 08:15:14.570 | INFO | Push notify success\n");
        assert_eq!(read(&lost), Doing::NeedsYou { since: "08:15".into() });
        assert_eq!(read("nothing of note"), Doing::Nothing);
    }

    #[test]
    fn it_plays_until_stopped_and_its_page_stays() {
        let dir = tempfile::tempdir().unwrap();
        let alas = fake(dir.path());
        assert_eq!((alas.doing(), alas.port()), (Doing::Nothing, PORT));
        fs::write(alas.dir.join("config/deploy.yaml"), "  Webui:\n    WebuiPort: 4000\n").unwrap();
        assert_eq!(alas.port(), 4000);
        let log = alas.dir.join("log/2026-01-02_alas.txt");
        fs::write(&log, "2026-01-02 08:15:14.227 | CRITICAL | Request human takeover\n").unwrap();
        assert!(matches!(alas.doing(), Doing::NeedsYou { .. }));
        alas.serve().unwrap();
        wait(|| !alas.pids().is_empty());
        assert!(!alas.doing().plays(), "only its page starts");
        play(&alas);
        assert_eq!(alas.doing(), Doing::Task(None), "not what the run before ended with");
        let first = || alas.pids().into_iter().min();
        let before = first();
        alas.serve().unwrap();
        assert_eq!(first(), before, "left alone while it's there");
        alas.stop().unwrap();
        wait(|| alas.player().is_none());
        alas.quit().unwrap();
        assert!(alas.pids().is_empty());
    }
}
