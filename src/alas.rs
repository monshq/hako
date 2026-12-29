//! AzurLaneAutoScript (ALAS), which plays Azur Lane by itself. It's a web page with a process
//! behind it; the one that plays is another, and exists only while it does.
//!
//! It has no interface for other programs: playing starts with a button on the page, which stops it
//! by killing the process that plays. What it's doing is in its log.
//!
//! Hemolane can stand in for that page. It's a window of its own, and ends with it. It starts a
//! process to play, which writes the same log, and stops it when asked over HTTP.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::desktop::{self, Desktop};
use crate::library::own_program;
use crate::process::runtime_dir;
use crate::waydroid::arguments;

/// The instance it makes by itself, which its config and logs are named after.
const INSTANCE: &str = "alas";
const PORT: u16 = 22267;
const HEMOLANE_PORT: u16 = 22268;
/// How much of the log to look at for the latest news.
const TAIL: u64 = 256 * 1024;
/// How long its window may take to open.
const WINDOW_COMES: Duration = Duration::from_secs(60);
/// How long the desktop may not answer before it counts as gone.
const DESKTOP_GONE: Duration = Duration::from_secs(30);
/// How long ending all of it takes at most.
const QUITS: Duration = Duration::from_secs(15);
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

    /// What there is to say beside whether it runs.
    pub fn long(&self) -> String {
        match self {
            Doing::Nothing => String::new(),
            Doing::Task(None) => "Running".into(),
            Doing::Task(Some(task)) => format!("Doing {task}"),
            Doing::Waiting { task, until } => format!("Waiting for {task} at {until}"),
            Doing::NeedsYou { since } => format!("Gave up at {since}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Alas {
    /// Its folder, with `gui.py` and `.venv`.
    dir: PathBuf,
    /// The folder of Hemolane, if that's to be shown instead of its page.
    hemolane: Option<PathBuf>,
    proc: PathBuf,
}

impl Alas {
    /// `hemolane` is empty to show ALAS's own page.
    pub fn new(dir: &str, hemolane: &str) -> Alas {
        Alas { dir: dir.into(), hemolane: (!hemolane.is_empty()).then(|| hemolane.into()), proc: "/proc".into() }
    }

    fn python(&self) -> PathBuf {
        self.dir.join(".venv/bin/python")
    }

    fn matching(&self, ours: impl Fn(u32, &[String]) -> bool) -> Vec<u32> {
        let entries = fs::read_dir(&self.proc).into_iter().flatten().flatten();
        let pids = entries.filter_map(|e| e.file_name().to_str()?.parse().ok());
        pids.filter(|pid| ours(*pid, &arguments(&self.proc, *pid))).collect()
    }

    /// The processes of its own page, of which one may play.
    fn own(&self) -> Vec<u32> {
        let python = self.python();
        self.matching(|_, args| args.first().is_some_and(|a| Path::new(a) == python) && args.get(1).is_some_and(|a| a == "gui.py"))
    }

    /// Hemolane, if it's there for this ALAS, however it was started.
    fn panel(&self) -> Option<u32> {
        let program = fs::canonicalize(program(self.hemolane.as_ref()?)).ok()?;
        let dir = fs::canonicalize(&self.dir).ok()?;
        let ours = |pid: u32, args: &[String]| {
            let is = |arg: &str, path: &Path| fs::canonicalize(self.proc.join(format!("{pid}/cwd")).join(arg)).is_ok_and(|p| p == path);
            // A script has its interpreter before it. Started by hand it may find ALAS by itself.
            args.iter().take(2).any(|a| is(a, &program)) && option(args, "--alas").is_none_or(|a| is(a, &dir))
        };
        self.matching(ours).into_iter().next()
    }

    /// What Hemolane runs to play.
    fn bots(&self) -> Vec<u32> {
        let Some(bridge) = self.hemolane.as_ref().and_then(|h| fs::canonicalize(h.join("bridge/panel_bridge.py")).ok()) else {
            return Vec::new();
        };
        let ours = |pid: u32, args: &[String]| {
            let Some(at) = args.iter().take(3).position(|a| Path::new(a) == bridge) else { return false };
            let here = || Some(fs::read_link(self.proc.join(format!("{pid}/cwd"))).ok()? == fs::canonicalize(&self.dir).ok()?);
            args.get(at + 1).is_some_and(|a| a == "run") && args.get(at + 2).is_some_and(|a| a == INSTANCE) && here() == Some(true)
        };
        self.matching(ours)
    }

    /// Every process of it: the page's, and the one that plays.
    fn pids(&self) -> Vec<u32> {
        let mut pids = self.own();
        pids.extend(self.panel());
        pids.extend(self.bots());
        pids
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
        if self.hemolane.is_some() {
            let args = self.panel().map(|pid| arguments(&self.proc, pid)).unwrap_or_default();
            return option(&args, "--port").and_then(|p| p.parse().ok()).unwrap_or(HEMOLANE_PORT);
        }
        let config = fs::read_to_string(self.dir.join("config/deploy.yaml")).unwrap_or_default();
        config.lines().find_map(|l| l.trim().strip_prefix("WebuiPort:")?.trim().parse().ok()).unwrap_or(PORT)
    }

    /// Starts its page, if it isn't there, or Hemolane with its window. Playing starts with a
    /// button on it.
    pub fn serve(&self) -> Result<(), String> {
        let own = !self.own().is_empty();
        if self.hemolane.is_some() && own {
            // Both could play at once.
            return Err("its own page still runs: stop the game first, then Hemolane can take over".into());
        }
        if own || self.panel().is_some() {
            return Ok(());
        }
        let python = self.python();
        if !python.is_file() {
            return Err(format!("{} isn't there", python.display()));
        }
        // It keeps logs of its own, with the same in them.
        let mut command = Command::new("setsid");
        command.arg("-f").current_dir(&self.dir);
        match &self.hemolane {
            Some(home) => {
                let program = program(home);
                if !program.is_file() {
                    return Err(format!("{} isn't there", program.display()));
                }
                command.arg(program).arg("--alas").arg(&self.dir).arg("--python").arg(python).arg("--home").arg(home);
            }
            None => drop(command.arg(python).arg("gui.py")),
        }
        // What's meant for the game is none of its business.
        command.env_remove("SDL_APP_ID").env_remove("WINEPREFIX");
        let status = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map_err(|e| format!("setsid: {e}"))?;
        if status.success() { Ok(()) } else { Err(format!("ALAS didn't start ({status})")) }
    }

    /// Has it stop playing, the way its own button does. The page stays.
    pub fn stop(&self) -> Result<(), String> {
        if self.panel().is_some() && self.own().is_empty() {
            // Killed, it would count as crashed.
            let url = format!("http://127.0.0.1:{}/api/bot/{INSTANCE}/stop", self.port());
            let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).build();
            let asked = ureq::Agent::new_with_config(config).post(url).header("X-Hemolane", "1").send_empty();
            return asked.map(drop).map_err(|e| format!("Hemolane: {e}"));
        }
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
            // Hemolane gives what plays 5 seconds of its own.
            let patience = Duration::from_secs(if self.hemolane.is_some() { 8 } else { 5 });
            if began.elapsed() > patience {
                signal = "-KILL";
            }
            if began.elapsed() > patience + Duration::from_secs(5) {
                return Err("ALAS didn't stop".into());
            }
            // Hemolane ends what plays by itself. Some may have ended since they were found.
            let asked = self.panel().filter(|_| signal == "-TERM").map(|panel| [self.own(), vec![panel]].concat());
            kill(signal, &asked.unwrap_or(pids)).ok();
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Opens its page, as a window of its own if there's a browser for that, or goes to the one
    /// that's open. Starts it if need be, and has it end with the window.
    pub fn open(&self) -> Result<(), String> {
        let desktop = desktop::current();
        let desktop = desktop.as_deref();
        if self.hemolane.is_some() {
            return self.open_hemolane(desktop);
        }
        await_quit(desktop, &watch_file())?;
        self.serve()?;
        match desktop.and_then(|d| Some((d, page(d)??))) {
            Some((desktop, window)) => drop(desktop.focus_window(window)),
            None => self.show()?,
        }
        if desktop.is_none() {
            return Ok(());
        }
        // Apart from this process, which may end before the window does.
        let mut command = Command::new("setsid");
        command.arg("-f").arg(own_program()).arg("alas-window").arg(&self.dir);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map(drop).map_err(|e| format!("setsid: {e}"))
    }

    /// Goes to its window, or starts it. Closing it ends all of it.
    fn open_hemolane(&self, desktop: Option<&dyn Desktop>) -> Result<(), String> {
        // Without a window it has just started, or is about to end.
        await_window(desktop, || self.panel().is_some())?;
        match desktop.and_then(|d| Some((d, page(d)??))) {
            Some((desktop, window)) => drop(desktop.focus_window(window)),
            None => self.serve()?,
        }
        Ok(())
    }

    /// Stays until the window of its page is closed, and ends all of it then.
    pub fn end_with_window(&self) -> Result<(), String> {
        let Some(desktop) = desktop::current() else { return Ok(()) };
        self.end_with(desktop.as_ref(), &watch_file(), Duration::from_millis(500))
    }

    fn end_with(&self, desktop: &dyn Desktop, lock: &Path, pause: Duration) -> Result<(), String> {
        let lock = lock_file(lock)?;
        if lock.try_lock().is_err() {
            // Another one does this already.
            return Ok(());
        }
        let began = Instant::now();
        let window = loop {
            if let Some(Some(window)) = page(desktop) {
                break window;
            }
            if began.elapsed() > WINDOW_COMES {
                return Err("its window never opened".into());
            }
            std::thread::sleep(pause);
        };
        let mut answered = Instant::now();
        loop {
            match desktop.windows() {
                Some(windows) if windows.iter().any(|w| w.id == window) => answered = Instant::now(),
                Some(_) => break,
                // The desktop itself is gone, and all windows with it.
                None if answered.elapsed() > DESKTOP_GONE => break,
                None => {}
            }
            std::thread::sleep(pause);
        }
        self.quit()
    }

    fn show(&self) -> Result<(), String> {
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

/// Its window, if there's one, or `None` if the desktop doesn't answer.
fn page(desktop: &dyn Desktop) -> Option<Option<u64>> {
    Some(desktop.windows()?.iter().find(|w| is_window(&w.app_id)).map(|w| w.id))
}

/// Locked by whoever waits for the window to close.
fn watch_file() -> PathBuf {
    runtime_dir().join("alas-window")
}

fn lock_file(path: &Path) -> Result<fs::File, String> {
    path.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::File::create(path)).map_err(|e| format!("{}: {e}", path.display()))
}

/// Without a window, but with someone who waited for it to close, ALAS is about to end. Starting
/// it again has to wait for that.
fn await_quit(desktop: Option<&dyn Desktop>, lock: &Path) -> Result<(), String> {
    let lock = lock_file(lock)?;
    await_window(desktop, || lock.try_lock().is_err())
}

/// Waits while it's `busy` without a window, as it is when it starts and when it ends.
fn await_window(desktop: Option<&dyn Desktop>, busy: impl Fn() -> bool) -> Result<(), String> {
    let Some(desktop) = desktop else { return Ok(()) };
    let began = Instant::now();
    while page(desktop) == Some(None) && busy() {
        if began.elapsed() > QUITS {
            return Err("it's still opening or closing".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Whether a window shows its page, as browsers name those of a single page, or is Hemolane.
pub fn is_window(app_id: &str) -> bool {
    app_id.contains("127.0.0.1") || app_id == "hemolane"
}

/// Hemolane's program, where its README has it built.
fn program(hemolane: &Path) -> PathBuf {
    hemolane.join("build/hemolane-window")
}

/// The value of `--name value` or `--name=value`.
fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(i, arg)| match arg.strip_prefix(name)? {
        "" => args.get(i + 1).map(String::as_str),
        rest => rest.strip_prefix('='),
    })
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
        Alas::new(dir.to_str().unwrap(), "")
    }

    /// The same with a Hemolane beside it, which plays once there's a file for it too.
    pub fn fake_hemolane(dir: &Path) -> Alas {
        let alas = fake(dir);
        let home = dir.join("hemolane");
        for sub in ["build", "bridge"] {
            fs::create_dir_all(home.join(sub)).unwrap();
        }
        let bridge = home.join("bridge/panel_bridge.py");
        fs::write(&bridge, "exec 3>>\"$PWD/log/2026-01-02_alas.txt\"; while :; do sleep 0.1; done\n").unwrap();
        let bot = format!("\"$PWD/.venv/bin/python\" \"{}\" run alas state & bot=$!", bridge.display());
        let script = format!("#!/bin/sh\ntrap 'kill $bot; exit' TERM\nwhile [ ! -e play ]; do sleep 0.1; done\n{bot}\nwhile :; do sleep 0.1; done\n");
        let program = program(&home);
        fs::write(&program, script).unwrap();
        Command::new("chmod").arg("+x").arg(program).status().unwrap();
        Alas { hemolane: Some(home), ..alas }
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
    use super::testing::{fake, fake_hemolane, play, wait};
    use std::sync::atomic::{AtomicU64, Ordering};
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

    #[test]
    fn hemolane_stands_in_for_its_page() {
        let dir = tempfile::tempdir().unwrap();
        let alas = fake_hemolane(dir.path());
        assert_eq!((alas.doing(), alas.port()), (Doing::Nothing, HEMOLANE_PORT));
        alas.serve().unwrap();
        wait(|| alas.panel().is_some());
        assert!(alas.own().is_empty() && !alas.doing().plays(), "only the page starts");
        let before = alas.panel();
        alas.serve().unwrap();
        assert_eq!(alas.panel(), before, "left alone while it's there");
        play(&alas);
        assert_eq!(alas.bots().len(), 1);
        let other = Alas { dir: dir.path().into(), ..alas.clone() };
        assert!(other.pids().is_empty(), "another ALAS's");
        alas.quit().unwrap();
        assert!(alas.pids().is_empty());
    }

    /// Shows one page with this id, or none for 0, beside another window.
    struct Windows(AtomicU64);

    impl Desktop for Windows {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn windows(&self) -> Option<Vec<desktop::Window>> {
            let window = |id, app_id: &str| desktop::Window { id, app_id: app_id.into() };
            let page = Some(self.0.load(Ordering::SeqCst)).filter(|id| *id != 0).map(|id| window(id, "chrome-127.0.0.1__-Default"));
            Some([window(99, "firefox")].into_iter().chain(page).collect())
        }
        fn workspaces(&self) -> Option<Vec<String>> {
            None
        }
        fn screen(&self) -> Option<(f32, f32)> {
            None
        }
        fn focus_window(&self, _: u64) -> Option<()> {
            None
        }
        fn move_window(&self, _: u64, _: &str, _: bool) -> Option<()> {
            None
        }
    }

    #[test]
    fn it_ends_with_the_window_of_its_page() {
        let dir = tempfile::tempdir().unwrap();
        let alas = fake(dir.path());
        let (lock, windows, pause) = (dir.path().join("lock"), Windows(AtomicU64::new(0)), Duration::from_millis(10));
        alas.serve().unwrap();
        play(&alas);
        std::thread::scope(|scope| {
            let watch = scope.spawn(|| alas.end_with(&windows, &lock, pause));
            wait(|| lock_file(&lock).unwrap().try_lock().is_err());
            assert!(alas.doing().plays(), "its window is still to come");
            windows.0.store(5, Ordering::SeqCst);
            std::thread::sleep(pause * 20);
            assert!(alas.doing().plays() && !watch.is_finished());
            assert_eq!(alas.end_with(&windows, &lock, pause), Ok(()), "one is enough");
            assert_eq!(await_quit(Some(&windows), &lock), Ok(()), "nothing to wait for while it's open");
            assert!(alas.doing().plays());
            windows.0.store(0, Ordering::SeqCst);
            await_quit(Some(&windows), &lock).unwrap();
            assert!(alas.pids().is_empty(), "gone before it may start again");
            assert_eq!(watch.join().unwrap(), Ok(()));
        });
    }

    #[test]
    fn hemolane_opens_once_and_not_while_it_ends() {
        let dir = tempfile::tempdir().unwrap();
        let alas = fake_hemolane(dir.path());
        let windows = Windows(AtomicU64::new(0));
        alas.open_hemolane(Some(&windows)).unwrap();
        wait(|| alas.panel().is_some());
        let first = alas.panel();
        std::thread::scope(|scope| {
            let again = scope.spawn(|| alas.open_hemolane(Some(&windows)));
            std::thread::sleep(Duration::from_millis(200));
            assert!(!again.is_finished(), "its window is still to come");
            windows.0.store(5, Ordering::SeqCst);
            assert_eq!(again.join().unwrap(), Ok(()));
            assert_eq!(alas.panel(), first);
            // Closed, it takes a moment to end, and only then starts again.
            windows.0.store(0, Ordering::SeqCst);
            let again = scope.spawn(|| alas.open_hemolane(Some(&windows)));
            std::thread::sleep(Duration::from_millis(200));
            assert!(!again.is_finished());
            alas.quit().unwrap();
            assert_eq!(again.join().unwrap(), Ok(()));
        });
        wait(|| alas.panel().is_some());
        assert_ne!(alas.panel(), first);
        alas.quit().unwrap();
        assert!(is_window("hemolane") && is_window("chrome-127.0.0.1__-Default") && !is_window("hemolane.example"));
    }

    #[test]
    fn hemolane_waits_until_its_own_page_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let alas = fake_hemolane(dir.path());
        Alas { hemolane: None, ..alas.clone() }.serve().unwrap();
        wait(|| !alas.own().is_empty());
        assert!(alas.serve().is_err() && alas.panel().is_none());
        play(&alas);
        alas.stop().unwrap();
        wait(|| !alas.doing().plays());
        alas.quit().unwrap();
        assert!(alas.pids().is_empty());
    }

    #[test]
    fn hemolane_is_asked_to_stop() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let alas = fake_hemolane(dir.path());
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        // Started by hand, from its own folder.
        let mut command = Command::new("build/hemolane-window");
        command.args(["--alas=../alas", "--port", &port.to_string()]).current_dir(alas.hemolane.as_ref().unwrap());
        let mut panel = command.spawn().unwrap();
        wait(|| alas.panel().is_some());
        assert_eq!(alas.port(), port);
        let asked = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut request = [0; 4096];
            let read = stream.read(&mut request).unwrap();
            stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n").unwrap();
            String::from_utf8_lossy(&request[..read]).to_lowercase()
        });
        alas.stop().unwrap();
        let asked = asked.join().unwrap();
        assert!(asked.starts_with("post /api/bot/alas/stop ") && asked.contains("x-hemolane: 1"), "{asked}");
        panel.kill().unwrap();
        panel.wait().unwrap();
    }
}
