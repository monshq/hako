//! Android apps, which run in Waydroid: one container for all of them, with a window of its own for
//! each app that's open. Waydroid pauses the whole container while no app is.
//!
//! What can be seen from outside, in `/proc` and the container's cgroup, is read there: asking
//! Waydroid itself takes a while and wakes a paused container, and adb hangs on one.

use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Where adb listens in the container.
const ADB_PORT: u16 = 5555;
/// For adb, which waits forever on a device that went quiet.
const ADB_SECONDS: &str = "10";
/// Linux counts the start of processes in these, per second.
const TICKS: f64 = 100.0;

#[derive(Clone, Debug)]
pub struct Waydroid {
    pub waydroid: OsString,
    pub adb: OsString,
    pub proc: PathBuf,
    pub cgroup: PathBuf,
    /// Where the kernel's modules are, and which ones are loaded.
    pub modules: PathBuf,
    pub loaded: PathBuf,
    /// How long Android needs to itself after some steps. Shorter in tests.
    pub settle: Duration,
}

impl Default for Waydroid {
    fn default() -> Waydroid {
        Waydroid {
            waydroid: "waydroid".into(),
            adb: "adb".into(),
            proc: "/proc".into(),
            cgroup: "/sys/fs/cgroup/lxc.payload.waydroid".into(),
            modules: "/usr/lib/modules".into(),
            loaded: "/sys/module".into(),
            settle: Duration::from_secs(1),
        }
    }
}

/// How a running container is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub paused: bool,
    /// Minutes since it was started.
    pub minutes: u64,
    /// In bytes, to the next 10 MB so that not every look finds something new.
    pub memory: Option<u64>,
    /// Percent of one processor core.
    pub cpu: Option<u32>,
}

/// Measures how busy the container is, which takes two looks.
#[derive(Debug, Default)]
pub struct Meter(Option<(u64, Instant)>);

/// Why a wait ended before what it was for.
#[derive(Debug, PartialEq, Eq)]
pub enum Stopped {
    /// Someone wants the game stopped.
    Asked,
    Failed(String),
}

impl Waydroid {
    /// The process around the container.
    fn container(&self) -> Option<u32> {
        let is = |args: &[String]| args.first().is_some_and(|a| a.ends_with("lxc-start")) && args.iter().any(|a| a == "waydroid");
        self.processes(is).into_iter().next()
    }

    fn processes(&self, wanted: impl Fn(&[String]) -> bool) -> Vec<u32> {
        let entries = fs::read_dir(&self.proc).into_iter().flatten().flatten();
        let pids = entries.filter_map(|e| e.file_name().to_str()?.parse().ok());
        pids.filter(|&pid| wanted(&arguments(&self.proc, pid))).collect()
    }

    pub fn is_up(&self) -> bool {
        self.container().is_some()
    }

    fn is_paused(&self) -> bool {
        fs::read_to_string(self.cgroup.join("cgroup.freeze")).is_ok_and(|s| s.trim() == "1")
    }

    /// `None` while Waydroid is stopped.
    pub fn status(&self, meter: &mut Meter) -> Option<Status> {
        let Some(pid) = self.container() else {
            meter.0 = None;
            return None;
        };
        let read = |file: &str| fs::read_to_string(self.cgroup.join(file)).ok();
        let used = read("cpu.stat").and_then(|s| s.lines().find_map(|l| l.strip_prefix("usage_usec ")?.parse::<u64>().ok()));
        let before = std::mem::replace(&mut meter.0, used.map(|used| (used, Instant::now())));
        let cpu = before.zip(used).map(|((before, at), used)| {
            let passed = at.elapsed().as_micros().max(1) as f64;
            (used.saturating_sub(before) as f64 / passed * 100.0).round() as u32
        });
        let memory = read("memory.current").and_then(|s| s.trim().parse::<u64>().ok());
        Some(Status {
            paused: self.is_paused(),
            minutes: self.age(pid).unwrap_or_default() as u64 / 60,
            memory: memory.map(|bytes| bytes.div_ceil(10_000_000) * 10_000_000),
            cpu,
        })
    }

    /// For how many seconds a process has been there.
    fn age(&self, pid: u32) -> Option<f64> {
        let stat = fs::read_to_string(self.proc.join(format!("{pid}/stat"))).ok()?;
        // The name in brackets can hold spaces; what's after it can't.
        let start: f64 = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()?;
        let uptime: f64 = fs::read_to_string(self.proc.join("uptime")).ok()?.split_whitespace().next()?.parse().ok()?;
        Some((uptime - start / TICKS).max(0.0))
    }

    /// Whether a process of the app is there, which Android also starts and keeps without a window.
    pub fn has_process(&self, package: &str) -> bool {
        !self.processes(|args| args.first().is_some_and(|a| a == package)).is_empty()
    }

    fn is_started(&self) -> bool {
        self.ask(&["prop", "get", "sys.boot_completed"]).trim() == "1"
    }

    fn ask(&self, args: &[&str]) -> String {
        let out = Command::new(&self.waydroid).args(args).stdin(Stdio::null()).output();
        out.map(|out| String::from_utf8_lossy(&out.stdout).into_owned()).unwrap_or_default()
    }

    /// Whether an update of Linux took away the modules of the one that runs, before the one for
    /// Waydroid's network was loaded.
    fn needs_reboot(&self) -> bool {
        let Ok(release) = fs::read_to_string(self.proc.join("sys/kernel/osrelease")) else { return false };
        self.modules.is_dir() && !self.modules.join(release.trim()).exists() && !self.loaded.join("bridge").exists()
    }

    /// Starts Waydroid if it isn't running, and waits until Android is there.
    fn start(&self, log: &File, asked: &dyn Fn() -> bool) -> Result<(), Stopped> {
        let failed = |e: String| Stopped::Failed(e);
        if !self.is_up() {
            if self.needs_reboot() {
                return Err(failed("Linux was updated. Restart the computer, then Waydroid can start again".into()));
            }
            let output = || log.try_clone().map_err(|e| failed(e.to_string()));
            // It stays for as long as the session, so it mustn't end with this process.
            let mut session = Command::new("setsid");
            session.arg("-f").arg(&self.waydroid).args(["session", "start"]).stdin(Stdio::null()).stdout(output()?).stderr(output()?);
            let status = session.status().map_err(|e| failed(format!("setsid: {e}")))?;
            if !status.success() {
                return Err(failed("Waydroid couldn't be started".into()));
            }
            self.wait(60, "Waydroid to start", asked, || self.is_up())?;
        }
        self.wait(120, "Android to start", asked, || self.is_started())
    }

    fn launch(&self, package: &str, log: &File) -> Result<(), Stopped> {
        let failed = |e: std::io::Error| Stopped::Failed(format!("{}: {e}", self.waydroid.to_string_lossy()));
        let (out, err) = (log.try_clone().map_err(failed)?, log.try_clone().map_err(failed)?);
        Command::new(&self.waydroid).args(["app", "launch", package]).stdin(Stdio::null()).stdout(out).stderr(err).status().map_err(failed)?;
        Ok(())
    }

    /// Opens an app's window, starting Waydroid first if need be, and waits until the app is there.
    ///
    /// While Android starts, it runs some apps in the background before their files can be reached.
    /// Such an app finds nothing of what it downloaded and wants to download it all again, so it's ended first.
    pub fn open(&self, package: &str, log: &File, asked: &dyn Fn() -> bool) -> Result<(), Stopped> {
        if self.is_up() && self.is_paused() {
            // Woken from a long pause, Android may restart itself and lose the app, or hang.
            self.stop().map_err(Stopped::Failed)?;
        }
        self.start(log, asked)?;
        self.wait(60, "Android's network", asked, || self.connect())?;
        self.wait(60, "Android's storage", asked, || self.shell(&["ls", "/sdcard/Android/data"]).is_some())?;
        std::thread::sleep(self.settle * 3);
        self.close(package);
        // A window isn't enough: without one for each app, it shows Android's home screen just as well.
        for _ in 0..4 {
            self.launch(package, log)?;
            match self.wait(15, "the app", asked, || self.is_in_front(package)) {
                Err(Stopped::Failed(_)) => {}
                done => return done,
            }
        }
        Err(Stopped::Failed("Android didn't open the app".into()))
    }

    fn is_in_front(&self, package: &str) -> bool {
        let activities = self.shell(&["dumpsys", "activity", "activities"]).unwrap_or_default();
        let app = format!(" {package}/");
        activities.lines().any(|l| l.contains("ResumedActivity") && l.contains(&app))
    }

    fn serial(&self) -> Option<String> {
        let status = self.ask(&["status"]);
        let ip = status.lines().find_map(|l| l.strip_prefix("IP address:"))?.trim();
        ip.parse::<std::net::Ipv4Addr>().ok().map(|ip| format!("{ip}:{ADB_PORT}"))
    }

    fn adb(&self, args: &[&str]) -> Option<String> {
        let out = Command::new("timeout").arg(ADB_SECONDS).arg(&self.adb).args(args).stdin(Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Connects adb, which ALAS needs too.
    fn connect(&self) -> bool {
        self.serial().is_some_and(|serial| self.adb(&["connect", &serial]).is_some_and(|said| said.contains("connected to")))
    }

    fn shell(&self, command: &[&str]) -> Option<String> {
        let serial = self.serial()?;
        self.adb(&[&["-s", &serial, "shell"], command].concat())
    }

    /// Ends an app, if Android is awake to do it.
    pub fn close(&self, package: &str) -> bool {
        !self.is_paused() && self.shell(&["am", "force-stop", package]).is_some()
    }

    /// Stops Waydroid and everything in it.
    pub fn stop(&self) -> Result<(), String> {
        if !self.is_up() {
            return Ok(());
        }
        let status = Command::new(&self.waydroid).args(["session", "stop"]).stdin(Stdio::null()).stdout(Stdio::null()).status();
        status.map_err(|e| format!("{}: {e}", self.waydroid.to_string_lossy()))?;
        match self.wait(30, "Waydroid to stop", &|| false, || !self.is_up()) {
            Err(Stopped::Failed(e)) => Err(e),
            _ => {
                // Apps crash while loading in a session started right after another.
                std::thread::sleep(self.settle * 5);
                Ok(())
            }
        }
    }

    /// Stops Waydroid and starts it again, without any app.
    pub fn restart(&self, log: &File) -> Result<(), String> {
        self.stop()?;
        match self.start(log, &|| false) {
            Err(Stopped::Failed(e)) => Err(e),
            _ => Ok(()),
        }
    }

    /// Waits while someone else restarts it, unless `gave_up` tells that they no longer do.
    pub fn wait_for_restart(&self, gave_up: &dyn Fn() -> bool) -> Result<(), Stopped> {
        self.wait(90, "Waydroid to stop", gave_up, || !self.is_up())?;
        self.wait(180, "Waydroid to start again", gave_up, || self.is_up() && self.is_started())
    }

    fn wait(&self, seconds: u32, what: &str, asked: &dyn Fn() -> bool, done: impl Fn() -> bool) -> Result<(), Stopped> {
        let began = Instant::now();
        loop {
            if asked() {
                return Err(Stopped::Asked);
            }
            if done() {
                return Ok(());
            }
            if began.elapsed() > self.settle * seconds {
                return Err(Stopped::Failed(format!("Waited for {what} for too long")));
            }
            std::thread::sleep(self.settle / 2);
        }
    }
}

/// A process's command line; empty if it can't be read.
pub(crate) fn arguments(proc: &Path, pid: u32) -> Vec<String> {
    let line = fs::read(proc.join(format!("{pid}/cmdline"))).unwrap_or_default();
    line.split(|b| *b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect()
}

/// The app id of an app's windows.
pub fn window_id(package: &str) -> String {
    format!("waydroid.{package}")
}

/// Whether a window belongs to Waydroid, whichever app it's of.
pub fn is_window(app_id: &str) -> bool {
    let id = app_id.to_lowercase();
    id == "waydroid" || id.starts_with("waydroid.")
}

/// How long something has been running: "5 min", "3 h 12 min", "2 days 4 h".
pub fn uptime(minutes: u64) -> String {
    let (days, hours) = (minutes / 1440, minutes / 60 % 24);
    match minutes {
        0 => "less than a minute".into(),
        1..60 => format!("{minutes} min"),
        60..1440 => format!("{hours} h {} min", minutes % 60),
        _ => format!("{days} {} {hours} h", if days == 1 { "day" } else { "days" }),
    }
}

/// A Waydroid made of scripts and files, for tests here and elsewhere.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    pub fn script(file: &Path, body: &str) {
        // In the place of an earlier one, which can't be written to while it runs.
        let new = file.with_extension("new");
        fs::write(&new, format!("#!/usr/bin/env bash\n{body}")).unwrap();
        fs::set_permissions(&new, PermissionsExt::from_mode(0o755)).unwrap();
        fs::rename(new, file).unwrap();
    }

    /// Everything it's asked to do ends up in `calls`.
    pub fn fake(dir: &Path) -> Waydroid {
        let at = |name: &str| dir.join(name);
        fs::create_dir_all(at("cgroup")).unwrap();
        fs::create_dir_all(at("proc")).unwrap();
        fs::write(at("proc/uptime"), "10000.00 5.0\n").unwrap();
        fs::write(at("cgroup/cgroup.freeze"), "0\n").unwrap();
        fs::write(at("cgroup/memory.current"), "2901234567\n").unwrap();
        fs::write(at("cgroup/cpu.stat"), "usage_usec 5000000\nuser_usec 1\n").unwrap();
        let here = dir.display();
        script(&at("waydroid"), &format!(
            r#"cd "{here}"; echo "waydroid $*" >>calls
            case "$1 $2" in
                "session start") mkdir -p proc/50; printf 'lxc-start\0-n\0waydroid\0' >proc/50/cmdline
                    echo "50 (lxc start) S $(seq -s ' ' 1 18) 280000 0" >proc/50/stat ;;
                "session stop") rm -rf proc/50 proc/60 ;;
                "app launch") echo 0 >cgroup/cgroup.freeze; mkdir -p proc/60; printf '%s\0' "$3" >proc/60/cmdline ;;
                "prop get") echo 1 ;;
                "status ") printf 'Session:\tRUNNING\nIP address:\t192.168.240.112\n' ;;
            esac"#));
        script(&at("adb"), &format!(
            r#"cd "{here}"; echo "adb $*" >>calls
            [[ $* == *force-stop* ]] && rm -rf proc/60
            [[ $* == *activities && -e proc/60 ]] && echo "  topResumedActivity=ActivityRecord{{1 u0 $(tr -d '\0' <proc/60/cmdline)/.Main t2}}"
            [[ $1 == connect ]] && echo "connected to $2"; exit 0"#));
        Waydroid { waydroid: at("waydroid").into(), adb: at("adb").into(), proc: at("proc"), cgroup: at("cgroup"), modules: at("modules"), loaded: at("loaded"), settle: Duration::from_millis(20) }
    }

    /// What it was asked to do, without the questions.
    pub fn calls(dir: &Path) -> Vec<String> {
        let calls = fs::read_to_string(dir.join("calls")).unwrap_or_default();
        let question = |c: &str| ["waydroid prop", "waydroid status", "adb connect", "dumpsys"].iter().any(|q| c.contains(q));
        calls.lines().filter(|c| !question(c)).map(|c| c.replace("adb -s 192.168.240.112:5555 shell ", "adb ")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{calls, fake};
    use super::*;

    const APP: &str = "com.example.Moss";

    fn log(dir: &Path) -> File {
        File::create(dir.join("log")).unwrap()
    }

    #[test]
    fn an_app_opens_once_android_can_reach_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let w = fake(dir.path());
        assert!(!w.is_up());
        w.open(APP, &log(dir.path()), &|| false).unwrap();
        assert!(w.is_up() && w.has_process(APP));
        let expected = ["waydroid session start", "adb ls /sdcard/Android/data", "adb am force-stop com.example.Moss", "waydroid app launch com.example.Moss"];
        assert_eq!(calls(dir.path()), expected);
        w.stop().unwrap();
        assert!(!w.is_up());
    }

    #[test]
    fn a_paused_android_starts_again_instead_of_waking_up() {
        let dir = tempfile::tempdir().unwrap();
        let w = fake(dir.path());
        w.ask(&["session", "start"]);
        fs::write(dir.path().join("cgroup/cgroup.freeze"), "1").unwrap();
        w.open(APP, &log(dir.path()), &|| false).unwrap();
        let calls = calls(dir.path());
        assert_eq!(calls[..3], ["waydroid session start", "waydroid session stop", "waydroid session start"]);
        assert!(w.is_in_front(APP) && !w.is_in_front("com.example"));
    }

    #[test]
    fn an_app_that_got_lost_is_launched_again() {
        let dir = tempfile::tempdir().unwrap();
        let w = fake(dir.path());
        // The first time nothing comes of it.
        let script = dir.path().join("waydroid");
        let body = fs::read_to_string(&script).unwrap().replace("\"app launch\")", "\"app launch\") [ -e once ] || { touch once; exit; };");
        testing::script(&script, &body);
        let w = Waydroid { settle: Duration::from_millis(10), ..w };
        w.open(APP, &log(dir.path()), &|| false).unwrap();
        assert_eq!(calls(dir.path()).iter().filter(|c| c.starts_with("waydroid app launch")).count(), 2);
    }

    #[test]
    fn waiting_ends_when_asked_or_after_too_long() {
        let dir = tempfile::tempdir().unwrap();
        let w = fake(dir.path());
        assert_eq!(w.open(APP, &log(dir.path()), &|| true), Err(Stopped::Asked));
        testing::script(&dir.path().join("waydroid"), "exit 0");
        let Err(Stopped::Failed(why)) = Waydroid { settle: Duration::from_millis(2), ..w }.open(APP, &log(dir.path()), &|| false) else { panic!() };
        assert!(why.contains("Waited for"), "{why}");
    }

    #[test]
    fn an_updated_linux_needs_a_reboot_unless_the_network_is_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let w = fake(dir.path());
        let make = |folder: &str| fs::create_dir_all(dir.path().join(folder)).unwrap();
        make("proc/sys/kernel");
        fs::write(dir.path().join("proc/sys/kernel/osrelease"), "7.3.9-2\n").unwrap();
        assert!(!w.needs_reboot(), "modules are somewhere else");
        make("modules/7.4.0-1");
        let Err(Stopped::Failed(why)) = w.open(APP, &log(dir.path()), &|| false) else { panic!() };
        assert!(why.contains("Restart the computer") && calls(dir.path()).is_empty(), "{why}");
        make("loaded/bridge");
        assert!(!w.needs_reboot());
        fs::remove_dir(dir.path().join("loaded/bridge")).unwrap();
        make("modules/7.3.9-2");
        assert!(!w.needs_reboot());
    }

    #[test]
    fn the_status_comes_from_the_container() {
        let dir = tempfile::tempdir().unwrap();
        let w = fake(dir.path());
        let mut meter = Meter::default();
        assert_eq!(w.status(&mut meter), None);
        w.ask(&["session", "start"]);
        let first = w.status(&mut meter).unwrap();
        // Started 2800 s after the computer, which has been up for 10000 s.
        assert_eq!(first, Status { paused: false, minutes: 120, memory: Some(2_910_000_000), cpu: None });
        fs::write(dir.path().join("cgroup/cgroup.freeze"), "1").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let second = w.status(&mut meter).unwrap();
        assert_eq!((second.paused, second.cpu), (true, Some(0)));
    }

    #[test]
    fn windows_and_times() {
        assert!(is_window("waydroid.com.example.Moss") && is_window("Waydroid") && !is_window("waydroidish"));
        let read = [0, 5, 192, 1440, 4329].map(uptime);
        assert_eq!(read, ["less than a minute", "5 min", "3 h 12 min", "1 day 0 h", "3 days 0 h"]);
    }
}
