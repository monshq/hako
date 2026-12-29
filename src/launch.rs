//! Running games: natively, or through umu and Proton, each with a Wine prefix of its own.
//!
//! `hako run <slug>` stays for as long as its game does. It's what records the playtime and puts
//! the game's window in its place, so both work with the app's window closed and from a terminal.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use crate::alas::Alas;
use crate::cards;
use crate::desktop::{self, Desktop};
use crate::library::{self, Game};
use crate::playtime::{Recorder, Records};
use crate::process;
use crate::settings::{Dirs, Settings, write_whole};
use crate::waydroid::{self, Stopped, Waydroid};

/// What a game ended by [`stop`] exits with, as if by Ctrl+C: not a failure.
pub const STOPPED: i32 = 130;

const HEARTBEAT: Duration = Duration::from_secs(30);

type Environment = BTreeMap<OsString, OsString>;

/// Whether it's a Windows program, with a Wine prefix and all.
pub fn uses_wine(game: &Game) -> bool {
    !is_native(game) && !game.is_android()
}

pub fn is_native(game: &Game) -> bool {
    game.exe.ends_with(".sh")
}

/// The app id of a game's windows, the same for every game of a kind so one window rule can cover
/// them all: `wingame_<slug>` for native ones, `steam_app_<…>` for the others.
pub fn window_id(game: &Game) -> String {
    if game.is_android() {
        return waydroid::window_id(&game.android);
    }
    if is_native(game) { format!("wingame_{}", game.slug) } else { format!("steam_app_{}", steam_id(game)) }
}

/// What umu and Proton take for the Steam app id. Real ones bring umu's fixes for the game along;
/// made-up ones serve to name the windows. umu allows letters, digits and underscores.
fn steam_id(game: &Game) -> String {
    if game.appid.is_empty() || game.appid == "480" { game.slug.replace('-', "_") } else { game.appid.clone() }
}

#[derive(Clone, Debug)]
pub struct Launcher {
    pub dirs: Dirs,
    pub settings: Settings,
    /// Where GE-Proton builds are installed.
    pub protons: PathBuf,
    /// The kinds of graphics cards in this computer.
    pub cards: Vec<&'static str>,
    /// Whether to look for covers on Steam.
    pub online: bool,
    pub waydroid: Waydroid,
}

impl Launcher {
    pub fn from_env() -> Launcher {
        let home = std::env::home_dir().unwrap_or_default();
        let dirs = Dirs::from_env();
        let protons = library::xdg("XDG_DATA_HOME", &home, ".local/share").join("Steam/compatibilitytools.d");
        Launcher { settings: dirs.settings(), dirs, protons, cards: cards::installed(Path::new("/sys/class/drm")), online: true, waydroid: Waydroid::default() }
    }

    pub fn game(&self, slug: &str) -> Result<Game, String> {
        let library = library::load(&self.dirs.paths).map_err(|e| e.to_string())?;
        if let Some(broken) = library.broken.iter().find(|b| b.slug == slug) {
            return Err(format!("{slug}.conf can't be read: {}", broken.error));
        }
        library.get(slug).cloned().ok_or_else(|| format!("no game has the slug “{slug}”"))
    }

    pub fn prefix(&self, slug: &str) -> PathBuf {
        self.settings.prefixes.join(slug)
    }

    /// The environment to run a game, or tools in its prefix, in: what its config exports, then ours.
    fn environment(&self, game: &Game) -> Result<Environment, String> {
        let config = self.dirs.paths.configs.join(format!("{}.conf", game.slug));
        self.add_ours(config_environment(&config)?, game)
    }

    fn add_ours(&self, mut env: Environment, game: &Game) -> Result<Environment, String> {
        let mut set = |name: &str, value: OsString| env.insert(name.into(), value);
        if !cards::is_known(&game.gpu) {
            return Err(format!("GPU must be nvidia, amd or intel, not “{}”", game.gpu));
        }
        for (name, value) in cards::environment(&game.gpu, &self.cards) {
            set(name, value.into());
        }
        if is_native(game) {
            for name in ["SDL_VIDEO_X11_WMCLASS", "SDL_VIDEO_WAYLAND_WMCLASS", "SDL_APP_ID"] {
                set(name, window_id(game).into());
            }
        } else {
            set("WINEPREFIX", self.prefix(&game.slug).into());
            set("GAMEID", format!("umu-{}", steam_id(game)).into());
            set("STORE", "none".into());
            set("PROTONPATH", self.proton(game)?.into());
        }
        Ok(env)
    }

    /// The Proton build a game uses: the one its config names, or the newest.
    fn proton(&self, game: &Game) -> Result<PathBuf, String> {
        if !game.proton.is_empty() {
            let chosen = self.protons.join(&game.proton);
            return if chosen.is_dir() { Ok(chosen) } else { Err(format!("{} isn't installed", chosen.display())) };
        }
        let newest = self.installed_protons().pop().map(|name| self.protons.join(name));
        newest.ok_or_else(|| format!("no GE-Proton in {}", self.protons.display()))
    }

    /// Installed GE-Proton builds, oldest first.
    pub fn installed_protons(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(&self.protons) else { return Vec::new() };
        let names = entries.flatten().filter(|e| e.path().is_dir()).filter_map(|e| e.file_name().into_string().ok());
        let mut names: Vec<String> = names.filter(|n| n.starts_with("GE-Proton")).collect();
        names.sort_by_key(|n| version(n));
        names
    }

    /// Runs a program in the prefix of `game`, which may not be registered yet.
    pub(crate) fn run_for(&self, game: &Game, program: &[String]) -> Result<i32, String> {
        let env = config_environment(Path::new("/dev/null")).and_then(|base| self.add_ours(base, game))?;
        fs::create_dir_all(self.prefix(&game.slug)).map_err(|e| e.to_string())?;
        let status = Command::new("umu-run").args(program).env_clear().envs(env).status();
        status.map(exit_code).map_err(|e| format!("umu-run: {e}"))
    }

    /// Runs a Windows program in a game's prefix and waits for it.
    pub fn run_in_prefix(&self, slug: &str, program: &[String]) -> Result<i32, String> {
        let game = self.game(slug)?;
        if !uses_wine(&game) {
            return Err(format!("{} isn't a Windows game; it has no Wine prefix", game.name));
        }
        let env = self.environment(&game)?;
        fs::create_dir_all(self.prefix(slug)).map_err(|e| e.to_string())?;
        let status = Command::new("umu-run").args(program).env_clear().envs(env).status();
        status.map(exit_code).map_err(|e| format!("umu-run: {e}"))
    }

    /// Runs a game until it ends, and returns its exit code.
    pub fn run(&self, slug: &str, extra: &[String]) -> Result<i32, String> {
        let game = self.game(slug)?;
        if game.is_android() {
            return self.run_android(&game);
        }
        let exe = Path::new(&game.exe);
        if !exe.is_file() {
            return Err(format!("{} isn't there. Is its drive mounted?", game.exe));
        }
        let env = self.environment(&game)?;
        let log = self.dirs.paths.log(slug);
        let (mut command, how) = if is_native(&game) {
            make_executable(exe);
            let mut command = Command::new("sh");
            command.arg(exe);
            (command, "native".to_owned())
        } else {
            fs::create_dir_all(self.prefix(slug)).map_err(|e| format!("{}: {e}", self.prefix(slug).display()))?;
            let mut command = Command::new("umu-run");
            command.arg(exe);
            let proton = env.get(&OsString::from("PROTONPATH")).map(PathBuf::from).unwrap_or_default();
            (command, proton.file_name().unwrap_or_default().to_string_lossy().into_owned())
        };
        let output = start_log(&log, &format!("== {} via {how}", game.name)).map_err(|e| format!("{}: {e}", log.display()))?;
        command.args(&game.args).args(extra).env_clear().envs(env).stdin(Stdio::null());
        command.current_dir(exe.parent().unwrap_or(Path::new("/")));
        command.stdout(output.try_clone().map_err(|e| e.to_string())?).stderr(output);

        let records = Records::new(&self.dirs.data);
        report(records.recover());
        fs::remove_file(self.stop_mark(slug)).ok();
        let mut child = command.spawn().map_err(|e| match e.kind() {
            io::ErrorKind::NotFound if !is_native(&game) => "umu-run isn't installed (package umu-launcher)".into(),
            _ => e.to_string(),
        })?;
        let mut recorder = records.start(slug).map_err(|e| eprintln!("hako: no playtime: {e}")).ok();
        let mut placer = Placer::new(&self.settings, desktop::current());
        let mut beat = Instant::now();
        let (ended, end) = channel();
        std::thread::spawn(move || ended.send(child.wait()));
        let status = loop {
            match end.recv_timeout(placer.pause()) {
                Ok(status) => break status.map_err(|e| e.to_string())?,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err("lost track of the game".into()),
            }
            if beat.elapsed() >= HEARTBEAT {
                beat = Instant::now();
                if let Some(recorder) = &mut recorder {
                    report(recorder.beat());
                }
            }
            placer.place(&game);
        };
        if let Some(recorder) = recorder {
            report(recorder.finish());
        }
        let stopped = fs::remove_file(self.stop_mark(slug)).is_ok();
        Ok(if stopped { STOPPED } else { exit_code(status) })
    }

    /// Left by `stop` for `run`, to tell being stopped from crashing.
    fn stop_mark(&self, slug: &str) -> PathBuf {
        self.dirs.data.join(format!("stopping-{slug}"))
    }

    /// Ends a running game, however it was started.
    pub fn stop(&self, slug: &str) -> Result<(), String> {
        let game = self.game(slug)?;
        if game.is_android() {
            return self.stop_android(&game);
        }
        let pids = process::pids(&game, Path::new("/proc"));
        if pids.is_empty() {
            return Err(format!("{} isn't running", game.name));
        }
        self.ask_to_stop(slug)?;
        let ended = self.end(&game, &pids);
        if ended.is_err() {
            // It still runs, and could crash later.
            fs::remove_file(self.stop_mark(slug)).ok();
        }
        ended
    }

    fn end(&self, game: &Game, pids: &[u32]) -> Result<(), String> {
        let ended = if is_native(game) {
            Command::new("kill").args(pids.iter().map(u32::to_string)).status()
        } else {
            let wineserver = self.proton(game)?.join("files/bin/wineserver");
            Command::new(wineserver).arg("-k").env("WINEPREFIX", self.prefix(&game.slug)).status()
        };
        match ended {
            Ok(status) if status.success() => Ok(()),
            Ok(status) => Err(format!("couldn't stop {}: {status}", game.name)),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// What's written in the stop mark of an Android game to have it start again.
const AGAIN: &str = "again";
/// An app that restarts itself, as ALAS has it do, has no window for a moment.
const WINDOW_GONE: Duration = Duration::from_secs(10);
/// How long to wait for its first one.
const WINDOW_COMES: Duration = Duration::from_secs(120);

/// Android games. `hako run` is all there is of them outside the container, so it's what others
/// look for, and what does the stopping: others leave a mark for it.
impl Launcher {
    fn run_android(&self, game: &Game) -> Result<i32, String> {
        let mark = self.stop_mark(&game.slug);
        if !self.runners(game).is_empty() {
            return Err(format!("{} is already running", game.name));
        }
        let log = self.dirs.paths.log(&game.slug);
        let log = start_log(&log, &format!("== {} via Waydroid", game.name)).map_err(|e| format!("{}: {e}", log.display()))?;
        fs::remove_file(&mark).ok();
        let records = Records::new(&self.dirs.data);
        report(records.recover());
        let mut recorder = records.start(&game.slug).map_err(|e| eprintln!("hako: no playtime: {e}")).ok();
        let result = loop {
            match self.android_session(game, &log, &mark, &mut recorder, show_alas) {
                Ok(()) => break Ok(0),
                Err(Stopped::Failed(e)) => break Err(e),
                Err(Stopped::Asked) => {
                    let again = take_mark(&mark);
                    let ended = self.end_android(game, again);
                    match (ended, again) {
                        (Err(e), _) => break Err(e),
                        (Ok(()), true) => {}
                        (Ok(()), false) => break Ok(STOPPED),
                    }
                }
            }
        };
        if let Some(recorder) = recorder {
            report(recorder.finish());
        }
        result
    }

    /// Opens the game with the page of its ALAS, and stays until both are done.
    fn android_session(&self, game: &Game, mut log: &File, mark: &Path, recorder: &mut Option<Recorder>, show: fn(Alas, File)) -> Result<(), Stopped> {
        let asked = || mark.exists();
        if asked() {
            return Err(Stopped::Asked); // While Waydroid stopped, to start again with the game.
        }
        let desktop = desktop::current();
        let windows = || desktop.as_ref().and_then(|d| d.windows()).unwrap_or_default();
        let has_window = || match desktop.as_ref().and_then(|d| d.windows()) {
            Some(windows) => windows.iter().any(|w| process::owns_window(game, &w.app_id)),
            None => self.waydroid.has_process(&game.android),
        };
        if let Some(recorder) = recorder {
            recorder.count(false);
        }
        if !has_window() {
            self.waydroid.open(&game.android, log, &asked)?;
        }
        let alas = game.alas();
        if let Some(alas) = &alas {
            let showing = windows().iter().any(|w| crate::alas::is_window(&w.app_id));
            match (alas.serve(), log.try_clone()) {
                // The game can do without.
                (Err(e), _) => drop(writeln!(log, "ALAS: {e}")),
                (Ok(()), Ok(log)) if !showing => show(alas.clone(), log),
                _ => {}
            }
        }
        let (began, mut seen, mut beat) = (Instant::now(), None, Instant::now());
        loop {
            if asked() {
                return Err(Stopped::Asked);
            }
            let (window, plays) = (has_window(), alas.as_ref().is_some_and(|a| a.doing().plays()));
            if window {
                seen = Some(Instant::now());
            }
            match seen {
                // ALAS closes and opens the game as it needs.
                _ if plays => {}
                Some(seen) if seen.elapsed() > WINDOW_GONE => return Ok(()),
                None if began.elapsed() > WINDOW_COMES => return Err(Stopped::Failed("Its window never opened".into())),
                _ => {}
            }
            if let Some(recorder) = recorder {
                // What ALAS plays isn't playing.
                recorder.count(window && !plays);
                if beat.elapsed() >= HEARTBEAT {
                    beat = Instant::now();
                    report(recorder.beat());
                }
            }
            std::thread::sleep(self.waydroid.settle);
        }
    }

    /// Ends the game and its ALAS, and Waydroid with them unless another app is open there.
    fn end_android(&self, game: &Game, all: bool) -> Result<(), String> {
        game.alas().map_or(Ok(()), |alas| alas.quit())?;
        let windows = desktop::current().and_then(|d| d.windows()).unwrap_or_default();
        let others = windows.iter().any(|w| waydroid::is_window(&w.app_id) && !process::owns_window(game, &w.app_id));
        if others && !all {
            return if self.waydroid.close(&game.android) { Ok(()) } else { Err("Android didn't answer".into()) };
        }
        self.waydroid.stop()
    }

    /// The other processes that look after the game.
    fn runners(&self, game: &Game) -> Vec<u32> {
        let pids = process::pids(game, Path::new("/proc"));
        pids.into_iter().filter(|pid| *pid != std::process::id()).collect()
    }

    /// Takes the place of being asked to restart: whoever stops a game wants it gone.
    fn ask_to_stop(&self, slug: &str) -> Result<(), String> {
        let mark = self.stop_mark(slug);
        fs::create_dir_all(&self.dirs.data).and_then(|()| write_whole(&mark, b"")).map_err(|e| e.to_string())
    }

    /// Does nothing if the game was asked to stop or restart already.
    fn ask_to_restart(&self, slug: &str) -> Result<(), String> {
        let mark = self.stop_mark(slug);
        let new = mark.with_extension(format!("{}-again", std::process::id()));
        fs::create_dir_all(&self.dirs.data).and_then(|()| fs::write(&new, AGAIN)).map_err(|e| e.to_string())?;
        // Unlike a rename, this replaces nothing, and whoever looks for the mark finds it whole.
        let linked = fs::hard_link(&new, &mark);
        fs::remove_file(new).ok();
        match linked {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e.to_string()),
            _ => Ok(()),
        }
    }

    fn stop_android(&self, game: &Game) -> Result<(), String> {
        if self.runners(game).is_empty() {
            return self.end_android(game, false);
        }
        self.ask_to_stop(&game.slug)?;
        let began = Instant::now();
        while !self.runners(game).is_empty() {
            if began.elapsed() > Duration::from_secs(90) {
                return Err(format!("{} didn't stop", game.name));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    }

    /// Restarts Waydroid with an Android game in it. Whoever runs the game does it, or else this does,
    /// and then stays for as long as the game.
    pub fn restart(&self, slug: &str) -> Result<i32, String> {
        let game = self.game(slug)?;
        if !game.is_android() {
            return Err(format!("{} isn't an Android game", game.name));
        }
        if !self.runners(&game).is_empty() {
            return self.ask_to_restart(slug).map(|()| 0);
        }
        self.end_android(&game, true)?;
        self.run_android(&game)
    }

    /// Restarts Waydroid, with the game that runs in it if there is one, and waits until it's back.
    pub fn restart_waydroid(&self, games: &[Game]) -> Result<(), String> {
        if let Some(game) = games.iter().find(|g| g.is_android() && !self.runners(g).is_empty()) {
            // Whoever runs the game does it.
            self.ask_to_restart(&game.slug)?;
            let restarted = self.waydroid.wait_for_restart(&|| self.runners(game).is_empty());
            let mark = self.stop_mark(&game.slug);
            if restarted.is_err() && fs::read_to_string(&mark).is_ok_and(|s| s == AGAIN) {
                fs::remove_file(mark).ok(); // Nobody took it, and it shouldn't surprise anyone later.
            }
            return restarted.map_err(|why| match why {
                Stopped::Asked => format!("{} ended before Waydroid was back", game.name),
                Stopped::Failed(e) => e,
            });
        }
        fs::create_dir_all(&self.dirs.data).map_err(|e| e.to_string())?;
        let log = File::create(self.dirs.data.join("waydroid.log")).map_err(|e| e.to_string())?;
        self.waydroid.restart(&log)
    }

    /// Stops Waydroid, with the games that run in it.
    pub fn stop_waydroid(&self, games: &[Game]) -> Result<(), String> {
        for game in games.iter().filter(|g| g.is_android() && !self.runners(g).is_empty()) {
            self.stop_android(game)?;
        }
        self.waydroid.stop()
    }
}

/// Takes the mark away, and tells whether it asks to start again. It's moved before it's read, so
/// that a stop that comes meanwhile leaves a mark of its own, for the next look.
fn take_mark(mark: &Path) -> bool {
    let taken = mark.with_extension("taken");
    if fs::rename(mark, &taken).is_err() {
        return false;
    }
    let again = fs::read_to_string(&taken).is_ok_and(|s| s == AGAIN);
    fs::remove_file(taken).ok();
    again
}

/// Opens the page of ALAS once it's there, which takes a while.
fn show_alas(alas: Alas, mut log: File) {
    std::thread::spawn(move || {
        if let Err(e) = alas.open() {
            writeln!(log, "ALAS: {e}").ok();
        }
    });
}

fn report(result: io::Result<()>) {
    if let Err(e) = result {
        eprintln!("hako: playtime: {e}");
    }
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

fn start_log(file: &Path, header: &str) -> io::Result<File> {
    fs::create_dir_all(file.parent().unwrap_or(Path::new("/")))?;
    File::create(file)?.write_all(format!("{header}\n").as_bytes())?;
    OpenOptions::new().append(true).open(file)
}

/// Numbers in a name compare as numbers: GE-Proton9-20 comes before GE-Proton11-7.
pub fn version(name: &str) -> Vec<u64> {
    name.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect()
}

/// The environment a config leaves behind: this process's, plus what it exports.
fn config_environment(config: &Path) -> Result<Environment, String> {
    const SCRIPT: &str = r#"
        exec 3>&1 >/dev/null </dev/null
        set -euo pipefail
        NAME='' EXE='' APPID='' PROTON='' GPU=nvidia COVER='' SAVES='' ANDROID='' ALAS='' HEMOLANE='' ARGS=() CATEGORIES=()
        source "$1" 3>&-
        env -0 >&3
    "#;
    let out = Command::new("bash").args(["--noprofile", "--norc", "-c", SCRIPT, "hako"]).arg(config).output();
    let out = out.map_err(|e| format!("bash: {e}"))?;
    if !out.status.success() {
        return Err(format!("{}: {}", config.display(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    let variables = out.stdout.split(|b| *b == 0).filter_map(|v| {
        let at = v.iter().position(|b| *b == b'=')?;
        Some((OsString::from_vec(v[..at].to_vec()), OsString::from_vec(v[at + 1..].to_vec())))
    });
    // Bash's own housekeeping.
    Ok(variables.filter(|(name, _)| !["_", "SHLVL", "PWD", "OLDPWD"].iter().any(|own| name == own)).collect())
}

/// Copies unpacked on Windows lose the mark that lets Ren'Py's script start its binaries.
fn make_executable(script: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Some(lib) = script.parent().map(|d| d.join("lib")) else { return };
    let folders = fs::read_dir(lib).into_iter().flatten().flatten();
    let linux = folders.filter(|f| f.file_name().to_string_lossy().ends_with("linux-x86_64"));
    for file in linux.flat_map(|f| fs::read_dir(f.path()).into_iter().flatten().flatten()) {
        let Ok(meta) = file.metadata() else { continue };
        let mode = meta.permissions().mode();
        if meta.is_file() && mode & 0o100 == 0 {
            fs::set_permissions(file.path(), PermissionsExt::from_mode(mode | 0o100)).ok();
        }
    }
}

/// Moves a game's windows to the workspace from the settings, each once, when it opens.
struct Placer<'a> {
    target: Option<(&'a str, Box<dyn Desktop>)>,
    follow: bool,
    placed: HashSet<u64>,
    began: Instant,
}

impl Placer<'_> {
    fn new(settings: &Settings, desktop: Option<Box<dyn Desktop>>) -> Placer<'_> {
        let target = settings.workspace.as_deref().zip(desktop);
        Placer { target, follow: settings.follow, placed: HashSet::new(), began: Instant::now() }
    }

    fn place(&mut self, game: &Game) {
        let Some((workspace, desktop)) = &self.target else { return };
        for window in desktop.windows().unwrap_or_default() {
            if process::owns_window(game, &window.app_id) && self.placed.insert(window.id) {
                desktop.move_window(window.id, workspace, self.follow);
            }
        }
    }

    /// Windows mostly open in the first minutes, and then every moment on the wrong workspace shows.
    fn pause(&self) -> Duration {
        let hurry = self.target.is_some() && self.began.elapsed() < Duration::from_secs(180);
        Duration::from_millis(if hurry { 200 } else { 1000 })
    }
}

/// A launcher on folders of its own, for tests here and elsewhere.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use crate::library::Paths;

    pub struct Setup {
        pub dir: tempfile::TempDir,
        pub launcher: Launcher,
    }

    impl Setup {
        pub fn new() -> Setup {
            let dir = tempfile::tempdir().unwrap();
            let at = |name: &str| dir.path().join(name);
            let paths = Paths { configs: at("configs"), cache: at("cache") };
            fs::create_dir_all(&paths.configs).unwrap();
            fs::create_dir_all(at("protons/GE-Proton9-20/files/bin")).unwrap();
            fs::create_dir_all(at("protons/GE-Proton11-7")).unwrap();
            let settings = Settings { prefixes: at("prefixes"), ..Settings::default() };
            let launcher = Launcher { dirs: Dirs { paths, data: at("data"), config: at("config") }, settings, protons: at("protons"), cards: vec!["nvidia", "amd"], online: false, waydroid: waydroid::testing::fake(dir.path()) };
            Setup { dir, launcher }
        }

        /// Adds a game with `lines` in its config; `{dir}` stands for the test's folder.
        pub fn game(&self, slug: &str, lines: &str) -> Game {
            let lines = lines.replace("{dir}", self.dir.path().to_str().unwrap());
            fs::write(self.launcher.dirs.paths.configs.join(format!("{slug}.conf")), lines).unwrap();
            self.launcher.game(slug).unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::Setup;
    use super::*;
    use std::sync::{Arc, Mutex};

    fn var(env: &Environment, name: &str) -> Option<String> {
        env.get(&OsString::from(name)).map(|v| v.to_string_lossy().into_owned())
    }

    #[test]
    fn windows_games_get_a_prefix_a_proton_and_a_window_name() {
        let s = Setup::new();
        let game = s.game("iron-harbor", "EXE=/g/I.exe\nexport WINEDLLOVERRIDES=\"dinput8=n,b\" NOTE=$'two\\nlines'\nLOCAL=1");
        let env = s.launcher.environment(&game).unwrap();
        assert_eq!(var(&env, "WINEDLLOVERRIDES").as_deref(), Some("dinput8=n,b"));
        assert_eq!(var(&env, "NOTE").as_deref(), Some("two\nlines"));
        assert_eq!((var(&env, "LOCAL"), var(&env, "SHLVL")), (None, None), "only what's exported");
        assert!(var(&env, "PATH").is_some());
        assert!(var(&env, "WINEPREFIX").unwrap().ends_with("prefixes/iron-harbor"));
        assert!(var(&env, "PROTONPATH").unwrap().ends_with("GE-Proton11-7"), "11 is newer than 9");
        assert_eq!(var(&env, "GAMEID").as_deref(), Some("umu-iron_harbor"));
        assert_eq!(window_id(&game), "steam_app_iron_harbor");
        assert_eq!(var(&env, "__NV_PRIME_RENDER_OFFLOAD").as_deref(), Some("1"));

        let game = s.game("iron-harbor", "EXE=/g/I.exe\nAPPID=42\nGPU=amd\nPROTON=GE-Proton9-20");
        let env = s.launcher.environment(&game).unwrap();
        assert_eq!((var(&env, "GAMEID").as_deref(), window_id(&game).as_str()), (Some("umu-42"), "steam_app_42"));
        assert!(var(&env, "PROTONPATH").unwrap().ends_with("GE-Proton9-20"));
        assert_eq!((var(&env, "DXVK_FILTER_DEVICE_NAME").as_deref(), var(&env, "__NV_PRIME_RENDER_OFFLOAD")), (Some("AMD"), None));
    }

    #[test]
    fn mistakes_in_a_config_are_explained() {
        let s = Setup::new();
        let error = |lines: &str| s.launcher.environment(&s.game("x", lines)).unwrap_err();
        assert!(error("EXE=/g/x.exe\nGPU=matrox").contains("matrox"));
        assert!(error("EXE=/g/x.exe\nPROTON=GE-Proton1-1").contains("isn't installed"));
        s.game("x", "EXE=/nonexistent/x.exe");
        assert!(s.launcher.run("x", &[]).unwrap_err().contains("drive"));
        assert!(s.launcher.run("nope", &[]).unwrap_err().contains("nope"));
        assert!(s.launcher.stop("x").unwrap_err().contains("isn't running"));
    }

    #[test]
    fn a_native_game_runs_in_its_folder_with_its_arguments() {
        let s = Setup::new();
        let script = s.dir.path().join("Moss.sh");
        fs::write(&script, "echo \"$PWD|$SDL_APP_ID|$FROM_CONFIG|$*\"; sleep 1.2; exit 7\n").unwrap();
        s.game("moss", "NAME=Moss\nEXE={dir}/Moss.sh\nARGS=(-a 'b c')\nexport FROM_CONFIG=yes");
        assert_eq!(s.launcher.run("moss", &["--extra".into()]), Ok(7));
        let log = fs::read_to_string(s.launcher.dirs.paths.log("moss")).unwrap();
        let dir = s.dir.path().canonicalize().unwrap();
        assert_eq!(log, format!("== Moss via native\n{}|wingame_moss|yes|-a b c --extra\n", dir.display()));
        assert_eq!(Records::new(&s.launcher.dirs.data).totals()["moss"].seconds, 1);
    }

    #[test]
    fn a_stopped_game_didnt_fail() {
        let s = Setup::new();
        fs::write(s.dir.path().join("Moss.sh"), "sleep 30\n").unwrap();
        s.game("moss", "EXE={dir}/Moss.sh");
        std::thread::scope(|scope| {
            let running = scope.spawn(|| s.launcher.run("moss", &[]));
            let start = Instant::now();
            while s.launcher.stop("moss").is_err() {
                assert!(start.elapsed() < Duration::from_secs(10));
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(running.join().unwrap(), Ok(STOPPED));
        });
    }

    #[test]
    fn a_game_that_couldnt_be_stopped_can_still_crash() {
        let s = Setup::new();
        let game = s.game("moss", "EXE=/g/Moss.exe");
        // The newest Proton here has no wineserver to stop it with.
        let mut child = Command::new("sh").args(["-c", "sleep 20; :", "/g/Moss.exe"]).env("WINEPREFIX", s.launcher.prefix("moss")).spawn().unwrap();
        let start = Instant::now();
        while process::pids(&game, Path::new("/proc")).is_empty() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(20));
        }
        let stopped = s.launcher.stop("moss");
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(stopped.is_err() && !s.launcher.stop_mark("moss").exists(), "{stopped:?}");
    }

    #[test]
    fn android_games_run_with_their_alas_until_stopped() {
        let s = Setup::new();
        crate::alas::testing::fake(s.dir.path());
        let game = s.game("azur", "NAME=Azur\nANDROID=com.example.Azur\nALAS={dir}/alas\nCATEGORIES=(Android)");
        assert!(game.is_android() && !uses_wine(&game) && window_id(&game) == "waydroid.com.example.Azur");
        assert!(process::owns_window(&game, "waydroid.com.example.Azur") && !process::owns_window(&game, ""));
        let (launcher, alas) = (&s.launcher, game.alas().unwrap());
        let mark = launcher.stop_mark("azur");
        fs::create_dir_all(&launcher.dirs.data).unwrap();
        let log = File::create(s.dir.path().join("log")).unwrap();
        std::thread::scope(|scope| {
            let session = scope.spawn(|| launcher.android_session(&game, &log, &mark, &mut None, |_, _| ()));
            crate::alas::testing::play(&alas);
            assert!(launcher.waydroid.has_process("com.example.Azur") && !session.is_finished());
            launcher.ask_to_stop("azur").unwrap();
            assert_eq!(session.join().unwrap(), Err(Stopped::Asked));
        });
        launcher.end_android(&game, true).unwrap();
        assert!(!alas.doing().plays() && !launcher.waydroid.is_up());
        assert!(launcher.run_in_prefix("azur", &["winecfg".into()]).is_err());
    }

    #[test]
    fn a_stop_wins_over_a_restart_whichever_comes_first() {
        let s = Setup::new();
        let (launcher, mark) = (&s.launcher, s.launcher.stop_mark("azur"));
        launcher.ask_to_restart("azur").unwrap();
        launcher.ask_to_restart("azur").unwrap();
        assert!(take_mark(&mark) && !mark.exists());
        launcher.ask_to_restart("azur").unwrap();
        launcher.ask_to_stop("azur").unwrap();
        assert!(!take_mark(&mark));
        launcher.ask_to_stop("azur").unwrap();
        launcher.ask_to_restart("azur").unwrap();
        assert!(!take_mark(&mark));
        assert_eq!(fs::read_dir(&launcher.dirs.data).unwrap().count(), 0, "nothing is left behind");

        // One that comes while the game restarts keeps Waydroid from starting for nothing.
        let game = s.game("azur", "ANDROID=com.example.Azur");
        launcher.ask_to_stop("azur").unwrap();
        let log = File::create(s.dir.path().join("log")).unwrap();
        assert_eq!(launcher.android_session(&game, &log, &mark, &mut None, |_, _| ()), Err(Stopped::Asked));
        assert!(waydroid::testing::calls(s.dir.path()).is_empty());
    }

    /// Stands in for the `hako run` of an Android game, doing `work` once it's asked to restart.
    fn runner(s: &Setup, slug: &str, work: &str) -> std::process::Child {
        let (dir, mark) = (s.dir.path().display(), s.launcher.stop_mark(slug));
        let script = s.dir.path().join("runner");
        fs::write(&script, format!("cd '{dir}'; until [ -e '{}' ]; do sleep 0.02; done; {work}\n", mark.display())).unwrap();
        let child = Command::new("bash").arg(script).args(["run", slug]).spawn().unwrap();
        let (game, start) = (s.launcher.game(slug).unwrap(), Instant::now());
        while s.launcher.runners(&game).is_empty() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        child
    }

    #[test]
    fn restarting_waydroid_under_a_game_takes_until_its_back() {
        let s = Setup::new();
        let game = s.game("restarted", "NAME=Azur\nANDROID=com.example.Azur");
        let up = || Command::new(s.dir.path().join("waydroid")).args(["session", "start"]).status().unwrap();
        up();
        let work = format!("rm '{}'; sleep 0.2; ./waydroid session stop; sleep 0.3; ./waydroid session start; touch back; sleep 20", s.launcher.stop_mark("restarted").display());
        let mut child = runner(&s, "restarted", &work);
        let restarted = s.launcher.restart_waydroid(std::slice::from_ref(&game));
        let back = s.launcher.waydroid.is_up();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!((restarted, back), (Ok(()), true));
        let calls = waydroid::testing::calls(s.dir.path());
        assert_eq!(calls, ["waydroid session start", "waydroid session stop", "waydroid session start"], "once");

        // One that ends instead leaves nothing behind.
        let mut child = runner(&s, "restarted", "exit");
        let waiting = std::thread::spawn(move || child.wait());
        let ended = s.launcher.restart_waydroid(&[game]).unwrap_err();
        waiting.join().unwrap().unwrap();
        assert!(ended.contains("Azur ended"), "{ended}");
        assert!(!s.launcher.stop_mark("restarted").exists());
    }

    type Moves = Arc<Mutex<Vec<(u64, String, bool)>>>;

    struct FakeDesktop(Moves);

    impl Desktop for FakeDesktop {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn windows(&self) -> Option<Vec<desktop::Window>> {
            let window = |id, app_id: &str| desktop::Window { id, app_id: app_id.into() };
            Some(vec![window(1, "firefox"), window(2, "steam_app_moss"), window(3, "moss.exe")])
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
        fn move_window(&self, window: u64, workspace: &str, follow: bool) -> Option<()> {
            self.0.lock().unwrap().push((window, workspace.into(), follow));
            Some(())
        }
    }

    #[test]
    fn only_the_games_windows_move_once_and_only_if_wanted() {
        let game = Game { slug: "moss".into(), exe: "/g/Moss.exe".into(), ..Game::default() };
        let moves = Moves::default();
        let settings = Settings { workspace: Some("game".into()), follow: false, ..Settings::default() };
        let mut placer = Placer::new(&settings, Some(Box::new(FakeDesktop(moves.clone()))));
        placer.place(&game);
        placer.place(&game);
        assert_eq!(*moves.lock().unwrap(), [(2, "game".into(), false), (3, "game".into(), false)]);
        moves.lock().unwrap().clear();
        let settings = Settings::default();
        Placer::new(&settings, Some(Box::new(FakeDesktop(moves.clone())))).place(&game);
        assert!(moves.lock().unwrap().is_empty());
    }
}
