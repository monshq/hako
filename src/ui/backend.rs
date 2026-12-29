//! The threads behind the window: loading the library, running games, watching which ones run.
//! They report through a channel that the window drains in `poll`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use rune::Waker;

use crate::add::{Looked, Proposal};
use crate::alas::Doing;
use crate::desktop;
use crate::discover::Model;
use crate::folders;
use crate::launch::Launcher;
use crate::library::{self, Game, Library};
use crate::playtime::{Played, Records};
use crate::process::{self, Exit, Readiness, Runner, Seen, Stage};
use crate::proton::{self, Step};
use crate::settings::{Agent, GameFolder, Settings, write_whole};
use crate::startup::Starts;
use crate::uninstall::Plan;
use crate::waydroid::{Meter, Status, Waydroid};

/// How often to look for games started or closed outside this app.
const WATCH_EVERY: Duration = Duration::from_secs(3);
/// The same while a game starts, when the moment it shows up matters.
const WATCH_STARTING: Duration = Duration::from_millis(400);
/// How often to look at Waydroid and ALAS, also while a game starts.
const ANDROID_EVERY: Duration = Duration::from_secs(2);
/// How often a download shows how far it is.
const PROGRESS_EVERY: Duration = Duration::from_millis(150);
/// How long sizes count as current while the games stay the same.
const SIZES_LAST: Duration = Duration::from_secs(600);

#[derive(Debug)]
pub enum Event {
    Loaded(Result<Library, String>),
    /// What was seen of each game, without those that don't run.
    Running(BTreeMap<String, Seen>),
    /// How Waydroid does, or `None` while it's stopped, and the ALAS of each game that has one.
    Android { waydroid: Option<Status>, alas: HashMap<String, Doing> },
    /// A game started here ended, or at least its runner did: `seen` is from after that.
    Exited { slug: String, exit: Exit, seen: Option<Seen> },
    Played(HashMap<String, Played>),
    /// How many seconds games take to start, for those that were started before, by `startup::key`.
    Starts(HashMap<String, f64>),
    /// How many bytes the games' folders hold, without the games that aren't there.
    Sized(HashMap<String, u64>),
    /// What uninstalling a game can remove.
    Plan { slug: String, plan: Result<Plan, String> },
    /// New games to look over before they're added, the folders without any, and what went wrong
    /// with the LLM.
    Found { games: Vec<Proposal>, without: Vec<String>, trouble: Option<String> },
    /// The models a program offers.
    Models { agent: Agent, models: Result<Vec<Model>, String> },
    /// GE-Proton is being installed: which build, and how far that is.
    Proton { name: String, step: Step },
    ProtonDone(Result<String, String>),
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

/// Where to look for new games.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// A folder full of them.
    Games(GameFolder),
    /// The folder of one, or of a series, and the category for it.
    Game(PathBuf, String),
}

enum Watch {
    Games(Vec<Game>),
    /// A game was just launched here: look often until it's there.
    Launched(String),
    /// The runner of one ended. The window hears of it from the watcher, after another look, so
    /// that nothing it saw before can come later.
    Exited(String, Exit),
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
        let waydroid = launcher.waydroid.clone();
        thread::spawn(move || watch(&orders, &to_window, &waydroid));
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
            reports.send(Event::Starts(Starts::new(&dirs.data).all_expected()));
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
            let size = |g: &Game| if g.is_android() { None } else { Some((g.slug.clone(), folders::size(&folders::home(g, &game_folders))?)) };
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

    /// Looks for new games, in the folders given or in the one of a single game, and has the LLM check
    /// them if `ask` is set.
    pub fn find(&self, places: Vec<Place>, ask: bool) {
        let (launcher, reports) = (self.launcher.clone(), self.reports.clone());
        thread::spawn(move || {
            let (mut games, mut without, mut trouble) = (Vec::new(), Vec::new(), None);
            for place in places {
                let (folder, found) = match place {
                    Place::Games(folder) => (folder.path.clone(), launcher.scan(&folder)),
                    Place::Game(dir, category) => {
                        let known = library::load(&launcher.dirs.paths).map(|l| l.games).unwrap_or_default();
                        let new = |g| if let Looked::New(game) = g { Some(game) } else { None };
                        let found = launcher.look_at_all(&dir, &category, &known);
                        (dir, found.map(|games| (games.into_iter().filter_map(new).collect(), Vec::new())))
                    }
                };
                match found {
                    Ok((mut found, none)) => {
                        if ask && trouble.is_none() && !found.is_empty() {
                            trouble = launcher.consult(&folder, &mut found).err();
                        }
                        games.extend(found);
                        without.extend(none);
                    }
                    Err(e) => without.push(e),
                }
            }
            reports.send(Event::Found { games, without, trouble });
        });
    }

    pub fn update_proton(&self) {
        let (launcher, reports) = (self.launcher.clone(), self.reports.clone());
        thread::spawn(move || {
            let update = || {
                let latest = proton::latest()?;
                if !launcher.wants(&latest) {
                    return Ok(format!("{} is the newest, and it's installed.", latest.name));
                }
                let mut told = None;
                launcher.install_proton(&latest, &mut |step| {
                    // A download tells far more often than anyone could see.
                    let downloading = matches!(step, Step::Downloading { .. });
                    if !downloading || told.is_none_or(|at: Instant| at.elapsed() > PROGRESS_EVERY) {
                        told = Some(Instant::now());
                        reports.send(Event::Proton { name: latest.name.clone(), step });
                    }
                })?;
                Ok(format!("{} is installed.", latest.name))
            };
            let result = update();
            reports.send(Event::ProtonDone(result));
        });
    }

    pub fn list_models(&self, agent: Agent, refresh: bool) {
        let (launcher, reports) = (self.launcher.clone(), self.reports.clone());
        thread::spawn(move || {
            let models = launcher.models(agent, refresh);
            reports.send(Event::Models { agent, models });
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

    /// Takes over the settings as they are on disk, where another window may have changed them.
    pub fn read_settings(&mut self) -> Settings {
        self.launcher.settings = self.launcher.dirs.settings();
        self.launcher.settings.clone()
    }

    pub fn change_settings(&mut self, settings: &Settings) -> std::io::Result<()> {
        self.launcher.settings.clone_from(settings);
        self.launcher.dirs.save(settings)
    }

    pub fn launch(&self, slug: &str) {
        let (runner, slug, data) = (self.runner.clone(), slug.to_owned(), self.launcher.dirs.data.clone());
        let (reports, watcher) = (self.reports.clone(), self.watcher.clone());
        watcher.send(Watch::Launched(slug.clone())).ok();
        thread::spawn(move || {
            let exit = match runner.launch(&slug) {
                Ok(game) => game.wait(),
                Err(e) => Exit::Failed { title: "failed to start", reason: e.to_string() },
            };
            watcher.send(Watch::Exited(slug, exit)).ok();
            reports.send(Event::Played(Records::new(&data).totals()));
        });
    }

    /// How many seconds a game most likely takes to start, by its `startup::key`.
    pub fn expected_start(&self, key: &str) -> Option<f64> {
        Starts::new(&self.launcher.dirs.data).expected(key)
    }

    /// Remembers how long a start took, unless it's only when the wait for the game was given up.
    pub fn started(&self, key: &str, seconds: f64) {
        // Less than a second is no start: an Android game was open already.
        if (1.0..Readiness::GIVE_UP.as_secs_f64()).contains(&seconds) {
            // Without it there's no progress bar the next time, and nothing else is wrong.
            let starts = Starts::new(&self.launcher.dirs.data);
            starts.record(key, seconds).ok();
            self.reports.send(Event::Starts(starts.all_expected()));
        }
    }

    pub fn runner(&self) -> &Runner {
        &self.runner
    }

    pub fn next_event(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }
}

/// Puts together what was found out about each game.
fn seen(
    games: &[Game],
    stages: &BTreeMap<String, Stage>,
    ready: &BTreeSet<String>,
    launched: &BTreeMap<String, Instant>,
    looked_after: &BTreeSet<String>,
) -> BTreeMap<String, Seen> {
    let is_android = |slug: &str| games.iter().any(|g| g.slug == slug && g.is_android());
    let runners = looked_after.iter().map(|slug| (slug, Seen::Runner));
    // A Windows game lives as long as its runner, even if its processes can't be told from others.
    let children = launched.keys().map(|slug| (slug, if is_android(slug) { Seen::Runner } else { Seen::Running }));
    let running = stages.keys().map(|slug| (slug, if ready.contains(slug) { Seen::Ready } else { Seen::Running }));
    // Later ones say more, and take the place of earlier ones.
    runners.chain(children).chain(running).map(|(slug, seen)| (slug.clone(), seen)).collect()
}

fn watch(orders: &Receiver<Watch>, reports: &Reports, waydroid: &Waydroid) {
    let (mut meter, mut looked, mut android) = (Meter::default(), None::<Instant>, None);
    let (mut games, mut last) = (Vec::new(), BTreeMap::new());
    // The games whose runners were started here and haven't ended, and when.
    let mut launched = BTreeMap::<String, Instant>::new();
    let mut readiness = Readiness::default();
    let mut hurry_until = Instant::now();
    loop {
        // An Android game runs only once its window is there, which can take a while.
        let starting = |(slug, at): (&String, &Instant)| last.get(slug) != Some(&Seen::Ready) && at.elapsed() < Readiness::GIVE_UP;
        let hurry = readiness.waiting() || launched.iter().any(starting) || Instant::now() < hurry_until;
        let mut exited = None;
        match orders.recv_timeout(if hurry { WATCH_STARTING } else { WATCH_EVERY }) {
            Ok(Watch::Games(new)) => games = new,
            Ok(Watch::Launched(slug)) => drop(launched.insert(slug, Instant::now())),
            Ok(Watch::Exited(slug, exit)) => {
                launched.remove(&slug);
                // Its last processes may still be on their way out.
                hurry_until = Instant::now() + WATCH_EVERY;
                exited = Some((slug, exit));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let has_android = games.iter().any(Game::is_android);
        let window_ids = || desktop::current()?.windows().map(|w| w.into_iter().map(|w| w.app_id).collect::<Vec<_>>());
        let mut windows = if has_android { window_ids() } else { None };
        let stages = process::running(&games, Path::new("/proc"), windows.as_deref());
        if !has_android && !stages.is_empty() {
            windows = window_ids();
        }
        let ready = readiness.update(&games, &stages, windows.as_deref(), Instant::now());
        let seen = seen(&games, &stages, &ready, &launched, &process::looked_after(&games, Path::new("/proc")));
        if seen != last {
            last.clone_from(&seen);
            reports.send(Event::Running(seen));
        }
        if let Some((slug, exit)) = exited {
            let seen = last.get(&slug).copied();
            reports.send(Event::Exited { slug, exit, seen });
        }
        if has_android && looked.is_none_or(|at| at.elapsed() >= ANDROID_EVERY) {
            looked = Some(Instant::now());
            let alas: HashMap<_, _> = games.iter().filter_map(|g| Some((g.slug.clone(), g.alas()?.doing()))).collect();
            let seen = Some((waydroid.status(&mut meter), alas));
            if seen != android {
                android.clone_from(&seen);
                if let Some((waydroid, alas)) = seen {
                    reports.send(Event::Android { waydroid, alas });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_seen_of_a_game_is_the_most_that_is_known() {
        let game = |slug: &str, android: &str| Game { slug: slug.into(), android: android.into(), ..Game::default() };
        let games = [game("moss", ""), game("iron", ""), game("azur", "com.example.Azur"), game("lane", "com.example.Lane")];
        let set = |slugs: &[&str]| slugs.iter().map(|s| (*s).to_owned()).collect::<BTreeSet<_>>();
        let look = |running: &[&str], ready: &[&str], launched: &[&str], looked_after: &[&str]| {
            let stages = running.iter().map(|s| ((*s).to_owned(), Stage::Game)).collect();
            let launched = launched.iter().map(|s| ((*s).to_owned(), Instant::now())).collect();
            seen(&games, &stages, &set(ready), &launched, &set(looked_after))
        };
        let expect = |all: &[(&str, Seen)]| all.iter().map(|(s, seen)| ((*s).to_owned(), *seen)).collect::<BTreeMap<_, _>>();
        assert_eq!(look(&["moss", "iron"], &["iron"], &["moss", "iron"], &[]), expect(&[("moss", Seen::Running), ("iron", Seen::Ready)]));
        assert_eq!(look(&[], &[], &["moss", "azur"], &["lane"]), expect(&[("moss", Seen::Running), ("azur", Seen::Runner), ("lane", Seen::Runner)]));
        assert_eq!(look(&["azur"], &["azur"], &["azur"], &["azur"]), expect(&[("azur", Seen::Ready)]));
    }
}
