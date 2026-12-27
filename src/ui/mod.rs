//! The window: its state, what input does to it, and how it starts.

mod backdrop;
mod android;
mod backend;
mod bolts;
mod effects;
mod panels;
mod popup;
mod scenes;
mod spinner;
mod view;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rune::{App, AppSpec, Image, ImageCache, Key, KeyEvent, PointerPress, SurfaceFit, TextEdit, Tx, Waker};
use rune_kit::AnsiLog;

use crate::alas::Doing;
use crate::curate::Change;
use crate::filter::{self, Category, Filter};
use crate::discover::Model;
use crate::folders;
use crate::launch::Launcher;
use crate::library::{Cover, Game, Library};
use crate::playtime::Played;
use crate::process::{Exit, Runner};
use crate::proton::Step;
use crate::settings::{Agent, Settings, Sort};
use crate::startup;
use crate::waydroid::Status;
use backend::{Backend, Event};
use panels::{Panel, Review};
pub use popup::run as run_launcher;
use popup::Popup;

/// Covers are decoded once at this size in points, for a 2x display; cells never grow past it.
const COVER_DECODE: [f32; 2] = [view::CELL_MAX, view::CELL_MAX / view::COVER_RATIO];
const _: () = assert!(view::CELL_MAX * 2.0 <= crate::curate::MIN_COVER_WIDTH as f32);

/// What the desktop knows the window by; the .desktop file has the same.
const APP_ID: &str = "hako";

pub struct State {
    backend: Option<Backend>,
    images: Option<ImageCache>,
    covers: HashMap<String, (Cover, Image)>,
    /// Slugs in `covers` whose picture was still being decoded at the last look.
    decoding: Vec<String>,
    library: Library,
    load: Load,
    search: TextEdit,
    category: Category,
    /// The grid: indices into `library.games`, and the one selected.
    visible: Vec<usize>,
    selected: usize,
    categories: Vec<Category>,
    /// How many columns the last view laid out; Up and Down move by it.
    columns: Cell<usize>,
    /// Started here and not over yet.
    launched: BTreeSet<String>,
    /// Seen running, however started.
    running: BTreeSet<String>,
    /// When each running game started and showed up, for the effects around its cover.
    activity: HashMap<String, Activity>,
    /// The blurred cover behind the grid, and its game.
    backdrop: Option<(String, Image)>,
    /// When the selection last moved to another game; the backdrop follows once it rests.
    moved: f64,
    /// The window's clock, as of the last frame.
    now: f64,
    /// Newest last, one per game.
    notices: Vec<Notice>,
    log: Option<LogWindow>,
    /// When to look for new lines in an open log.
    log_due: f64,
    /// When to move the bars and stopwatches of starting games on.
    progress_due: f64,
    panel: Option<Panel>,
    /// New games to look over, once no other dialog is in the way.
    found: Option<Review>,
    settings: Settings,
    /// What each LLM program offers.
    models: BTreeMap<Agent, Models>,
    proton: ProtonUpdate,
    played: HashMap<String, Played>,
    /// How many seconds each game takes to start, where that's known, by `startup::key`.
    starts: HashMap<String, f64>,
    /// Bytes on disk, for the games that are there.
    sizes: HashMap<String, u64>,
    /// The game whose menu is open, and where.
    menu: Option<(String, PointerPress)>,
    /// How Waydroid does, or `None` while it's stopped.
    waydroid: Option<Status>,
    /// What the ALAS of each game that has one is doing.
    alas: HashMap<String, Doing>,
    /// Background jobs that run, by what they're about.
    jobs: BTreeSet<String>,
    /// Changes to configs, by slug: made one after the other, the first one now.
    changes: VecDeque<(String, Change)>,
    log_text: AnsiLog,
    /// The next change takes effect without moving anything.
    snap: bool,
    /// A snapshot scene set the state up: leave it as it is.
    frozen: bool,
    /// Set in the launcher, which is for starting games and nothing else.
    popup: Option<Popup>,
}

/// What the settings show about installing GE-Proton.
#[derive(Debug, Default)]
enum ProtonUpdate {
    #[default]
    Idle,
    /// Asking which build is the newest.
    Asking,
    Installing(String, Step),
    Done(Result<String, String>),
}

impl ProtonUpdate {
    fn runs(&self) -> bool {
        matches!(self, ProtonUpdate::Asking | ProtonUpdate::Installing(..))
    }
}

#[derive(Debug, Default)]
struct Models {
    list: Vec<Model>,
    asking: bool,
    /// Why they couldn't be listed the last time.
    trouble: Option<String>,
}

/// Moments on the window's clock.
#[derive(Clone, Debug, Default, PartialEq)]
struct Activity {
    /// When it was launched from this window; `None` for games found running.
    started: Option<f64>,
    /// When it showed up on screen.
    ready: Option<f64>,
    /// How many seconds it should take from one to the other, going by the last times.
    expected: Option<f64>,
    /// What its time is kept under, going by how Waydroid was at the launch.
    key: String,
}

/// How long the selection rests before the backdrop follows, so it doesn't flicker through every
/// cover while an arrow key is held.
const BACKDROP_REST: f64 = 0.6;

#[derive(Debug, PartialEq, Eq)]
enum Load {
    Loading,
    Ready,
    Failed(String),
}

struct Notice {
    slug: String,
    title: String,
    detail: String,
    failed: bool,
    /// When it goes away by itself, on the window's clock.
    until: Option<f64>,
}

/// How often the time of a starting game moves on, in seconds: its stopwatch shows tenths.
const PROGRESS_EVERY: f64 = 0.1;

const CHANGING: &str = "Saving changes";

/// How long good news stays.
const NEWS_LASTS: f64 = 6.0;

struct LogWindow {
    title: String,
    /// The game it's of; its log is read again while the window is open.
    slug: Option<String>,
    /// The file behind it, for opening in another app.
    path: Option<PathBuf>,
    /// Its game may have logged more since the last look.
    live: bool,
}

impl State {
    fn new() -> State {
        let mut search = TextEdit::new("");
        search.focused = true;
        State {
            backend: None,
            images: None,
            covers: HashMap::new(),
            decoding: Vec::new(),
            library: Library::default(),
            load: Load::Loading,
            search,
            category: Category::default(),
            visible: Vec::new(),
            selected: 0,
            categories: filter::categories(&[]),
            columns: Cell::new(1),
            launched: BTreeSet::new(),
            running: BTreeSet::new(),
            activity: HashMap::new(),
            backdrop: None,
            moved: f64::MIN,
            now: 0.0,
            notices: Vec::new(),
            log: None,
            log_due: 0.0,
            progress_due: 0.0,
            panel: None,
            found: None,
            settings: Settings::default(),
            models: BTreeMap::new(),
            proton: ProtonUpdate::default(),
            played: HashMap::new(),
            starts: HashMap::new(),
            sizes: HashMap::new(),
            menu: None,
            waydroid: None,
            alas: HashMap::new(),
            jobs: BTreeSet::new(),
            changes: VecDeque::new(),
            log_text: AnsiLog::new(),
            snap: false,
            frozen: false,
            popup: None,
        }
    }

    fn start(&mut self, launcher: Launcher, runner: Runner, waker: Waker) {
        if self.frozen {
            return;
        }
        self.images = Some(ImageCache::new(waker.clone()));
        self.settings = launcher.settings.clone();
        self.backend = Some(Backend::start(launcher, runner, waker));
    }

    fn selected_game(&self) -> Option<&Game> {
        self.visible.get(self.selected).map(|&i| &self.library.games[i])
    }

    fn is_running(&self, slug: &str) -> bool {
        self.launched.contains(slug) || self.running.contains(slug)
    }

    /// Brings `activity` in line with what runs, after either set changed. `ready` are the games
    /// seen on screen.
    fn track_activity(&mut self, ready: &BTreeSet<String>) {
        let (launched, running, now) = (&self.launched, &self.running, self.now);
        self.activity.retain(|slug, _| launched.contains(slug) || running.contains(slug));
        for slug in launched {
            self.activity.entry(slug.clone()).or_insert_with(|| {
                let key = self.library.get(slug).map_or_else(|| slug.clone(), |g| startup::key(g, self.waydroid.as_ref()));
                let expected = self.backend.as_ref().and_then(|b| b.expected_start(&key));
                Activity { started: Some(now), ready: None, expected, key }
            });
        }
        for slug in running {
            let a = self.activity.entry(slug.clone()).or_insert(Activity { ready: Some(now), ..Activity::default() });
            if ready.contains(slug) && a.ready.is_none() {
                a.ready = Some(now);
                if let Some((backend, started)) = self.backend.as_ref().zip(a.started) {
                    backend.started(&a.key, now - started);
                }
            }
        }
    }

    /// Follows the selection with the backdrop. Returns whether it changed.
    fn update_backdrop(&mut self, tx: &mut Tx) -> bool {
        let selected = self.selected_game().map(|g| g.slug.clone());
        if self.backdrop.as_ref().map(|(slug, _)| slug) == selected.as_ref() {
            return false;
        }
        let rest = self.moved + BACKDROP_REST - self.now;
        if rest > 0.0 && self.backdrop.is_some() {
            tx.wake_after(Duration::from_secs_f64(rest));
            return false;
        }
        let Some(slug) = selected else { return self.backdrop.take().is_some() };
        if self.decoding.contains(&slug) {
            return false;
        }
        let blurred = self.cover(&slug).zip(self.images.as_ref()).and_then(|(c, images)| backdrop::blurred(c, images));
        let had = self.backdrop.is_some();
        self.backdrop = blurred.map(|image| (slug, image));
        had || self.backdrop.is_some()
    }

    fn has_failed(&self, slug: &str) -> bool {
        self.notices.iter().any(|n| n.failed && n.slug == slug)
    }

    /// Recomputes the grid after the library or the filter changed, and loads the covers it needs.
    fn refilter(&mut self) {
        self.categories = filter::categories(&self.library.games);
        if !self.categories.contains(&self.category) {
            self.category = Category::default();
        }
        let filter = Filter { query: self.search.text.clone(), category: self.category.clone() };
        self.visible = filter.apply(&self.library.games);
        if self.search.text.trim().is_empty() {
            // A search has the best match first instead.
            let (games, played) = (&self.library.games, &self.played);
            let of = |i: usize| played.get(&games[i].slug).copied().unwrap_or_default();
            match self.settings.sort {
                Sort::Name => {}
                Sort::Recent => self.visible.sort_by_key(|&i| std::cmp::Reverse(of(i).last)),
                Sort::MostPlayed => self.visible.sort_by_key(|&i| std::cmp::Reverse(of(i).seconds)),
                Sort::Size => self.visible.sort_by_key(|&i| std::cmp::Reverse(self.sizes.get(&games[i].slug))),
            }
        }
        self.selected = self.selected.min(self.visible.len().saturating_sub(1));
        self.load_covers();
    }

    /// Puts the grid in order again after what it's sorted by changed, with the same game selected.
    fn resort(&mut self) {
        let selected = self.selected_game().map(|g| g.slug.clone());
        self.refilter();
        if let Some(slug) = selected {
            self.select_slug(&slug);
        }
    }

    /// Starts decoding covers of games in the grid; decoding happens off the UI thread.
    fn load_covers(&mut self) {
        let Some(images) = &self.images else { return };
        for &i in &self.visible {
            let Game { slug, cover: Some(cover), .. } = &self.library.games[i] else { continue };
            if self.covers.get(slug).is_some_and(|(loaded, _)| loaded == cover) {
                continue;
            }
            if let Some((_, old)) = self.covers.remove(slug) {
                images.evict(old.id()); // Same path, new picture: the cache would return the old one.
            }
            let image = images.file_resized(&cover.path, COVER_DECODE, 2.0, SurfaceFit::Fill);
            self.covers.insert(slug.clone(), (cover.clone(), image));
            self.decoding.push(slug.clone());
        }
    }

    /// Whether a cover finished decoding since the last call, so the view has something new.
    fn covers_arrived(&mut self) -> bool {
        let before = self.decoding.len();
        let covers = &self.covers;
        self.decoding.retain(|slug| covers.get(slug).is_some_and(|(_, i)| !i.is_ready() && i.error().is_none()));
        self.decoding.len() != before
    }

    fn cover(&self, slug: &str) -> Option<&Image> {
        self.covers.get(slug).map(|(_, image)| image).filter(|i| i.is_ready())
    }

    fn set_library(&mut self, library: Library) {
        let selected = self.selected_game().map(|g| g.slug.clone());
        self.covers.retain(|slug, _| library.get(slug).is_some_and(|g| g.cover.is_some()));
        self.library = library;
        self.load = Load::Ready;
        // Left open without its game, a panel would keep the keys to itself and show nothing.
        self.panel.take_if(|p| p.game().is_some_and(|slug| self.library.get(slug).is_none()));
        self.menu.take_if(|(slug, _)| self.library.get(slug).is_none());
        self.refilter();
        let same = |&i: &usize| Some(&self.library.games[i].slug) == selected.as_ref();
        self.selected = self.visible.iter().position(same).unwrap_or(self.selected);
    }

    fn filter_changed(&mut self, tx: &mut Tx) {
        self.selected = 0;
        self.moved = self.now;
        self.refilter();
        tx.animated(); // Typing snaps otherwise.
        tx.scroll_to_instant(view::GRID, 0.0, 0.0);
    }

    fn clear_search(&mut self, tx: &mut Tx) {
        self.search.clear();
        self.filter_changed(tx);
    }

    fn set_category(&mut self, index: usize, tx: &mut Tx) {
        if let Some(category) = self.categories.get(index) {
            self.category = category.clone();
            self.filter_changed(tx);
        }
    }

    /// Moves `step` categories along, wrapping around.
    fn cycle_category(&mut self, step: isize, tx: &mut Tx) {
        let current = self.categories.iter().position(|c| *c == self.category).unwrap_or(0) as isize;
        self.set_category((current + step).rem_euclid(self.categories.len() as isize) as usize, tx);
    }

    /// Keeps the search and looks in every category.
    fn search_everywhere(&mut self, tx: &mut Tx) {
        self.category = Category::All;
        self.filter_changed(tx);
    }

    fn select(&mut self, index: usize, tx: &mut Tx) {
        if self.visible.is_empty() {
            return;
        }
        self.selected = index.min(self.visible.len() - 1);
        self.moved = self.now;
        tx.scroll_into_view_in(view::GRID, view::row_key(self.selected / self.columns.get()));
    }

    /// Selects a game without scrolling to it. Returns whether that changed anything.
    fn select_slug(&mut self, slug: &str) -> bool {
        let found = self.visible.iter().position(|&i| self.library.games[i].slug == slug);
        let Some(i) = found.filter(|&i| i != self.selected) else { return false };
        self.selected = i;
        self.moved = self.now;
        true
    }

    fn launch(&mut self, slug: &str) {
        let Some(name) = self.library.get(slug).map(|g| g.name.clone()) else { return };
        if self.popup.is_some() && self.activity.get(slug).is_some_and(|a| a.ready.is_none()) {
            return; // The second click of a double one.
        }
        self.notices.retain(|n| n.slug != slug);
        if self.is_running(slug) {
            self.tell(slug, format!("{name} is already running"));
            return;
        }
        if let Some(backend) = &self.backend {
            self.launched.insert(slug.to_owned());
            backend.launch(slug);
            if let Some(popup) = &mut self.popup {
                popup.waiting = Some(slug.to_owned());
            }
            self.track_activity(&BTreeSet::new());
        }
    }

    fn launch_selected(&mut self) {
        if let Some(slug) = self.selected_game().map(|g| g.slug.clone()) {
            self.launch(&slug);
        }
    }

    /// What to call a game in the name of a job, which has to differ from the same job for another.
    fn name(&self, slug: &str) -> String {
        self.library.get(slug).map_or(slug, |g| &g.name).to_owned()
    }

    fn stop(&mut self, slug: &str) {
        let (slug, job) = (slug.to_owned(), format!("Stopping {}", self.name(slug)));
        self.job(&job, move |launcher| launcher.stop(&slug).map(|()| String::new()));
    }

    fn show_folder(&mut self, slug: &str, tx: &mut Tx) {
        let Some(game) = self.library.get(slug) else { return };
        let folder = folders::home(game, &self.settings.game_folders);
        self.show(&folder, tx);
    }

    fn show_saves(&mut self, slug: &str, tx: &mut Tx) {
        let saves = self.library.get(slug).zip(self.backend.as_ref()).and_then(|(g, b)| b.launcher().saves(g));
        match saves {
            Some(folder) if folder.is_dir() => self.show(&folder, tx),
            Some(folder) => self.tell(slug, format!("No saves yet. They should appear in {}", folder.display())),
            None => {}
        }
    }

    fn show(&mut self, folder: &Path, tx: &mut Tx) {
        let shown = if folder.is_dir() {
            tx.open_path(folder).map_err(|e| e.to_string())
        } else {
            Err(format!("{} isn't there. Is its drive mounted?", folder.display()))
        };
        if shown.is_err() {
            self.done("Opening the folder".into(), shown.map(|()| String::new()));
        }
    }

    fn exited(&mut self, slug: String, exit: Exit) {
        self.launched.remove(&slug);
        // The Android window and the runner can close in either order.
        if !self.library.get(&slug).is_some_and(Game::is_android) {
            self.running.remove(&slug);
        }
        if !self.running.contains(&slug) {
            self.activity.remove(&slug);
        }
        if let Some(popup) = &mut self.popup {
            popup.waiting.take_if(|waiting| *waiting == slug);
        }
        self.notices.retain(|n| n.slug != slug);
        if let Exit::Failed { title, reason } = exit {
            let name = self.library.get(&slug).map_or(slug.as_str(), |g| &g.name);
            self.notices.push(Notice { title: format!("{name} {title}"), slug, detail: reason, failed: true, until: None });
        }
    }

    /// Shows good news about a game, or about a job, for a moment.
    fn tell(&mut self, about: &str, title: String) {
        self.dismiss(about);
        let until = Some(self.now + NEWS_LASTS);
        self.notices.push(Notice { slug: about.to_owned(), title, detail: String::new(), failed: false, until });
    }

    /// Starts a job unless the same one runs already.
    fn job(&mut self, job: &str, work: impl FnOnce(&Launcher) -> Result<String, String> + Send + 'static) {
        self.dismiss(job);
        if let Some(backend) = &self.backend && self.jobs.insert(job.to_owned()) {
            backend.job(job, work);
        }
    }

    fn change_game(&mut self, slug: String, change: Change) {
        self.changes.push_back((slug, change));
        if self.changes.len() == 1 {
            self.make_change();
        }
    }

    /// Starts on the first of the changes.
    fn make_change(&mut self) {
        let Some((slug, change)) = self.changes.front().cloned() else { return };
        let name = self.name(&slug);
        self.job(CHANGING, move |launcher| launcher.change(&slug, &change).map(|()| String::new()).map_err(|e| format!("{name}: {e}")));
    }

    fn done(&mut self, job: String, result: Result<String, String>) {
        self.jobs.remove(&job);
        if job == CHANGING {
            self.changes.pop_front();
            self.make_change(); // Before the news, which starting would take away.
        }
        match result {
            Ok(news) if news.is_empty() => {}
            Ok(news) => self.tell(&job, news),
            Err(detail) => {
                self.dismiss(&job);
                self.notices.push(Notice { title: format!("{job} failed"), slug: job, detail, failed: true, until: None });
            }
        }
        self.reload();
    }

    fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) {
        change(&mut self.settings);
        let saved = self.backend.as_mut().map(|b| b.change_settings(&self.settings));
        if let Some(Err(e)) = saved {
            self.done("Saving the settings".into(), Err(e.to_string()));
        }
    }

    fn sort_by(&mut self, sort: Sort, tx: &mut Tx) {
        self.change_settings(|s| s.sort = sort);
        self.filter_changed(tx);
    }

    fn dismiss(&mut self, slug: &str) {
        self.notices.retain(|n| n.slug != slug);
    }

    fn open_log(&mut self, slug: &str) {
        let Some(wingame) = self.backend.as_ref().map(Backend::runner) else { return };
        let name = self.library.get(slug).map_or(slug, |g| &g.name);
        let text = wingame.log(slug);
        let text = if text.trim().is_empty() { "Nothing logged yet." } else { &text };
        let path = Some(wingame.log_path(slug)).filter(|p| p.is_file());
        self.log = Some(LogWindow { title: format!("{name} log"), slug: Some(slug.to_owned()), path, live: self.is_running(slug) });
        self.log_due = self.now + 1.0;
        self.log_text = AnsiLog::parse(text);
    }

    /// The log people want most: the latest failure's, else the selected game's.
    fn open_relevant_log(&mut self) {
        let failed = self.notices.iter().rev().find(|n| n.failed).map(|n| n.slug.clone());
        if let Some(slug) = failed.or_else(|| self.selected_game().map(|g| g.slug.clone())) {
            self.open_log(&slug);
        }
    }

    fn open_broken_configs(&mut self) {
        let mut text = String::from("These configs can't be loaded:\n");
        for broken in &self.library.broken {
            text.push_str(&format!("\n{}.conf\n{}\n", broken.slug, broken.error));
        }
        self.log = Some(LogWindow { title: "Unreadable configs".into(), slug: None, path: None, live: false });
        self.log_text = AnsiLog::parse(&text);
    }

    fn reload(&mut self) {
        if let Some(backend) = &self.backend {
            backend.reload();
        }
    }

    fn handle(&mut self, event: Event) -> bool {
        match event {
            Event::Loaded(Ok(library)) if self.load == Load::Ready && library == self.library => return false,
            Event::Loaded(Ok(library)) => self.set_library(library),
            // A failed reload keeps the games already shown.
            Event::Loaded(Err(_)) if self.load == Load::Ready => return false,
            Event::Loaded(Err(e)) => self.load = Load::Failed(e),
            Event::Running { running, ready } => {
                // ALAS may keep the runner alive after the game window closes.
                self.launched.retain(|slug| !ready.contains(slug) || !self.library.get(slug).is_some_and(Game::is_android));
                self.running = running;
                self.track_activity(&ready);
                let waiting = self.popup.as_ref().and_then(|p| p.waiting.as_ref());
                if waiting.is_some_and(|slug| ready.contains(slug)) {
                    self.close_popup();
                }
            }
            Event::Android { waydroid, alas } => {
                // Its numbers hardly ever stand still, but mostly nobody sees them.
                let news = alas != self.alas || self.shows_android();
                (self.waydroid, self.alas) = (waydroid, alas);
                return news;
            }
            Event::Exited { slug, exit } => self.exited(slug, exit),
            Event::Played(played) if played == self.played => return false,
            Event::Played(played) => {
                self.played = played;
                self.resort();
            }
            Event::Starts(starts) if starts == self.starts => return false,
            Event::Starts(starts) => self.starts = starts,
            Event::Sized(sizes) if sizes == self.sizes => return false,
            Event::Sized(sizes) => {
                // The first time ever the games are there already; they just take their places.
                self.snap = self.sizes.is_empty();
                self.sizes = sizes;
                self.resort();
            }
            Event::Found { games, without, trouble } => self.found(games, &without, trouble),
            Event::Proton { name, step } => self.proton = ProtonUpdate::Installing(name, step),
            Event::ProtonDone(result) => self.proton_done(result),
            Event::Models { agent, models } => {
                let known = self.models.entry(agent).or_default();
                known.asking = false;
                // What was listed before is better than nothing.
                match models {
                    Ok(list) => *known = Models { list, ..Models::default() },
                    Err(problem) => known.trouble = Some(problem),
                }
            }
            Event::Plan { slug, plan } => return self.planned(&slug, plan),
            Event::Done { job, result } => self.done(job, result),
        }
        true
    }
}

impl State {
    fn clear_old_news(&mut self, tx: &mut Tx) -> bool {
        let (before, now) = (self.notices.len(), self.now);
        self.notices.retain(|n| n.until.is_none_or(|until| until > now));
        if let Some(next) = self.notices.iter().filter_map(|n| n.until).reduce(f64::min) {
            tx.wake_after(Duration::from_secs_f64(next - now + 0.01));
        }
        self.notices.len() != before
    }

    /// Moves the bars and stopwatches of starting games on, while anyone can see them.
    fn follow_starts(&mut self, tx: &mut Tx) -> bool {
        let hidden = self.popup.as_ref().is_some_and(|p| !p.open);
        if hidden || !self.activity.values().any(|a| a.ready.is_none()) {
            return false;
        }
        let wait = self.progress_due - self.now;
        if wait <= 0.0 {
            // Counted from when it was due, so a late frame doesn't make the next one late.
            self.progress_due = (self.progress_due + PROGRESS_EVERY).max(self.now);
        }
        tx.wake_after(Duration::from_secs_f64((self.progress_due - self.now).max(0.01)));
        wait <= 0.0
    }

    /// Reads an open log again every second while its game runs, and once more when that ends: the
    /// last lines tell why.
    fn follow_log(&mut self, tx: &mut Tx) -> bool {
        let Some(slug) = self.log.as_ref().and_then(|l| l.slug.clone()) else { return false };
        let running = self.is_running(&slug);
        let was_live = self.log.as_mut().is_some_and(|l| std::mem::replace(&mut l.live, running));
        if running {
            let wait = self.log_due - self.now;
            tx.wake_after(Duration::from_secs_f64(wait.max(0.0) + 0.01));
            if wait > 0.0 {
                return false;
            }
        } else if !was_live {
            return false;
        }
        self.log_due = self.now + 1.0;
        let Some(text) = self.backend.as_ref().map(|b| b.runner().log(&slug)) else { return false };
        let log = AnsiLog::parse(&text);
        if text.is_empty() || log.plain_text() == self.log_text.plain_text() {
            return false;
        }
        self.log_text = log;
        true
    }
}

fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    s.now = now;
    let mut changed = s.covers_arrived();
    while let Some(event) = s.backend.as_ref().and_then(Backend::next_event) {
        changed |= s.handle(event);
    }
    changed |= s.offer_found();
    let snap = std::mem::take(&mut s.snap);
    changed |= s.update_backdrop(tx);
    changed |= s.clear_old_news(tx);
    changed |= s.follow_log(tx);
    changed |= s.follow_starts(tx);
    if changed && !snap {
        tx.animated(); // What no input caused snaps otherwise.
    }
    changed
}

/// The grid's keys, heard before the search field sees them. Anything else types into the search.
fn on_key_capture(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.log.is_some() || s.panel.is_some() || s.menu.is_some() {
        return false; // Dialogs and menus handle their own keys.
    }
    if s.popup.is_some() {
        if ev.key == Key::Escape {
            s.close_popup();
            return true;
        }
        if ev.is_command('e') {
            return true; // Settings are for the library's window.
        }
    }
    if ev.is_command('e') {
        if let Some(slug) = s.selected_game().map(|g| g.slug.clone()) {
            s.open_game(&slug);
        }
        return true;
    }
    if ev.is_command('l') {
        s.open_relevant_log();
        return true;
    }
    if ev.key == Key::Tab && ev.mods.ctrl {
        s.cycle_category(if ev.mods.shift { -1 } else { 1 }, tx);
        return true;
    }
    if ev.is_command('r') {
        s.reload();
        return true;
    }
    // Tab can move focus to the categories or a notice, which use these keys too.
    let on_control = tx.focused().is_some() && !tx.text_focused();
    if ev.mods != Default::default() || on_control {
        return false;
    }
    let columns = s.columns.get();
    let page = columns * 3;
    let last = s.visible.len().saturating_sub(1);
    match ev.key {
        Key::Left => s.select(s.selected.saturating_sub(1), tx),
        Key::Right => s.select(s.selected + 1, tx),
        Key::Up if s.selected >= columns => s.select(s.selected - columns, tx),
        // From the last full row, Down reaches the row below even when it's shorter.
        Key::Down if s.selected / columns < last / columns => s.select(s.selected + columns, tx),
        Key::Up | Key::Down => {}
        Key::PageUp => s.select(s.selected.saturating_sub(page), tx),
        Key::PageDown => s.select(s.selected + page, tx),
        Key::Home => s.select(0, tx),
        Key::End => s.select(last, tx),
        Key::Enter => s.launch_selected(),
        Key::Escape => s.clear_search(tx),
        _ => return false,
    }
    true
}

/// Typing with the focus elsewhere goes to the search.
fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Key::Text(text) = &ev.key else { return false };
    if s.log.is_some() || s.panel.is_some() || s.menu.is_some() || tx.text_focused() || ev.mods.cmd || ev.mods.alt || ev.mods.logo || text.trim().is_empty() {
        return false;
    }
    s.search.insert(text);
    tx.focus(view::SEARCH, false);
    s.filter_changed(tx);
    true
}

// `AppSpec::setup` can't capture, so what it needs waits here.
thread_local!(static START: Cell<Option<(Launcher, Runner)>> = const { Cell::new(None) });

fn begin(s: &mut State, waker: Waker) {
    if let Some((launcher, runner)) = START.take() {
        s.start(launcher, runner, waker);
    }
}

fn app(launcher: Launcher, runner: Runner) -> App<State> {
    START.set(Some((launcher, runner)));
    let spec = AppSpec {
        min_size: Some((360.0, 320.0)),
        setup: Some(begin),
        poll: Some(poll),
        on_key: Some(on_key),
        scenes: scenes::SCENES,
        ..AppSpec::new("Games", (1180.0, 800.0), State::new, view::view)
    };
    App::new(spec)
        .app_id(APP_ID)
        .on_key_capture(on_key_capture)
        // Configs change in the terminal, so coming back is when to look.
        .on_focus(|s, focused, _| if focused { s.reload() })
        .compositor(effects::Effects::default())
        // Enough for arcs and breathing; whatever follows a key or the pointer runs at full rate.
        .ambient_fps(60.0)
}

pub fn run() {
    let launcher = Launcher::from_env();
    let runner = Runner::from_env(launcher.dirs.paths.clone());
    limit_gpu_cache();
    app(launcher, runner).run();
}

fn limit_gpu_cache() {
    // Covers that scroll out stay on the GPU, so scrolling back uploads nothing.
    ImageCache::set_gpu_budget(Some(rune::GpuBudget { resident: 256 << 20, volatile: 0 }));
}

#[cfg(test)]
mod tests;
