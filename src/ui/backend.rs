//! The threads behind the window: loading the library, running games, watching which ones run.
//! They report through a channel that the window drains in `poll`.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use rune::Waker;

use crate::desktop;
use crate::library::{self, Game, Library, Paths};
use crate::process::{self, Exit, Readiness, Runner};

/// How often to look for games started or closed outside this app.
const WATCH_EVERY: Duration = Duration::from_secs(3);
/// The same while a game starts, when the moment it shows up matters.
const WATCH_STARTING: Duration = Duration::from_millis(400);

#[derive(Debug)]
pub enum Event {
    Loaded(Result<Library, String>),
    /// `ready` are the running games that also have shown up on screen.
    Running { running: BTreeSet<String>, ready: BTreeSet<String> },
    Exited { slug: String, exit: Exit },
}

pub struct Backend {
    paths: Paths,
    wingame: Runner,
    reports: Reports,
    events: Receiver<Event>,
    watcher: Sender<Watch>,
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
    pub fn start(paths: Paths, wingame: Runner, waker: Waker) -> Backend {
        let (events, received) = channel();
        let reports = Reports { events, waker };
        let (watcher, orders) = channel();
        let to_window = reports.clone();
        thread::spawn(move || watch(&orders, &to_window));
        let backend = Backend { paths, wingame, reports, events: received, watcher };
        backend.reload();
        backend
    }

    pub fn reload(&self) {
        let (paths, reports, watcher) = (self.paths.clone(), self.reports.clone(), self.watcher.clone());
        thread::spawn(move || {
            let library = library::load(&paths).map_err(|e| format!("{}: {e}", paths.configs.display()));
            if let Ok(library) = &library {
                watcher.send(Watch::Games(library.games.clone())).ok();
            }
            reports.send(Event::Loaded(library));
        });
    }

    pub fn launch(&self, slug: &str) {
        let (wingame, slug) = (self.wingame.clone(), slug.to_owned());
        let (reports, watcher) = (self.reports.clone(), self.watcher.clone());
        watcher.send(Watch::Launched).ok();
        thread::spawn(move || {
            let exit = match wingame.launch(&slug) {
                Ok(game) => game.wait(),
                Err(e) => Exit::Failed { title: "failed to start", reason: e.to_string() },
            };
            reports.send(Event::Exited { slug, exit });
            watcher.send(Watch::Now).ok();
        });
    }

    pub fn wingame(&self) -> &Runner {
        &self.wingame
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
