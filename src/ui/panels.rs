//! The settings, and the page of a single game.

use std::path::PathBuf;

use rune::{El, FileDialogOptions, TextEdit, Tx, col, el, row, text};
use rune_kit::{
    Button, ButtonVariant, Callout, Checkbox, Dialog, Field, Kit, RadioGroup, RadioItem, SegmentedControl, Select, Spinner, Switch, TextInput,
};

use super::State;
use super::view::COVER_RATIO;
use crate::add::Added;
use crate::cards;
use crate::curate::Change;
use crate::desktop;
use crate::folders;
use crate::launch::{Launcher, is_native, window_id};
use crate::library::Game;
use crate::playtime::{self, Records};
use crate::settings::GameFolder;
use crate::uninstall::{Choice, Place, Plan};

pub(super) enum Panel {
    Settings(Desk),
    Game(Box<GamePage>),
    Uninstall(Uninstall),
}

/// What the settings need to know about the desktop, asked once when they open.
#[derive(Default)]
pub(super) struct Desk {
    /// Its name, if it's one that can move windows for us.
    name: Option<&'static str>,
    workspaces: Vec<String>,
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

const NEWEST: &str = "Newest installed";

impl State {
    pub(super) fn open_settings(&mut self) {
        let desktop = if self.frozen { None } else { desktop::current() };
        let desk = match desktop {
            Some(d) => Desk { name: Some(d.name()), workspaces: d.workspaces().unwrap_or_default() },
            None if self.frozen => Desk { name: Some("niri"), workspaces: ["main", "web", "game"].map(String::from).into() },
            None => Desk::default(),
        };
        self.panel = Some(Panel::Settings(desk));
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
        let (slug, title) = (page.slug.clone(), page.name.text.trim().to_owned());
        self.panel = None;
        if change != Change::default() {
            self.change_game(slug, &title, change);
        }
    }

    fn change_game(&mut self, slug: String, title: &str, change: Change) {
        self.job(&format!("Changing {title}"), move |launcher| {
            launcher.change(&slug, &change).map(|()| String::new()).map_err(|e| e.to_string())
        });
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
        let slug = slug.to_owned();
        self.job(tool, move |launcher| launcher.run_in_prefix(&slug, &[program.into()]).map(|_| String::new()));
    }
}

/// Asks for a game's folder and registers it.
pub(super) fn add_folder(_: &mut State, tx: &mut Tx) {
    let options = FileDialogOptions { title: "The game's folder".into(), ..FileDialogOptions::new() };
    tx.open_folder(options, |s: &mut State, answer, _| {
        let Some(dir) = chosen(s, answer) else { return };
        s.job("Adding the game", move |launcher| {
            let known = crate::library::load(&launcher.dirs.paths).map(|l| l.games).unwrap_or_default();
            let (mut added, mut here) = (Vec::new(), Vec::new());
            for game in launcher.add_all(&dir, None, &known)? {
                match game {
                    Added::Known(slug) => here.push(launcher.game(&slug)?.name),
                    Added::New(slug) => {
                        let game = launcher.game(&slug)?;
                        launcher.make_cover(&game)?;
                        added.push(game.name);
                    }
                }
            }
            Ok(if added.is_empty() { format!("It's here already, as {}", here.join(", ")) } else { format!("Added {}", added.join(", ")) })
        });
    });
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

fn scan(launcher: &Launcher) -> Result<String, String> {
    let (mut added, mut problems) = (0, Vec::new());
    for folder in &launcher.settings.game_folders {
        match launcher.scan(folder) {
            Ok((slugs, skipped)) => {
                added += slugs.len();
                problems.extend(skipped);
                for slug in slugs {
                    launcher.make_cover(&launcher.game(&slug)?)?;
                }
            }
            Err(e) => problems.push(e),
        }
    }
    let news = match added {
        0 => "No new games".to_owned(),
        1 => "Added 1 game".to_owned(),
        n => format!("Added {n} games"),
    };
    if problems.is_empty() { Ok(news) } else { Err(format!("{news}. {}", problems.join("\n"))) }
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
    let body = col().w_full().gap(28.0).child(workspaces(s, desk, k)).child(library_section(s, k)).child(proton_section(s, k));
    let close = Button::new("Close").variant(ButtonVariant::Contrast).on_press(|s: &mut State| s.panel = None).build(k);
    dialog("settings-panel", "Settings", size, (640.0, 760.0), body)
        .footer(row().w_full().justify_end().child(close))
        .build(k, layer);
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

fn library_section(s: &State, k: &Kit) -> El {
    let mut section = section(k, "Games").child(note(k, "Each folder inside these counts as a game, or as a series if it has several games in folders of their own."));
    for (i, folder) in s.settings.game_folders.iter().enumerate() {
        let path = folder.path.display().to_string();
        let shown = folder.category.as_ref().map_or(path.clone(), |c| format!("{path}  ({c})"));
        let remove = Button::new("Remove")
            .variant(ButtonVariant::Ghost)
            .on_press(move |s: &mut State| s.change_settings(|s| drop(s.game_folders.remove(i))))
            .build(k);
        let name = text(shown).grow(1.0).truncate_middle().font(k.ty.ui).color(k.c.text_base);
        section = section.child(row().key(format!("folder-{path}")).w_full().gap(12.0).center_y().child(name).child(remove));
    }
    let add = |_: &mut State, tx: &mut Tx| {
        let options = FileDialogOptions { title: "A folder full of games".into(), ..FileDialogOptions::new() };
        tx.open_folder(options, |s: &mut State, answer, _| {
            if let Some(path) = chosen(s, answer) {
                s.change_settings(|s| {
                    if !s.game_folders.iter().any(|f| f.path == path) {
                        s.game_folders.push(GameFolder { path, category: None });
                    }
                });
            }
        });
    };
    let mut buttons = row().w_full().flex_wrap().gap(8.0).child(Button::new("Add folder…").on_press(add).build(k));
    if !s.settings.game_folders.is_empty() {
        let look = |s: &mut State| s.job("Looking for new games", scan);
        buttons = buttons.child(Button::new("Look for new games").on_press(look).build(k));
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

fn proton_section(s: &State, k: &Kit) -> El {
    let newest = s.backend.as_ref().and_then(|b| b.launcher().installed_protons().pop());
    let newest = newest.map_or("None is installed.".to_owned(), |n| format!("The newest installed is {n}."));
    let words = format!("{newest} Games use the newest one unless their page says otherwise, so an update changes it for them all.");
    let update = |s: &mut State| {
        s.job("Updating GE-Proton", |launcher| {
            let latest = crate::proton::latest()?;
            if !launcher.wants(&latest) {
                return Ok(format!("{} is the newest already", latest.name));
            }
            launcher.install_proton(&latest).map(|()| format!("Installed {}", latest.name))
        });
    };
    section(k, "GE-Proton").child(note(k, &words)).child(row().child(Button::new("Install the newest").on_press(update).build(k)))
}

fn game_page(s: &State, page: &GamePage, game: &Game, size: (f32, f32), k: &Kit, layer: &mut Vec<El>) {
    let mut menus = Vec::new();
    let running = s.is_running(&game.slug);
    let input = |edit: &TextEdit, label: &str| TextInput::new(edit).label(label).width(None);
    let field = |label: &str, control: El| Field::new().label(label).control(control).build(k);
    let mut fields = col().w_full().gap(16.0);
    fields = fields.child(field("Title", input(&page.name, "Title").on_edit(|s: &mut State| &mut s.page().name).build(k)));
    let categories = input(&page.categories, "Categories").placeholder("General");
    let categories = categories.on_edit(|s: &mut State| &mut s.page().categories).build(k);
    fields = fields.child(Field::new().label("Categories").suffix("Separated by commas").control(categories).build(k));
    if page.cards.len() > 1 {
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
    if !is_native(game) {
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
    let saves_input = input(&page.saves, "Save folder").placeholder("Unknown").on_edit(|s: &mut State| &mut s.page().saves);
    let saves = Field::new().label("Save folder").suffix("Like %APPDATA%\\Studio\\Game, %GAME%\\save or ~/.config/game");
    fields = fields.child(saves.control(saves_input.build(k)).build(k));

    let played = s.played.get(&game.slug).copied().unwrap_or_default();
    let history = match playtime::duration(played.seconds).as_str() {
        "" => "Not played yet".to_owned(),
        time => format!("Played {time}{}", played.last.map(|l| format!(", last {}", playtime::ago(l))).unwrap_or_default()),
    };
    let history = match s.sizes.get(&game.slug) {
        Some(size) => format!("{history}. {} on disk", folders::readable(*size)),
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
    let place = |p: &Place| format!("{}  ({})", p.dir.display(), folders::readable(p.size));
    let path = |words: String| text(words).w_full().wrap().font(k.ty.ui).color(k.c.text_base);
    let button = |label: &str, permanently: bool| Button::new(label).on_press(move |s: &mut State| s.uninstall(permanently));
    let mut footer = row().w_full().gap(8.0).justify_end();
    let cancel = Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(|s: &mut State| s.panel = None);
    footer = footer.child(cancel.build(k).key("cancel"));
    match &u.plan {
        None => body = body.child(Spinner::new().build(k)).child(note(k, "Looking at its files…")),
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
    let (cover, name) = (slug(), game.name.clone());
    tools = tools.child(button("Change cover…").on_press(move |_: &mut State, tx: &mut Tx| {
        let (slug, name) = (cover.clone(), name.clone());
        let options = FileDialogOptions { title: "A cover image".into(), ..FileDialogOptions::new() };
        tx.open_file(options.filter("Images", &["jpg", "jpeg", "png", "webp"]), move |s: &mut State, answer, _| {
            if let Some(cover) = chosen(s, answer) {
                // Picked by hand, so it's good enough whatever its size.
                s.change_game(slug, &name, Change { cover: Some(cover), force: true, ..Change::default() });
            }
        });
    }).build(k));
    let log = slug();
    tools = tools.child(button("Log").on_press(move |s: &mut State| s.open_log(&log)).build(k));
    let folder = slug();
    tools = tools.child(button("Show in file manager").on_press(move |s: &mut State, tx: &mut Tx| s.show_folder(&folder, tx)).build(k));
    let config = slug();
    tools = tools.child(button("Open config file").on_press(move |s: &mut State, tx: &mut Tx| {
        let file = s.backend.as_ref().map(|b| b.launcher().dirs.paths.configs.join(format!("{config}.conf")));
        if let Some(Err(e)) = file.map(|f| tx.open_path(f)) {
            s.done("Opening the config".into(), Err(e.to_string()));
        }
    }).build(k));
    if !is_native(game) {
        let cfg = slug();
        tools = tools.child(button("Wine settings").on_press(move |s: &mut State| s.in_prefix("Wine settings", "winecfg", &cfg)).build(k));
    }
    if running {
        let ce = slug();
        tools = tools.child(button("Cheat Engine").on_press(move |s: &mut State| {
            let slug = ce.clone();
            s.job("Opening Cheat Engine", move |launcher| launcher.cheat_engine(&slug).map(|()| String::new()));
        }).build(k));
    }
    tools
}
