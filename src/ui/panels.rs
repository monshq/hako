//! The settings, and the page of a single game.

use std::path::PathBuf;

use rune::{El, FileDialogOptions, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Callout, Checkbox, Combobox, ComboboxOption, ComboboxState, Dialog, Field, Kit, Progress, RadioGroup, RadioItem, SegmentedControl, Select, Switch, TextInput,
};

use super::{Notice, ProtonUpdate, State};
use super::spinner::spinner;
use super::view::{COVER_RATIO, STAGE};
use super::backend::Place;
use crate::add::Proposal;
use crate::cards;
use crate::curate::Change;
use crate::desktop;
use crate::discover::Model;
use crate::filter::Category;
use crate::folders;
use crate::launch::{uses_wine, window_id};
use crate::library::Game;
use crate::proton::Step;
use crate::playtime::{self, Records};
use crate::settings::{Agent, GameFolder, Llm, TrayClick};
use crate::startup;
use crate::uninstall::{self, Choice, Plan};

pub(super) enum Panel {
    Settings(Desk),
    Game(Box<GamePage>),
    Uninstall(Uninstall),
    Adding(Adding),
    Review(Review),
}

impl Panel {
    /// The game it's about, without which there's nothing to show.
    pub(super) fn game(&self) -> Option<&str> {
        match self {
            Panel::Game(page) => Some(&page.slug),
            Panel::Uninstall(u) => Some(&u.slug),
            Panel::Settings(_) | Panel::Adding(_) | Panel::Review(_) => None,
        }
    }
}

/// What the settings need to know about the desktop, asked once when they open.
#[derive(Default)]
pub(super) struct Desk {
    /// Its name, if it's one that can move windows for us.
    name: Option<&'static str>,
    workspaces: Vec<String>,
    /// The category of each folder in the settings while it's edited.
    categories: Vec<TextEdit>,
    /// The list of models to choose from.
    models: ComboboxState,
}

/// A folder someone picked, before anything is done with it.
pub(super) struct Adding {
    path: PathBuf,
    /// It's full of games, rather than being one.
    many: bool,
    category: TextEdit,
    ask: bool,
}

/// New games, to look over before they're added.
pub(super) struct Review {
    games: Vec<Row>,
    trouble: Option<String>,
}

struct Row {
    game: Proposal,
    take: bool,
    name: TextEdit,
    category: TextEdit,
}

pub(super) struct GamePage {
    slug: String,
    name: TextEdit,
    categories: TextEdit,
    appid: TextEdit,
    saves: TextEdit,
    gpu: String,
    cards: Vec<&'static str>,
    /// Empty for the newest.
    proton: String,
    protons: Vec<String>,
    choosing_proton: bool,
    /// How many seconds it takes to start, if that's known.
    start: Option<f64>,
}

pub(super) struct Uninstall {
    slug: String,
    /// `None` while it's being worked out.
    plan: Option<Result<Plan, String>>,
    choice: Choice,
}

#[cfg(test)]
impl Uninstall {
    pub(super) fn is_planned(&self) -> bool {
        self.plan.is_some()
    }
}

#[cfg(test)]
impl Review {
    pub(super) fn summary(&self) -> Vec<(&str, &str, bool)> {
        self.games.iter().map(|r| (r.name.text.as_str(), r.category.text.as_str(), r.take)).collect()
    }
}

#[cfg(test)]
impl State {
    pub(super) fn set_new_category(&mut self, category: &str) {
        self.adding().category = TextEdit::new(category);
    }
}

const NEWEST: &str = "Newest installed";

impl State {
    pub(super) fn open_settings(&mut self) {
        let desktop = if self.frozen { None } else { desktop::current() };
        let (name, workspaces) = match desktop {
            Some(d) => (Some(d.name()), d.workspaces().unwrap_or_default()),
            None if self.frozen => (Some("niri"), ["main", "web", "game"].map(String::from).into()),
            None => (None, Vec::new()),
        };
        let category = |f: &GameFolder| TextEdit::new(f.category.as_deref().unwrap_or_default());
        let categories = self.settings.game_folders.iter().map(category).collect();
        let desk = Desk { name, workspaces, categories, models: ComboboxState::default() };
        self.panel = Some(Panel::Settings(desk));
        if !self.proton.runs() {
            self.proton = ProtonUpdate::Idle; // How the last one went is old news by now.
        }
        if self.settings.llm.as_ref().is_some_and(|llm| self.models.get(&llm.program).is_none_or(|m| m.list.is_empty())) {
            self.list_models(false);
        }
    }

    pub(super) fn open_game(&mut self, slug: &str) {
        let Some(game) = self.library.get(slug) else { return };
        let mut protons = self.backend.as_ref().map(|b| b.launcher().installed_protons()).unwrap_or_default();
        protons.reverse();
        self.panel = Some(Panel::Game(Box::new(GamePage {
            slug: slug.to_owned(),
            name: TextEdit::new(game.name.as_str()),
            categories: TextEdit::new(game.categories.join(", ")),
            appid: TextEdit::new(game.appid.as_str()),
            saves: TextEdit::new(game.saves.as_str()),
            gpu: game.gpu.clone(),
            cards: self.backend.as_ref().map_or(vec!["nvidia", "amd"], |b| b.launcher().cards.clone()),
            proton: game.proton.clone(),
            protons,
            choosing_proton: false,
            start: self.backend.as_ref().map_or(Some(24.0), |b| b.expected_start(&startup::key(game, self.waydroid.as_ref()))),
        })));
    }

    /// The open game page. Only its own controls call this, so it's there.
    fn page(&mut self) -> &mut GamePage {
        match &mut self.panel {
            Some(Panel::Game(page)) => page,
            _ => unreachable!("a control of the game page without the page"),
        }
    }

    fn save_game(&mut self) {
        let Some(Panel::Game(page)) = &self.panel else { return };
        let Some(game) = self.library.get(&page.slug) else { return };
        let categories = page.categories.text.split(',').map(|c| c.trim().to_owned()).filter(|c| !c.is_empty());
        let categories: Vec<String> = categories.collect();
        // Only what's different, so a config isn't touched for nothing.
        let change = Change {
            name: Some(page.name.text.trim().to_owned()).filter(|n| *n != game.name),
            categories: Some(categories).filter(|c| *c != game.categories),
            appid: Some(page.appid.text.trim().to_owned()).filter(|a| *a != game.appid),
            saves: Some(page.saves.text.trim().to_owned()).filter(|s| *s != game.saves),
            gpu: Some(page.gpu.clone()).filter(|g| *g != game.gpu),
            proton: Some(page.proton.clone()).filter(|p| *p != game.proton),
            ..Change::default()
        };
        let slug = page.slug.clone();
        self.panel = None;
        if change != Change::default() {
            self.change_game(slug, change);
        }
    }

    pub(super) fn open_uninstall(&mut self, slug: &str) {
        if let Some(backend) = &self.backend {
            backend.plan_uninstall(slug);
        }
        self.panel = Some(Panel::Uninstall(Uninstall { slug: slug.to_owned(), plan: None, choice: Choice::default() }));
    }

    /// Returns whether anyone still waits for this.
    pub(super) fn planned(&mut self, slug: &str, plan: Result<Plan, String>) -> bool {
        match &mut self.panel {
            Some(Panel::Uninstall(u)) if u.slug == slug => u.plan = Some(plan),
            _ => return false,
        }
        true
    }

    fn choose(&mut self, change: impl FnOnce(&mut Choice)) {
        if let Some(Panel::Uninstall(u)) = &mut self.panel {
            change(&mut u.choice);
        }
    }

    fn uninstall(&mut self, permanently: bool) {
        let Some(Panel::Uninstall(u)) = self.panel.take() else { return };
        let name = self.library.get(&u.slug).map_or(u.slug.clone(), |g| g.name.clone());
        self.job(&format!("Uninstalling {name}"), move |launcher| {
            launcher.uninstall(&u.slug, Choice { permanently, ..u.choice })
        });
    }

    fn in_prefix(&mut self, tool: &str, program: &'static str, slug: &str) {
        let (slug, job) = (slug.to_owned(), format!("{tool} for {}", self.name(slug)));
        self.job(&job, move |launcher| launcher.run_in_prefix(&slug, &[program.into()]).map(|_| String::new()));
    }
}

/// Asks for a game's folder, or for one full of games.
fn pick_folder(many: bool, tx: &mut Tx) {
    let title = if many { "A folder full of games" } else { "The game's folder" };
    let options = FileDialogOptions { title: title.into(), ..FileDialogOptions::new() };
    tx.open_folder(options, move |s: &mut State, answer, _| {
        if let Some(path) = chosen(s, answer) {
            s.ask_about(path, many);
        }
    });
}

pub(super) fn add_game(_: &mut State, tx: &mut Tx) {
    pick_folder(false, tx);
}

pub(super) const LOOKING: &str = "Looking for new games";

impl State {
    /// The open settings, for their own controls.
    fn desk(&mut self) -> &mut Desk {
        match &mut self.panel {
            Some(Panel::Settings(desk)) => desk,
            _ => unreachable!("a control of the settings without the settings"),
        }
    }

    /// Asks the chosen LLM program for its models, unless it's being asked already.
    fn list_models(&mut self, refresh: bool) {
        let Some((agent, backend)) = self.settings.llm.as_ref().map(|llm| llm.program).zip(self.backend.as_ref()) else { return };
        let models = self.models.entry(agent).or_default();
        if !models.asking {
            (models.asking, models.trouble) = (true, None);
            backend.list_models(agent, refresh);
        }
    }

    fn adding(&mut self) -> &mut Adding {
        match &mut self.panel {
            Some(Panel::Adding(adding)) => adding,
            _ => unreachable!("a control of the panel for adding without the panel"),
        }
    }

    fn row(&mut self, i: usize) -> &mut Row {
        match &mut self.panel {
            Some(Panel::Review(review)) => &mut review.games[i],
            _ => unreachable!("a control of the review without the review"),
        }
    }

    /// Looks for new games, after the searches that were asked for before. The same one again
    /// wouldn't find anything else.
    pub(super) fn look(&mut self, places: Vec<Place>, ask: bool) {
        let search = (places, ask);
        if self.searches.contains(&search) {
            return;
        }
        self.searches.push_back(search);
        if self.searches.len() == 1 {
            self.search_next();
        }
    }

    /// Starts on the first of the searches.
    fn search_next(&mut self) {
        let Some((places, ask)) = self.searches.front().cloned() else { return };
        self.dismiss(LOOKING);
        if let Some(backend) = &self.backend {
            self.jobs.insert(LOOKING.to_owned());
            backend.find(places, ask);
        }
    }

    /// Asks what to do with a folder someone picked. Other dialogs may have come up since they
    /// began to look for it.
    pub(super) fn ask_about(&mut self, path: PathBuf, many: bool) {
        let ask = self.settings.llm.is_some();
        self.waiting.push_back(Panel::Adding(Adding { path, many, category: TextEdit::new(""), ask }));
        self.offer_waiting();
    }

    fn look_everywhere(&mut self) {
        let places = self.settings.game_folders.iter().cloned().map(Place::Games).collect();
        self.look(places, true);
    }

    pub(super) fn look_in_added(&mut self) {
        let Some(Panel::Adding(Adding { path, many, category, ask })) = self.panel.take() else { return };
        let category = category.text.trim().to_owned();
        if !many {
            return self.look(vec![Place::Game(path, category)], ask);
        }
        let folder = GameFolder { path, category: Some(category).filter(|c| !c.is_empty()) };
        self.change_settings(|s| {
            s.game_folders.retain(|f| f.path != folder.path);
            s.game_folders.push(folder.clone());
        });
        self.look(vec![Place::Games(folder)], ask);
    }

    /// What the search for new games brought.
    pub(super) fn found(&mut self, games: Vec<Proposal>, without: &[String], trouble: Option<String>) {
        self.jobs.remove(LOOKING);
        self.searches.pop_front();
        self.search_next(); // Before the news, which starting would take away.
        if games.is_empty() {
            return match without {
                [] => self.tell(LOOKING, "No new games".into()),
                [one] => self.tell(LOOKING, format!("No new games: {one}")),
                several => self.tell(LOOKING, format!("No new games. {} folders have none in them", several.len())),
            };
        }
        let row = |game: Proposal| Row {
            take: game.doubt.is_empty(),
            name: TextEdit::new(game.name.as_str()),
            category: TextEdit::new(game.category.as_str()),
            game,
        };
        self.waiting.push_back(Panel::Review(Review { games: games.into_iter().map(row).collect(), trouble }));
    }

    fn update_proton(&mut self) {
        if let Some(backend) = &self.backend && !self.proton.runs() {
            self.proton = ProtonUpdate::Asking;
            backend.update_proton();
        }
    }

    /// The settings show how it went. With them closed, a notice does.
    pub(super) fn proton_done(&mut self, result: Result<String, String>) {
        const JOB: &str = "Updating GE-Proton";
        if !matches!(self.panel, Some(Panel::Settings(_))) {
            match &result {
                Ok(news) => self.tell(JOB, news.clone()),
                Err(e) => self.notices.push(Notice { slug: JOB.into(), title: format!("{JOB} failed"), detail: e.clone(), failed: true, until: None }),
            }
        }
        self.proton = ProtonUpdate::Done(result);
    }

    /// Shows the next dialog that waits, in place of the settings if those are open. Anything else
    /// is finished first. Returns whether it did.
    pub(super) fn offer_waiting(&mut self) -> bool {
        let busy = !matches!(self.panel, None | Some(Panel::Settings(_)));
        if self.waiting.is_empty() || busy || self.log.is_some() || self.menu.is_some() {
            return false;
        }
        self.panel = self.waiting.pop_front();
        true
    }

    fn add_reviewed(&mut self) {
        let Some(Panel::Review(review)) = self.panel.take() else { return };
        let chosen = review.games.into_iter().filter(|r| r.take).map(|r| {
            let (name, category) = (r.name.text.trim().to_owned(), r.category.text.trim().to_owned());
            Proposal { name: if name.is_empty() { r.game.name } else { name }, category, ..r.game }
        });
        let games: Vec<Proposal> = chosen.collect();
        self.job("Adding games", move |launcher| {
            let (mut added, mut problems) = (Vec::new(), Vec::new());
            for game in &games {
                match launcher.take_in(game) {
                    Ok(Some(_)) => added.push(game.name.as_str()),
                    Ok(None) => {}
                    Err(e) => problems.push(format!("{}: {e}", game.name)),
                }
            }
            let news = match added[..] {
                [] => "No games added".to_owned(),
                [one] => format!("Added {one}"),
                _ => format!("Added {} games", added.len()),
            };
            if problems.is_empty() { Ok(news) } else { Err(format!("{news}. {}", problems.join("\n"))) }
        });
    }
}

fn adding(s: &State, adding: &Adding, size: (f32, f32), k: &Kit, layer: &mut Vec<El>) {
    let category = TextInput::new(&adding.category).label("Category").placeholder("General").width(None);
    let category = category.on_edit(|s: &mut State| &mut s.adding().category).build(k);
    let known = s.categories.iter().filter_map(|c| if let Category::Named(name) = c { Some(name.clone()) } else { None });
    let mut names = row().w_full().flex_wrap().gap(8.0);
    for name in known {
        let label = name.clone();
        let pick = move |s: &mut State| s.adding().category = TextEdit::new(name.as_str());
        names = names.child(Button::new(&label).variant(ButtonVariant::Neutral).on_press(pick).build(k).key(format!("category-{label}")));
    }
    let what = if adding.many {
        "Every folder in it is taken for a game, or for a series if it has several. It's kept in the settings, so new games in it can be found later."
    } else {
        "If it has several games in folders of their own, each is added."
    };
    let mut body = col().w_full().gap(16.0);
    body = body.child(text(adding.path.display().to_string()).w_full().wrap().font(k.ty.ui).color(k.c.text_base));
    body = body.child(note(k, what)).child(Field::new().label("Category").suffix("For the games found there").control(category).build(k)).child(names);
    body = body.child(match &s.settings.llm {
        Some(llm) => Switch::new(adding.ask)
            .label(format!("Have {} check titles and find covers and save folders", llm.label()))
            .on_toggle(|s: &mut State| s.adding().ask ^= true)
            .build(k),
        None => note(k, "Titles are guessed from folder names. An LLM can do better, and find save folders: choose one in the settings."),
    });
    body = body.child(note(k, "Nothing is added before you've seen the list."));
    let cancel = Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(|s: &mut State| s.panel = None);
    let look = Button::new("Look for games").variant(ButtonVariant::Contrast).on_press(|s: &mut State| s.look_in_added());
    let footer = row().w_full().gap(8.0).justify_end().child(cancel.build(k)).child(look.build(k));
    let title = if adding.many { "Add a folder full of games" } else { "Add a game" };
    dialog("adding-panel", title, size, (620.0, 480.0), body).footer(footer).build(k, layer);
}

fn review(review: &Review, size: (f32, f32), k: &Kit, layer: &mut Vec<El>) {
    let mut body = col().w_full().gap(18.0);
    if let Some(trouble) = &review.trouble {
        let words = format!("{trouble}. Some of these are only guesses from folder names.");
        body = body.child(Callout::warning().title("The LLM couldn't check them all").description(words).build(k));
    }
    for (i, r) in review.games.iter().enumerate() {
        let take = Checkbox::new(r.take).label(format!("Add {}", r.game.name)).hide_label().on_toggle(move |s: &mut State| s.row(i).take ^= true);
        let name = TextInput::new(&r.name).label("Title").width(None).on_edit(move |s: &mut State| &mut s.row(i).name).build(k);
        let category = TextInput::new(&r.category).label("Category").placeholder("General").width(None);
        let category = category.on_edit(move |s: &mut State| &mut s.row(i).category).build(k);
        let inputs = row().w_full().gap(8.0).child(el().grow(1.0).min_w(0.0).child(name)).child(el().w(170.0).child(category));
        let saves = if r.game.saves.is_empty() { "unknown" } else { &r.game.saves };
        let fact = |words: String| text(words).w_full().truncate_middle().font(k.ty.small).color(k.c.text_faint);
        let mut facts = col().grow(1.0).min_w(0.0).gap(4.0).child(inputs).child(fact(format!("Starts {}", r.game.exe.display()))).child(fact(format!("Saves: {saves}")));
        if !r.game.doubt.is_empty() {
            facts = facts.child(text(format!("Left out: {}", r.game.doubt)).w_full().wrap().font(k.ty.small).color(k.c.text_muted));
        }
        body = body.child(row().key(format!("new-{i}")).w_full().gap(12.0).items_start().child(el().pt(8.0).child(take.build(k))).child(facts));
    }
    let label = match review.games.iter().filter(|r| r.take).count() {
        1 => "Add 1 game".to_owned(),
        n => format!("Add {n} games"),
    };
    let none = review.games.iter().all(|r| !r.take);
    let cancel = Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(|s: &mut State| s.panel = None);
    let add = Button::new(label).variant(ButtonVariant::Contrast).disabled(none).on_press(|s: &mut State| s.add_reviewed());
    let footer = row().w_full().gap(8.0).justify_end().child(cancel.build(k)).child(add.build(k));
    // Finding them can have taken minutes, so a stray click doesn't throw them away.
    dialog("review-panel", "New games", size, (780.0, 680.0), body).click_outside(false).footer(footer).build(k, layer);
}

/// The path from a file dialog. Cancelling it gives none, and neither does a desktop without one,
/// which is told about.
fn chosen(s: &mut State, answer: rune::FileDialogResult) -> Option<PathBuf> {
    match answer {
        Ok(path) => path,
        Err(e) => {
            s.done("Opening a file dialog".into(), Err(e.to_string()));
            None
        }
    }
}

pub(super) fn build(s: &State, size: (f32, f32), k: &Kit, layer: &mut Vec<El>) {
    match &s.panel {
        None => {}
        Some(Panel::Settings(desk)) => settings(s, desk, size, k, layer),
        Some(Panel::Game(page)) => {
            if let Some(game) = s.library.get(&page.slug) {
                game_page(s, page, game, size, k, layer);
            }
        }
        Some(Panel::Adding(a)) => adding(s, a, size, k, layer),
        Some(Panel::Review(r)) => review(r, size, k, layer),
        Some(Panel::Uninstall(u)) => {
            if let Some(game) = s.library.get(&u.slug) {
                uninstall(u, game, size, k, layer);
            }
        }
    }
}

fn dialog(key: &str, title: &str, (width, height): (f32, f32), (wide, high): (f32, f32), body: El) -> Dialog {
    Dialog::new(key, title)
        .open(true)
        .modal_scope(STAGE)
        .width((width - 48.0).min(wide))
        .height((height - 48.0).min(high))
        .body_scrollable(true)
        .body_padded(true)
        .child(body)
        .on_close(|s: &mut State| s.panel = None)
}

fn section(k: &Kit, title: &str) -> El {
    col().w_full().gap(12.0).child(text(title).font(k.ty.body_medium).color(k.c.text_base))
}

fn note(k: &Kit, words: &str) -> El {
    text(words).w_full().wrap().font(k.ty.ui).color(k.c.text_muted)
}

fn settings(s: &State, desk: &Desk, size: (f32, f32), k: &Kit, layer: &mut Vec<El>) {
    let mut menus = Vec::new();
    let body = col().w_full().gap(28.0).child(workspaces(s, desk, k)).child(library_section(s, desk, k)).child(launcher_section(s, k)).child(llm_section(s, desk, k, &mut menus)).child(proton_section(s, k));
    let close = Button::new("Close").variant(ButtonVariant::Contrast).on_press(|s: &mut State| s.panel = None).build(k);
    dialog("settings-panel", "Settings", size, (640.0, 760.0), body)
        .footer(row().w_full().justify_end().child(close))
        .build(k, layer);
    layer.extend(menus);
}

/// A rule for niri that does what the setting does, only better.
fn niri_rule(workspace: &str) -> String {
    format!(
        "window-rule {{\n    match app-id=\"^(steam_app|wingame)_\"\n    open-on-workspace \"{workspace}\"\n}}\n"
    )
}

fn workspaces(s: &State, desk: &Desk, k: &Kit) -> El {
    let chosen = s.settings.workspace.as_deref();
    let target = chosen.or(desk.workspaces.iter().map(String::as_str).find(|w| *w == "game")).unwrap_or("game");
    let advice = "A window rule puts games in their place before they appear. Moving them from here works too, but they \
                  can show up on the current workspace for a moment first.";
    let names = "Every game's window has an app id that starts with “steam_app_” or, for native Linux games, with “wingame_”.";
    let mut info = Callout::info().title("A rule in your desktop's own settings works better").description(format!("{advice} {names}"));
    if desk.name == Some("niri") {
        let rule = niri_rule(target);
        let copy = Button::new("Copy niri rule").on_press(move |s: &mut State, tx: &mut Tx| {
            tx.copy(rule.as_str());
            s.tell("rule", "Copied. Paste it into niri's config".into());
        });
        info = info.action(copy.build(k));
    }
    let section = section(k, "Where games open").child(info.build(k));
    let Some(desktop) = desk.name else {
        return section.child(note(k, "Moving windows from here isn't supported on this desktop yet, only on niri."));
    };
    // A workspace that's gone for now stays selectable, or it would be lost by looking.
    let mut workspaces = desk.workspaces.clone();
    workspaces.extend(chosen.filter(|c| !desk.workspaces.iter().any(|w| w == c)).map(str::to_owned));
    if workspaces.is_empty() {
        return section.child(note(k, &format!("To move games from here, name a workspace in {desktop}'s config first.")));
    }
    let leave = RadioItem::new(format!("Leave it to {desktop} and its rules"), chosen.is_none())
        .key("workspace-none")
        .on_select(|s: &mut State| s.change_settings(|s| s.workspace = None));
    let mut choices = RadioGroup::new().key("workspace").label("Where games open").hide_label().item(leave);
    for name in workspaces {
        let pick = name.clone();
        let item = RadioItem::new(format!("Move them to “{name}”"), chosen == Some(&name))
            .key(format!("workspace-{name}"))
            .on_select(move |s: &mut State| s.change_settings(|s| s.workspace = Some(pick.clone())));
        choices = choices.item(item);
    }
    let section = section.child(choices.build(k));
    if chosen.is_none() {
        return section;
    }
    section.child(
        Switch::new(s.settings.follow)
            .label("Switch to that workspace when a game opens")
            .on_toggle(|s: &mut State| s.change_settings(|s| s.follow = !s.follow))
            .build(k),
    )
}

fn library_section(s: &State, desk: &Desk, k: &Kit) -> El {
    let mut section = section(k, "Games").child(note(k, "Each folder inside these counts as a game, or as a series if it has several games in folders of their own. New ones get the category beside it."));
    for (i, folder) in s.settings.game_folders.iter().enumerate() {
        let path = folder.path.display().to_string();
        let remove = Button::new("Remove")
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut State| {
                s.desk().categories.remove(i);
                s.change_settings(|s| drop(s.game_folders.remove(i)));
            })
            .build(k);
        let name = text(&path).grow(1.0).min_w(0.0).truncate_middle().font(k.ty.ui).color(k.c.text_base);
        let mut line = row().key(format!("folder-{path}")).w_full().gap(12.0).center_y().child(name);
        if let Some(edit) = desk.categories.get(i) {
            let category = TextInput::new(edit)
                .label(format!("Category for new games in {path}"))
                .placeholder("General")
                .width(None)
                .on_edit(move |s: &mut State| &mut s.desk().categories[i])
                .on_change(move |s: &mut State, _: &mut Tx| {
                    let category = Some(s.desk().categories[i].text.trim().to_owned()).filter(|c| !c.is_empty());
                    s.change_settings(|s| s.game_folders[i].category = category);
                });
            line = line.child(el().w(150.0).child(category.build(k)));
        }
        section = section.child(line.child(remove));
    }
    let mut buttons = row().w_full().flex_wrap().gap(8.0).child(Button::new("Add folder…").on_press(|_: &mut State, tx: &mut Tx| pick_folder(true, tx)).build(k));
    if s.jobs.contains(LOOKING) {
        buttons = buttons.child(el().px(8.0).child(working(k, &format!("{LOOKING}…"))));
    } else if !s.settings.game_folders.is_empty() {
        buttons = buttons.child(Button::new("Look for new games").on_press(|s: &mut State| s.look_everywhere()).build(k));
    }
    let import = |s: &mut State| {
        let games = s.library.games.clone();
        s.job("Importing playtime from Lutris", move |launcher| {
            let db = launcher.dirs.data.parent().map(|d| d.join("lutris/pga.db")).unwrap_or_default();
            let import = Records::new(&launcher.dirs.data).import_lutris(&db, &games)?;
            let left = if import.unmatched.is_empty() { String::new() } else { format!(", {} had no match", import.unmatched.len()) };
            Ok(format!("Imported the playtime of {} games{left}", import.played.len()))
        });
    };
    section.child(buttons.child(Button::new("Import playtime from Lutris").on_press(import).build(k)))
}

fn launcher_section(s: &State, k: &Kit) -> El {
    const CLICKS: [(TrayClick, &str); 2] = [(TrayClick::Library, "The library"), (TrayClick::Launcher, "The launcher")];
    let current = CLICKS.iter().position(|(click, _)| *click == s.settings.tray_click);
    let control = SegmentedControl::new(&CLICKS.map(|(_, label)| label), current)
        .key("tray-click")
        .label("A click on the tray icon opens")
        .fit()
        .on_pick(|s: &mut State, i, _: &mut Tx| s.change_settings(|s| s.tray_click = CLICKS[i].0))
        .build(k);
    let words = "“hako launcher” shows the games above all windows and keeps a tray icon, whose menu opens either.";
    let field = Field::new().label("A click on the tray icon opens").control(row().child(control));
    section(k, "Launcher").child(note(k, words)).child(field.build(k))
}

fn llm_section(s: &State, desk: &Desk, k: &Kit, menus: &mut Vec<El>) -> El {
    let current = s.settings.llm.as_ref();
    let labels: Vec<&str> = std::iter::once("None").chain(Agent::ALL.map(Agent::label)).collect();
    let picked = current.and_then(|llm| Agent::ALL.iter().position(|a| *a == llm.program)).map_or(0, |i| i + 1);
    let pick = |s: &mut State, i: usize, _: &mut Tx| {
        let program = i.checked_sub(1).map(|i| Agent::ALL[i]);
        if program != s.settings.llm.as_ref().map(|llm| llm.program) {
            // Each has models of its own.
            s.change_settings(|s| s.llm = program.map(|program| Llm { program, model: String::new() }));
            s.list_models(false);
        }
    };
    let control = SegmentedControl::new(&labels, Some(picked)).key("llm").label("LLM").fit().on_pick(pick);
    let words = "Checks new games before they're added: their titles, what starts them, covers, and where their saves are. \
                 It can only read in the folders searched, and search the web. What it reads goes to whoever runs the model.";
    let section = section(k, "LLM for new games").child(note(k, words)).child(row().child(control.build(k)));
    let Some(llm) = current else { return section };
    let listed = s.models.get(&llm.program);
    let mut options = vec![ComboboxOption::new("", "Its default")];
    if let Some(models) = listed {
        let option = |m: &Model| ComboboxOption::new(&m.id, &m.name).detail(if m.id == m.name { "" } else { &m.id });
        options.extend(models.list.iter().map(option));
    }
    // One that isn't offered, or not yet, is still shown as what it is.
    if !options.iter().any(|o| o.id == llm.model) {
        options.push(ComboboxOption::new(&llm.model, &llm.model));
    }
    let models = Combobox::new("models", &desk.models, &options, |s: &mut State| &mut s.desk().models)
        .label("Model")
        .current(Some(&llm.model))
        .search_placeholder("Search models")
        .empty_message("No such model")
        .width(340.0)
        .on_choose(|s: &mut State, model: &str, _: &mut Tx| {
            let model = model.to_owned();
            s.change_settings(|s| s.llm = s.llm.take().map(|llm| Llm { model, ..llm }));
        })
        .build(k, menus);
    let asking = listed.is_some_and(|m| m.asking);
    let refresh = Button::new("Refresh").variant(ButtonVariant::Neutral).disabled(asking).on_press(|s: &mut State| s.list_models(true));
    let mut line = row().w_full().gap(8.0).center_y().child(models).child(refresh.build(k).key("refresh-models"));
    if asking {
        line = line.child(spinner(k));
    }
    let section = section.child(Field::new().label("Model").control(line).build(k));
    match listed.and_then(|m| m.trouble.as_ref()) {
        Some(problem) => section.child(Callout::warning().title("Couldn't list the models").description(problem).build(k)),
        None => section,
    }
}

/// What's going on, where a button was.
fn working(k: &Kit, words: &str) -> El {
    row().gap(12.0).center_y().child(spinner(k)).child(text(words).font(k.ty.ui).color(k.c.text_base))
}

fn proton_section(s: &State, k: &Kit) -> El {
    let newest = s.backend.as_ref().and_then(|b| b.launcher().installed_protons().pop());
    let newest = newest.map_or("None is installed.".to_owned(), |n| format!("The newest installed is {n}."));
    let words = format!("{newest} Games use the newest one unless their page says otherwise, so an update changes it for them all.");
    let section = section(k, "GE-Proton").child(note(k, &words));
    let button = |label: &str| row().child(Button::new(label).on_press(|s: &mut State| s.update_proton()).build(k).key("update-proton"));
    match &s.proton {
        ProtonUpdate::Idle => section.child(button("Install the newest")),
        ProtonUpdate::Asking => section.child(working(k, "Looking for the newest build…")),
        ProtonUpdate::Installing(name, Step::Downloading { done, size }) => {
            let (words, part) = match size {
                0 => (folders::readable(*done), None),
                _ => (format!("{} of {}", folders::readable(*done), folders::readable(*size)), Some(*done as f32 / *size as f32)),
            };
            section.child(Progress::new(part).label(format!("Downloading {name}")).show_value().value_text(words).build(k))
        }
        ProtonUpdate::Installing(name, Step::Checking) => section.child(working(k, &format!("Checking {name}…"))),
        ProtonUpdate::Installing(name, Step::Unpacking) => section.child(working(k, &format!("Unpacking {name}…"))),
        ProtonUpdate::Done(Ok(news)) => section.child(text(news).w_full().wrap().font(k.ty.ui).color(k.c.text_base)),
        ProtonUpdate::Done(Err(problem)) => {
            section.child(Callout::danger().title("That didn't work").description(problem).build(k)).child(button("Try again"))
        }
    }
}

fn game_page(s: &State, page: &GamePage, game: &Game, size: (f32, f32), k: &Kit, layer: &mut Vec<El>) {
    let mut menus = Vec::new();
    let running = s.is_active(&game.slug);
    let input = |edit: &TextEdit, label: &str| TextInput::new(edit).label(label).width(None);
    let field = |label: &str, control: El| Field::new().label(label).control(control).build(k);
    let mut fields = col().w_full().gap(16.0);
    fields = fields.child(field("Title", input(&page.name, "Title").on_edit(|s: &mut State| &mut s.page().name).build(k)));
    let categories = input(&page.categories, "Categories").placeholder("General");
    let categories = categories.on_edit(|s: &mut State| &mut s.page().categories).build(k);
    fields = fields.child(Field::new().label("Categories").suffix("Separated by commas").control(categories).build(k));
    if page.cards.len() > 1 && !game.is_android() {
        let labels: Vec<&str> = page.cards.iter().map(|card| cards::label(card)).collect();
        let gpu = SegmentedControl::new(&labels, page.cards.iter().position(|card| *card == page.gpu))
            .key("gpu")
            .label("Graphics card")
            .fit()
            .on_pick(|s: &mut State, i, _: &mut Tx| {
                let page = s.page();
                page.gpu = page.cards[i].to_owned();
            })
            .build(k);
        fields = fields.child(field("Graphics card", row().child(gpu)));
    }
    if uses_wine(game) {
        let mut options = vec![NEWEST.to_owned()];
        options.extend(page.protons.iter().cloned());
        let current = if page.proton.is_empty() { NEWEST } else { &page.proton };
        let select = Select::new("proton", &options)
            .current(Some(current))
            .open(page.choosing_proton)
            .on_toggle(|s: &mut State| s.page().choosing_proton ^= true)
            .on_close(|s: &mut State| s.page().choosing_proton = false)
            .on_choose(|s: &mut State, choice: &str, _: &mut Tx| {
                let page = s.page();
                page.proton = if choice == NEWEST { String::new() } else { choice.to_owned() };
                page.choosing_proton = false;
            })
            .build(k, &mut menus);
        fields = fields.child(field("Proton", row().child(select)));
        let appid = input(&page.appid, "Steam app id").placeholder("Unknown").on_edit(|s: &mut State| &mut s.page().appid);
        let appid = Field::new().label("Steam app id").suffix("Brings fixes and the cover for this game along").control(appid.build(k));
        fields = fields.child(appid.build(k));
    }
    if !game.is_android() {
        let saves_input = input(&page.saves, "Save folder").placeholder("Unknown").on_edit(|s: &mut State| &mut s.page().saves);
        let saves = Field::new().label("Save folder").suffix("Like %APPDATA%\\Studio\\Game, %GAME%\\save or ~/.config/game");
        fields = fields.child(saves.control(saves_input.build(k)).build(k));
    }

    let played = s.played.get(&game.slug).copied().unwrap_or_default();
    let history = match playtime::duration(played.seconds).as_str() {
        "" => "Not played yet".to_owned(),
        time => format!("Played {time}{}", played.last.map(|l| format!(", last {}", playtime::ago(l))).unwrap_or_default()),
    };
    let history = match s.sizes.get(&game.slug) {
        Some(size) => format!("{history}. {} on disk", folders::readable(*size)),
        None => history,
    };
    let history = match page.start {
        Some(seconds) => format!("{history}. Takes about {} to start", startup::length(seconds)),
        None => history,
    };
    let wide = size.0 >= 640.0;
    let mut side = col().gap(12.0).child(note(k, &history));
    if wide && let Some(cover) = s.cover(&game.slug) {
        let art = el().size(180.0, 180.0 / COVER_RATIO).radius(10.0).pixels_fit(cover.pixels(), rune::SurfaceFit::Fill);
        side = col().w(180.0).gap(12.0).child(art).child(note(k, &history));
    }
    side = side.child(note(k, &format!("App id for window rules: {}", window_id(game))));
    let tools = tools(game, running, k);
    let fields = col().grow(1.0).min_w(0.0).gap(20.0).child(fields).child(tools);
    let body = if wide { row().w_full().gap(24.0).items_start() } else { col().w_full().gap(20.0) };

    let slug = game.slug.clone();
    let play = if running {
        Button::new("Stop").variant(ButtonVariant::Danger).on_press(move |s: &mut State| s.stop(&slug))
    } else {
        Button::new("Play").variant(ButtonVariant::Contrast).on_press(move |s: &mut State| {
            s.panel = None;
            s.launch(&slug);
        })
    };
    let footer = row()
        .w_full()
        .gap(8.0)
        .child(play.build(k))
        .child(el().grow(1.0))
        .child(Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(|s: &mut State| s.panel = None).build(k))
        .child(Button::new("Save").on_press(|s: &mut State| s.save_game()).build(k));
    let body = body.child(side).child(fields);
    dialog("game-panel", &game.name, size, (780.0, 600.0), body).footer(footer).build(k, layer);
    layer.extend(menus);
}

fn uninstall(u: &Uninstall, game: &Game, size: (f32, f32), k: &Kit, layer: &mut Vec<El>) {
    let mut body = col().w_full().gap(16.0);
    let place = |p: &uninstall::Place| format!("{}  ({})", p.dir.display(), folders::readable(p.size));
    let path = |words: String| text(words).w_full().wrap().font(k.ty.ui).color(k.c.text_base);
    let button = |label: &str, permanently: bool| Button::new(label).on_press(move |s: &mut State| s.uninstall(permanently));
    let mut footer = row().w_full().gap(8.0).justify_end();
    let cancel = Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(|s: &mut State| s.panel = None);
    footer = footer.child(cancel.build(k).key("cancel"));
    match &u.plan {
        None => body = body.child(spinner(k)).child(note(k, "Looking at its files…")),
        Some(Err(problem)) => body = body.child(Callout::danger().title(problem).build(k)),
        Some(Ok(plan)) => {
            match (&plan.files, &plan.around) {
                (Err(why), _) => body = body.child(note(k, why)).child(note(k, "Only its entry here goes away.")),
                (Ok(own), None) => body = body.child(note(k, "This folder goes away:")).child(path(place(own))),
                (Ok(own), Some(around)) => {
                    let choices = RadioGroup::new()
                        .key("around")
                        .label("This folder goes away")
                        .item(RadioItem::new(format!("Only the game: {}", place(own)), !u.choice.around).key("own").on_select(|s: &mut State| s.choose(|c| c.around = false)))
                        .item(RadioItem::new(format!("With what lies around it: {}", place(around)), u.choice.around).key("all").on_select(|s: &mut State| s.choose(|c| c.around = true)));
                    body = body.child(choices.build(k));
                }
            }
            if let Some(prefix) = &plan.prefix {
                let label = format!("Also its Wine prefix ({}), which can hold saves", folders::readable(prefix.size));
                body = body.child(Checkbox::new(u.choice.prefix).label(label).wrap().on_toggle(|s: &mut State| s.choose(|c| c.prefix = !c.prefix)).build(k));
            }
            if plan.files.is_ok() || u.choice.prefix {
                body = body.child(note(k, "Playtime stays. Saves found in the game's folder are copied to a safe place first. The trash frees no space until you empty it."));
                footer = footer.child(button("Delete permanently", true).variant(ButtonVariant::Danger).build(k).key("delete"));
                footer = footer.child(button("Move to trash", false).variant(ButtonVariant::Contrast).build(k).key("trash"));
            } else {
                footer = footer.child(button("Remove from library", false).variant(ButtonVariant::Contrast).build(k).key("remove"));
            }
        }
    }
    dialog("uninstall-panel", &format!("Uninstall {}?", game.name), size, (620.0, 360.0), body).footer(footer).build(k, layer);
}

fn tools(game: &Game, running: bool, k: &Kit) -> El {
    let button = |label: &str| Button::new(label).variant(ButtonVariant::Neutral);
    let slug = || game.slug.clone();
    let mut tools = row().w_full().flex_wrap().gap(8.0);
    let cover = slug();
    tools = tools.child(button("Change cover…").on_press(move |_: &mut State, tx: &mut Tx| {
        let slug = cover.clone();
        let options = FileDialogOptions { title: "A cover image".into(), ..FileDialogOptions::new() };
        tx.open_file(options.filter("Images", &["jpg", "jpeg", "png", "webp"]), move |s: &mut State, answer, _| {
            if let Some(cover) = chosen(s, answer) {
                // Picked by hand, so it's good enough whatever its size.
                s.change_game(slug, Change { cover: Some(cover), force: true, ..Change::default() });
            }
        });
    }).build(k));
    let log = slug();
    tools = tools.child(button("Log").on_press(move |s: &mut State| s.open_log(&log)).build(k));
    if !game.is_android() {
        let folder = slug();
        tools = tools.child(button("Show in file manager").on_press(move |s: &mut State, tx: &mut Tx| s.show_folder(&folder, tx)).build(k));
    }
    let config = slug();
    tools = tools.child(button("Open config file").on_press(move |s: &mut State, tx: &mut Tx| {
        let file = s.backend.as_ref().map(|b| b.launcher().dirs.paths.configs.join(format!("{config}.conf")));
        if let Some(Err(e)) = file.map(|f| tx.open_path(f)) {
            s.done("Opening the config".into(), Err(e.to_string()));
        }
    }).build(k));
    if uses_wine(game) {
        let cfg = slug();
        tools = tools.child(button("Wine settings").on_press(move |s: &mut State| s.in_prefix("Wine settings", "winecfg", &cfg)).build(k));
    }
    if running && !game.is_android() {
        let ce = slug();
        tools = tools.child(button("Cheat Engine").on_press(move |s: &mut State| {
            let (slug, job) = (ce.clone(), format!("Opening Cheat Engine for {}", s.name(&ce)));
            s.job(&job, move |launcher| launcher.cheat_engine(&slug).map(|()| String::new()));
        }).build(k));
    }
    tools
}
