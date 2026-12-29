//! How the window looks.

use rune::{Align, Beat, Color, Cx, Easing, El, GrowthSpec, ScrollSpec, Sequence, Spring, SurfaceFit, TextStyle, Tx, col, el, icon, oklch, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Dialog, Kit, LogView, Menu, MenuItem, ScrollBar, SegmentedControl, TextInput,
    Toast, ToastRegion,
};

use super::spinner::spinner;
use super::{bolts, effects, panels::{self, Panel}, Load, LogWindow, Notice, Phase, State};
use crate::alas::Doing;
use crate::filter::Category;
use crate::folders;
use crate::library::Game;
use crate::playtime;
use crate::settings::Sort;
use crate::startup;

pub(super) const GRID: &str = "grid";
pub(super) const SEARCH: &str = "search";
pub(super) const STAGE: &str = "stage";

/// Width over height, as `wingame sync` makes covers.
pub(super) const COVER_RATIO: f32 = 3.0 / 4.0;
/// Cells are between these widths: as many columns as fit at the minimum share the window.
const CELL_MIN: f32 = 160.0;
pub(super) const CELL_MAX: f32 = 240.0;
pub(super) const RADIUS: f32 = 10.0;
/// The launcher's corners.
const POPUP_RADIUS: f32 = 16.0;
const GAP: f32 = 18.0;
pub(super) const PAD: f32 = 24.0;
const TITLE: f32 = 54.0;
/// Room above the first row for the effects around its covers.
const GRID_TOP: f32 = 24.0;

/// How much the selected cover grows.
const SELECTED_SCALE: f32 = 1.05;

/// The ring's way to the next cover as it grows, and the covers' to their places in a new search.
const RING_MOTION: Spring = Spring::new(0.16, 0.0);
const REFLOW_MOTION: Spring = Spring::new(0.24, 0.0);

/// One backdrop giving way to the next: slow enough to go unnoticed.
const BACKDROP_MOTION: Spring = Spring::new(1.6, 0.0);

/// A launched cover comes forward for a moment.
const LIFT: &[Beat] = &[
    Beat::new(0.0),
    Beat::new(0.12).scale(1.06).translate(0.0, -4.0).easing(Easing::EASE_OUT),
    Beat::new(0.42).easing(Easing::EASE_IN_OUT),
];
/// The bar of a starting game glides from one step to the next.
const PROGRESS_MOTION: Spring = Spring::new(0.3, 0.0);
/// How high the digits in the corner of a cover are.
const CLOCK_SIZE: f32 = 19.0;
const LIFT_LASTS: f64 = 0.42;

pub(super) fn row_key(row: usize) -> String {
    format!("row-{row}")
}

pub(super) fn view(s: &State, cx: &mut Cx<State>) -> El {
    // Clicks leave the search focused, so typing and arrows always work.
    cx.keyboard_focus_only();
    let k = Kit::neutral(cx.system_dark());
    let width = cx.window_size().0;

    let mut layer = Vec::new();
    panels::build(s, cx.window_size(), &k, &mut layer);
    game_menu(s, &k, &mut layer);
    if let Some(log) = &s.log {
        log_dialog(s, log, cx.window_size(), &k, &mut layer);
    }
    // Keyed, since it would lose its scroll position when the backdrop before it comes or goes.
    let page = col().key("page").w_full().h_full().child(header(s, width, &k)).child(categories(s, width, &k)).children(super::android::section(s, width, &k)).child(match &s.load {
        Load::Loading => message(&k, Some(spinner(&k)), "Loading games…", "", None),
        Load::Failed(error) => {
            let retry = Button::new("Try again").on_press(|s: &mut State| s.reload()).build(&k);
            message(&k, None, "Couldn't load your games", error, Some(retry))
        }
        Load::Ready if s.visible.is_empty() => no_games(s, &k),
        Load::Ready => grid(s, width, &k),
    });
    let mut root = el().w_full().h_full().fill(k.c.bg_base);
    if s.popup.is_some() {
        // There's no window around it to give it a shape, or to hear keys before the search does.
        root = root.radius(POPUP_RADIUS).clip_rounded(POPUP_RADIUS).border(1.0, k.c.border_base).on_key_preview(super::on_key_capture);
    }
    root.preserve_focus_on_press(true)
        // Dialogs close off only what's in the stage, so notices stay usable above them.
        .child(el().key(STAGE).w_full().h_full().children(backdrop(s, &k)).child(page).children(layer))
        .child(notices(s, &k))
}

/// The selected cover, blurred and dimmed towards the bottom, cross-fading to the next one.
fn backdrop(s: &State, k: &Kit) -> Option<El> {
    let (slug, image) = s.backdrop.as_ref()?;
    let fill = || el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).inert();
    let picture = fill()
        .key(format!("backdrop-{slug}"))
        .pixels_fit(image.pixels(), SurfaceFit::Fill)
        .transition_motion(BACKDROP_MOTION, BACKDROP_MOTION);
    let shade = fill().gradient(k.c.bg_base.alpha(0.62), k.c.bg_base.alpha(0.9));
    Some(fill().key("backdrop").a11y_hidden().child(picture).child(shade))
}

fn header(s: &State, width: f32, k: &Kit) -> El {
    let count = match s.visible.len() {
        1 => "1 game".to_owned(),
        n => format!("{n} games"),
    };
    let search = TextInput::new(&s.search)
        .label("Search games")
        .placeholder("Search games")
        .leading_icon(k.glyph.search)
        .large()
        .width(None)
        .trailing(text(count).font(k.ty.small).color(k.c.text_faint))
        .on_edit(|s: &mut State| &mut s.search)
        .on_change(|s: &mut State, tx: &mut Tx| s.filter_changed(tx))
        .build(k)
        .key(SEARCH);
    let mut bar = row()
        .w_full()
        .px(PAD)
        .pt(16.0)
        .pb(12.0)
        .gap(16.0)
        .center_y()
        .child(row().key("search-box").grow(1.0).shrink().min_w(0.0).child(row().w_full().max_w(460.0).child(search)));
    if !s.library.broken.is_empty() && width > 640.0 {
        let label = match s.library.broken.len() {
            1 => "1 unreadable config".to_owned(),
            n => format!("{n} unreadable configs"),
        };
        bar = bar.child(
            Button::new(label).variant(ButtonVariant::Ghost).on_press(|s: &mut State| s.open_broken_configs()).build(k).key("broken-configs"),
        );
    }
    // Running games of other categories don't give themselves away here.
    let running = s.library.games.iter().filter(|g| s.category.contains(g) && s.is_running(&g.slug)).count();
    if running > 0 {
        bar = bar.child(Badge::new(format!("{running} running")).variant(BadgeVariant::Success).build(k).key("running-count"));
    }
    if s.popup.is_some() {
        return bar;
    }
    bar.child(
        Button::new("Add game").variant(ButtonVariant::Ghost).on_press(panels::add_game).build(k).key("add-game"),
    )
    .child(
        Button::new("Settings")
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut State| s.open_settings())
            .build(k)
            .key("settings"),
    )
}

fn categories(s: &State, width: f32, k: &Kit) -> El {
    let labels: Vec<&str> = s.categories.iter().map(Category::label).collect();
    let current = s.categories.iter().position(|c| *c == s.category);
    let categories = SegmentedControl::new(&labels, current)
        .key("categories")
        .label("Category")
        .fit()
        .scrolls(true)
        .on_pick(|s: &mut State, i, tx: &mut Tx| s.set_category(i, tx))
        .build(k);
    let bar = row().w_full().px(PAD).gap(16.0).justify_between();
    let bar = bar.child(row().key("category-box").shrink().min_w(0.0).child(categories));
    if width < 640.0 {
        return bar;
    }
    const ORDERS: [(Sort, &str); 4] = [(Sort::Name, "A–Z"), (Sort::Recent, "Recent"), (Sort::MostPlayed, "Most played"), (Sort::Size, "Size")];
    let current = ORDERS.iter().position(|(sort, _)| *sort == s.settings.sort);
    bar.child(
        SegmentedControl::new(&ORDERS.map(|(_, label)| label), current)
            .key("order")
            .label("Order")
            .fit()
            .on_pick(|s: &mut State, i, tx: &mut Tx| s.sort_by(ORDERS[i].0, tx))
            .build(k),
    )
}

fn grid(s: &State, width: f32, k: &Kit) -> El {
    let inner = width - 2.0 * PAD;
    let columns = (((inner + GAP) / (CELL_MIN + GAP)).floor() as usize).max(1);
    s.columns.set(columns);
    let cell = ((inner - GAP * (columns - 1) as f32) / columns as f32).min(CELL_MAX);
    let row_height = cell / COVER_RATIO + TITLE + GAP;
    let kit = k.clone();
    let rows = col().key("rows").w_full().pt(GRID_TOP).pb(PAD - GAP).growth(GrowthSpec::default()).virtual_rows(
        s.visible.len().div_ceil(columns),
        row_height,
        |_: &State, r| row_key(r).into(),
        move |s: &State, r| {
            let cells = (r * columns..s.visible.len().min((r + 1) * columns)).map(|i| game_cell(s, i, cell, &kit));
            row().w_full().px(PAD).h(row_height).gap(GAP).children(cells)
        },
    );
    // One ring for the whole grid, so it can travel.
    let (column, row) = ((s.selected % columns) as f32, (s.selected / columns) as f32);
    let ring = el()
        .key("ring")
        .absolute(PAD + column * (cell + GAP), GRID_TOP + row * row_height)
        .size(cell, cell / COVER_RATIO)
        .radius(RADIUS)
        .outline(3.0, 2.0, k.c.border_focus)
        .scale(SELECTED_SCALE)
        .frame_motion(RING_MOTION)
        .inert();
    col()
        .key(GRID)
        .role("listbox")
        .label("Games")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_margin(GAP)
        .child(col().key("sheet").w_full().child(rows).child(ring))
        .scroll_bar(k)
}

fn game_cell(s: &State, index: usize, width: f32, k: &Kit) -> El {
    let game = &s.library.games[s.visible[index]];
    let selected = index == s.selected;
    let running = s.is_running(&game.slug);
    let art = el().size(width, width / COVER_RATIO).radius(RADIUS).clip_rounded(RADIUS);
    let art = match s.cover(&game.slug) {
        Some(image) => art.fill(k.c.layer_02).child(el().key(format!("cover-{}", game.slug)).w_full().h_full().pixels_fit(image.pixels(), SurfaceFit::Fill)),
        // A cover still being decoded gets a plain tile, or every start would flash placeholders.
        None if s.covers.contains_key(&game.slug) && s.covers[&game.slug].1.error().is_none() => art.fill(k.c.layer_02),
        None => placeholder(game, width, art),
    };
    let phase = s.phases.get(&game.slug).filter(|_| running);
    let starting = s.is_starting(&game.slug);
    // How long it has been starting, and how long that should take, if it's known.
    let start = if let Some(Phase::Starting(start)) = phase { Some((s.now - start.at, start.expected)) } else { None };
    let status = if starting {
        Some(Badge::new("Starting").variant(BadgeVariant::Accent))
    } else if running {
        Some(Badge::new("Running").variant(BadgeVariant::Success))
    } else if s.has_failed(&game.slug) {
        Some(Badge::new("Failed").variant(BadgeVariant::Danger))
    } else {
        None
    };
    let mut cover = el().size(width, width / COVER_RATIO).radius(RADIUS);
    cover = match phase {
        Some(phase) => cover
            .child(effects::slot(effects::UNDER, phase, seed(&game.slug)).key("glow"))
            .child(art)
            .child(effects::slot(effects::OVER, phase, seed(&game.slug)).key("arcs")),
        None => cover.child(art),
    };
    if phase.and_then(Phase::started).is_some_and(|at| s.now - at < LIFT_LASTS) {
        cover = cover.sequence(Sequence::new(LIFT).release());
    }
    if let Some(badge) = status {
        cover = cover.child(el().pin(Some(8.0), Some(8.0), None, None).child(badge.build(k)));
    }
    // What its ALAS is up to, above the bar of a start.
    let helper = s.alas.get(&game.slug).and_then(|doing| {
        let needs_you = matches!(doing, Doing::NeedsYou { .. });
        Some(Badge::new(doing.short()?).variant(if needs_you { BadgeVariant::Danger } else { BadgeVariant::Accent }).build(k).key("alas"))
    });
    if let Some(badge) = helper {
        let bottom = if starting { 24.0 } else { 8.0 };
        cover = cover.child(el().pin(None, None, Some(bottom), Some(8.0)).child(badge));
    }
    cover = match start {
        Some((elapsed, Some(expected))) => cover.child(progress_bar(startup::progress(elapsed, expected) as f32, width, k)),
        _ => cover,
    };
    // The corner has how long it takes to start, or counts that when it isn't known yet.
    let clock = match start {
        Some((elapsed, None)) => Some(("stopwatch", elapsed, "Starting for")),
        // Waydroid starts in the middle of it, which mustn't change the time.
        Some((_, Some(expected))) => Some(("start-time", expected, "Starts in")),
        None => startup::find(&s.starts, &startup::key(game, s.waydroid.as_ref())).map(|usual| ("start-time", usual, "Starts in")),
    };
    if let Some((key, seconds, label)) = clock {
        let time = bolts::time(&startup::stopwatch(seconds), CLOCK_SIZE, label);
        cover = cover.child(el().key(key).pin(None, Some(8.0), Some(8.0), None).child(time));
    }
    // Its own element, so it can grow while a launch lifts the cover inside.
    let cover = el().scale(if selected { SELECTED_SCALE } else { 1.0 }).scale_motion(RING_MOTION).child(cover);
    let played = s.played.get(&game.slug).copied().unwrap_or_default();
    let mut facts: Vec<String> = s.sizes.get(&game.slug).copied().map(folders::readable).into_iter().collect();
    if played.seconds >= 60 {
        facts.push(playtime::duration(played.seconds));
        facts.extend(played.last.map(playtime::ago));
    }
    let facts = match start {
        Some((elapsed, Some(expected))) => startup::remaining(elapsed, expected),
        _ => facts.join(" · "),
    };
    let (select, launch, menu) = (game.slug.clone(), game.slug.clone(), game.slug.clone());
    let cell = col()
        .key(format!("game-{}", game.slug))
        .matched(format!("game-{}", game.slug))
        .matched_in_place()
        .matched_motion(REFLOW_MOTION)
        .transition_motion(Spring::new(0.2, 0.0), Spring::new(0.14, 0.0))
        .role("option")
        .label(&game.name)
        .a11y_selected(selected)
        .w(width)
        .gap(13.0)
        .on_pointer_move_local(move |s: &mut State, _, tx: &mut Tx| {
            // Only real movement gets here: scrolling or searching under a resting pointer leaves
            // the selection to the keyboard.
            if !s.select_slug(&select) {
                tx.live_only();
            }
        })
        .on_secondary_press(move |s: &mut State, at, _: &mut Tx| {
            s.select_slug(&menu);
            s.menu = Some((menu.clone(), at));
        })
        .child(cover)
        .child(
            text(&game.name)
                .w_full()
                .truncate()
                .align(Align::Center)
                .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                .color(if selected { k.c.text_base } else { k.c.text_muted }),
        )
        .child(
            text(facts).w_full().mt(-10.0).truncate().align(Align::Center).font(k.ty.small).color(k.c.text_faint),
        );
    if s.popup.is_some() {
        cell.on_press(move |s: &mut State| s.launch(&launch))
    } else {
        cell.on_double_press(move |s: &mut State| s.launch(&launch))
    }
}

/// How far a game's start is, along the bottom of its cover.
fn progress_bar(part: f32, width: f32, k: &Kit) -> El {
    const INSET: f32 = 10.0;
    const HEIGHT: f32 = 6.0;
    let full = width - 2.0 * INSET;
    let done = el().key("done").h(HEIGHT).w((full * part).max(HEIGHT)).radius(HEIGHT / 2.0).fill(Color::WHITE).frame_motion(PROGRESS_MOTION);
    el().key("progress")
        .role("progressbar")
        .label("Starting")
        .range_value(f64::from(part), 0.0, 1.0)
        .pin(None, None, Some(INSET), Some(INSET))
        .size(full, HEIGHT)
        .radius(HEIGHT / 2.0)
        .fill(k.c.bg_base.alpha(0.7))
        .child(done)
}

/// What a right click on a game offers.
fn game_menu(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some((slug, at)) = &s.menu else { return };
    let item = |label: &str, act: fn(&mut State, &str, &mut Tx)| {
        let slug = slug.clone();
        MenuItem::new(label).on_select_tx(move |s: &mut State, tx: &mut Tx| {
            s.menu = None;
            act(s, &slug, tx);
        })
    };
    let has_saves = s.library.get(slug).is_some_and(|g| !g.saves.is_empty());
    let play = if s.is_active(slug) {
        item("Stop", |s, slug, _| s.stop(slug))
    } else {
        item("Play", |s, slug, _| s.launch(slug))
    };
    let android = s.library.get(slug).is_some_and(Game::is_android);
    let menu = Menu::new("game-menu").label("Game").open(true).at(at.x, at.y).item(play).on_close(|s: &mut State| s.menu = None);
    let menu = match s.alas.get(slug) {
        Some(doing) if doing.plays() => menu.item(item("Stop ALAS", |s, slug, _| s.stop_alas(slug))),
        Some(_) => menu.item(item("Open ALAS", |s, slug, _| s.open_alas(slug))),
        None => menu,
    };
    if s.popup.is_some() {
        // The rest opens windows, which would be under the launcher, or is the library's business.
        menu.build(k, layer);
        return;
    }
    menu
        .item(item("Show in file manager", |s, slug, tx| s.show_folder(slug, tx)).disabled(android))
        .item(item("Show save files", |s, slug, tx| s.show_saves(slug, tx)).disabled(!has_saves))
        .item(item("Settings…", |s, slug, _| s.open_game(slug)).shortcut("Ctrl+E"))
        .separator()
        .item(item("Uninstall…", |s, slug, _| s.open_uninstall(slug)).danger(true).disabled(s.is_active(slug)))
        .build(k, layer);
}

/// A number of the game's own that stays the same between runs (FNV-1a).
fn seed(slug: &str) -> u32 {
    slug.bytes().fold(0x811c_9dc5, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

/// Stands in for missing art: the game's initials and name on a colour of its own.
fn placeholder(game: &Game, width: f32, art: El) -> El {
    let hue = (seed(&game.slug) % 360) as f32;
    let initials: String =
        game.name.split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphanumeric())).take(2).collect();
    art.gradient(oklch(0.46, 0.09, hue), oklch(0.24, 0.06, hue + 30.0)).child(
        col()
            .w_full()
            .h_full()
            .px(14.0)
            .center()
            .gap(10.0)
            .child(
                text(initials.to_uppercase())
                    .font(TextStyle::new(width * 0.3, 700.0))
                    .color(Color::WHITE.alpha(0.9)),
            )
            .child(
                text(&game.name)
                    .w_full()
                    .wrap()
                    .max_lines(3)
                    .align(Align::Center)
                    .font(TextStyle::new(14.0, 600.0))
                    .color(Color::WHITE.alpha(0.75)),
            ),
    )
}

fn no_games(s: &State, k: &Kit) -> El {
    if s.library.games.is_empty() {
        return message(k, None, "No games yet", "Pick the folder of a game with “Add game”, or a folder full of them in the settings.", None);
    }
    let place = match &s.category {
        Category::All => String::new(),
        category => format!(" in {}", category.label()),
    };
    let query = s.search.text.trim();
    if query.is_empty() {
        return message(k, None, &format!("No games{place}"), "", None);
    }
    let clear = Button::new("Clear search").on_press(|s: &mut State, tx: &mut Tx| s.clear_search(tx)).build(k);
    let mut actions = row().gap(8.0).child(clear);
    if s.category != Category::All {
        let everywhere = Button::new("Search all categories")
            .on_press(|s: &mut State, tx: &mut Tx| s.search_everywhere(tx))
            .build(k);
        actions = actions.child(everywhere);
    }
    message(k, None, &format!("No games match “{query}”{place}"), "", Some(actions))
}

fn message(k: &Kit, lead: Option<El>, title: &str, detail: &str, action: Option<El>) -> El {
    let mut body = col().w_full().grow(1.0).min_h(0.0).center().px(PAD).gap(10.0).children(lead).child(
        text(title).wrap().max_w_full().align(Align::Center).font(k.ty.body_medium).color(k.c.text_base),
    );
    if !detail.is_empty() {
        body = body
            .child(text(detail).wrap().max_w_full().align(Align::Center).font(k.ty.ui).color(k.c.text_muted));
    }
    body.children(action.map(|a| el().pt(6.0).child(a)))
}

fn notices(s: &State, k: &Kit) -> El {
    // The settings show these two themselves.
    let in_settings = matches!(s.panel, Some(Panel::Settings(_)));
    let proton = (s.proton.runs() && !in_settings).then(|| "Installing GE-Proton".to_owned());
    let jobs = s.jobs.iter().filter(|job| !in_settings || *job != panels::LOOKING);
    let working = jobs.chain(&proton).map(|job| {
        Toast::new(format!("job-{job}"), format!("{job}…")).lead(spinner(k)).build(k)
    });
    working.chain(s.notices.iter().map(|n| notice(n, s.library.get(&n.slug).is_some(), k))).fold(ToastRegion::new(), ToastRegion::toast).build(k)
}

fn notice(n: &Notice, has_log: bool, k: &Kit) -> El {
    let (log, close) = (n.slug.clone(), n.slug.clone());
    let mut toast = Toast::new(format!("notice-{}", n.slug), &n.title)
        .wrap_title(true)
        .on_close(move |s: &mut State| s.dismiss(&close));
    if !n.detail.is_empty() {
        toast = toast.description(&n.detail);
    }
    if n.failed {
        toast = toast.lead(icon(k.glyph.circle_x, 18.0).color(k.c.danger.icon));
    }
    if n.failed && has_log {
        toast = toast.action(k, "View log", true, move |s: &mut State, _: &mut Tx| s.open_log(&log));
    }
    toast.build(k)
}

fn log_dialog(s: &State, log: &LogWindow, (width, height): (f32, f32), k: &Kit, layer: &mut Vec<El>) {
    let height = (height - 48.0).clamp(220.0, 720.0);
    let lines = LogView::new(|s: &State| &s.log_text)
        .wrap_anywhere(true)
        .selectable(true)
        .stick_bottom(true)
        .height(height - 106.0)
        .build(s, k);
    let mut buttons = row().w_full().gap(8.0).justify_end();
    if let Some(path) = log.path.clone().filter(|_| s.popup.is_none()) {
        let open = move |s: &mut State, tx: &mut Tx| {
            if let Err(e) = tx.open_path(&path) {
                s.log_text.push(&format!("\nCouldn't open the file: {e}\n"));
            }
        };
        buttons = buttons.child(Button::new("Open file").on_press(open).build(k));
    }
    let close = Button::new("Close").variant(ButtonVariant::Contrast).on_press(|s: &mut State| s.log = None).build(k);
    Dialog::new("log", &log.title)
        .open(true)
        .modal_scope(STAGE)
        .width((width - 48.0).min(900.0))
        .height(height)
        .child(lines)
        .footer(buttons.child(close))
        .on_close(|s: &mut State| s.log = None)
        .build(k, layer);
}
