//! The threads behind the window: loading the library, running games, watching which ones run.
//! They report through a channel that the window drains in `poll`.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use rune::Waker;

use crate::desktop;
use crate::folders;
use crate::launch::Launcher;
use crate::library::{self, Game, Library};
use crate::playtime::{Played, Records};
use crate::process::{self, Exit, Readiness, Runner};
use crate::settings::{Settings, write_whole};
use crate::uninstall::Plan;

/// How often to look for games started or closed outside this app.
const WATCH_EVERY: Duration = Duration::from_secs(3);
/// The same while a game starts, when the moment it shows up matters.
const WATCH_STARTING: Duration = Duration::from_millis(400);
/// How long sizes count as current while the games stay the same.
const SIZES_LAST: Duration = Duration::from_secs(600);

#[derive(Debug)]
pub enum Event {
    Loaded(Result<Library, String>),
    /// `ready` are the running games that also have shown up on screen.
    Running { running: BTreeSet<String>, ready: BTreeSet<String> },
    Exited { slug: String, exit: Exit },
    Played(HashMap<String, Played>),
    /// How many bytes the games' folders hold, without the games that aren't there.
    Sized(HashMap<String, u64>),
    /// What uninstalling a game can remove.
    Plan { slug: String, plan: Result<Plan, String> },
    /// A background job ended, with what to tell about it.
    Done { job: String, result: Result<String, String> },
}

pub struct Backend {
    launcher: Launcher,
    runner: Runner,
    reports: Reports,
    events: Receiver<Event>,
    watcher: Sender<Watch>,
    measured: Arc<Mutex<Option<Measured>>>,
}

/// What was measured last, and when, so that coming back to the window doesn't do it all again.
struct Measured {
    games: Vec<(String, String)>,
    at: Instant,
}

enum Watch {
    Games(Vec<Game>),
    /// Something was just launched: look often for a moment.
    Launched,
    Now,
}

#[derive(Clone)]
struct Reports {
    events: Sender<Event>,
    waker: Waker,
}

impl Reports {
    fn send(&self, event: Event) {
        // Fails only once the window is gone, when nobody needs the news.
        if self.events.send(event).is_ok() {
            (self.waker)();
        }
    }
}

impl Backend {
    /// Starts watching and loading at once.
    pub fn start(launcher: Launcher, runner: Runner, waker: Waker) -> Backend {
        let (events, received) = channel();
        let reports = Reports { events, waker };
        let (watcher, orders) = channel();
        let to_window = reports.clone();
        thread::spawn(move || watch(&orders, &to_window));
        let backend = Backend { launcher, runner, reports, events: received, watcher, measured: Arc::default() };
        backend.reload();
        backend
    }

    pub fn reload(&self) {
        let (dirs, reports, watcher) = (self.launcher.dirs.clone(), self.reports.clone(), self.watcher.clone());
        let (measured, game_folders) = (self.measured.clone(), self.launcher.settings.game_folders.clone());
        thread::spawn(move || {
            let paths = &dirs.paths;
            let library = library::load(paths).map_err(|e| format!("{}: {e}", paths.configs.display()));
            if let Ok(library) = &library {
                watcher.send(Watch::Games(library.games.clone())).ok();
            }
            let games = library.as_ref().map(|l| l.games.clone()).unwrap_or_default();
            // What the games are sorted by comes first, so they show up in order.
            let records = Records::new(&dirs.data);
            records.recover().ok(); // It's only housekeeping; the next try may work.
            reports.send(Event::Played(records.totals()));
            let sizes_file = dirs.data.join("sizes.json");
            if measured.lock().unwrap_or_else(PoisonError::into_inner).is_none() {
                let known = std::fs::read(&sizes_file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
                reports.send(Event::Sized(known.unwrap_or_default()));
            }
            reports.send(Event::Loaded(library));
            // Comes last, since it can take some seconds. Holding the lock keeps reloads from
            // measuring the same at the same time.
            let mut measured = measured.lock().unwrap_or_else(PoisonError::into_inner);
            let these: Vec<_> = games.iter().map(|g| (g.slug.clone(), g.exe.clone())).collect();
            if measured.as_ref().is_some_and(|m| m.games == these && m.at.elapsed() < SIZES_LAST) {
                return;
            }
            let size = |g: &Game| Some((g.slug.clone(), folders::size(&folders::home(g, &game_folders))?));
            let sizes: HashMap<String, u64> = games.iter().filter_map(size).collect();
            let saved = serde_json::to_vec(&sizes).map(|json| write_whole(&sizes_file, &json));
            drop(saved); // Only for the order at the next start.
            reports.send(Event::Sized(sizes));
            *measured = Some(Measured { games: these, at: Instant::now() });
        });
    }

    /// Runs `work` on a thread of its own, then reports and reloads the library.
    pub fn job(&self, job: &str, work: impl FnOnce(&Launcher) -> Result<String, String> + Send + 'static) {
        let (launcher, reports, job) = (self.launcher.clone(), self.reports.clone(), job.to_owned());
        thread::spawn(move || {
            let result = work(&launcher);
            reports.send(Event::Done { job, result });
        });
    }

    pub fn plan_uninstall(&self, slug: &str) {
        let (launcher, reports, slug) = (self.launcher.clone(), self.reports.clone(), slug.to_owned());
        thread::spawn(move || {
            let plan = launcher.plan_uninstall(&slug);
            reports.send(Event::Plan { slug, plan });
        });
    }

    pub fn launcher(&self) -> &Launcher {
        &self.launcher
    }

    pub fn change_settings(&mut self, settings: &Settings) -> std::io::Result<()> {
        self.launcher.settings.clone_from(settings);
        self.launcher.dirs.save(settings)
    }

    pub fn launch(&self, slug: &str) {
        let (runner, slug, data) = (self.runner.clone(), slug.to_owned(), self.launcher.dirs.data.clone());
        let (reports, watcher) = (self.reports.clone(), self.watcher.clone());
        watcher.send(Watch::Launched).ok();
        thread::spawn(move || {
            let exit = match runner.launch(&slug) {
                Ok(game) => game.wait(),
                Err(e) => Exit::Failed { title: "failed to start", reason: e.to_string() },
            };
            reports.send(Event::Exited { slug, exit });
            watcher.send(Watch::Now).ok();
            reports.send(Event::Played(Records::new(&data).totals()));
        });
    }

    pub fn runner(&self) -> &Runner {
        &self.runner
    }

    pub fn next_event(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

fn watch(orders: &Receiver<Watch>, reports: &Reports) {
    let (mut games, mut last) = (Vec::new(), (BTreeSet::new(), BTreeSet::new()));
    let mut readiness = Readiness::default();
    let mut hurry_until = Instant::now();
    loop {
        let hurry = readiness.waiting() || Instant::now() < hurry_until;
        match orders.recv_timeout(if hurry { WATCH_STARTING } else { WATCH_EVERY }) {
            Ok(Watch::Games(new)) => games = new,
            Ok(Watch::Launched) => hurry_until = Instant::now() + WATCH_EVERY,
            Ok(Watch::Now) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let stages = process::running(&games, Path::new("/proc"));
        let windows = if stages.is_empty() { None } else { desktop::current().and_then(|d| d.windows()).map(|w| w.into_iter().map(|w| w.app_id).collect::<Vec<_>>()) };
        let ready = readiness.update(&games, &stages, windows.as_deref(), Instant::now());
        let seen = (stages.into_keys().collect(), ready);
        if seen != last {
            last.clone_from(&seen);
            reports.send(Event::Running { running: seen.0, ready: seen.1 });
        }
    }
}
