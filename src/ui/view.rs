//! How the window looks.

use rune::{Align, Color, Cx, El, GrowthSpec, ScrollSpec, SurfaceFit, TextStyle, Tx, col, el, icon, oklch, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Dialog, Kit, LogView, ScrollBar, SegmentedControl, Spinner, Switch,
    TextInput, Toast, ToastRegion,
};

use super::{Load, LogWindow, Notice, State};
use crate::filter::{Category, HIDDEN_CATEGORY};
use crate::library::Game;

pub(super) const GRID: &str = "grid";
pub(super) const SEARCH: &str = "search";

/// Width over height, as `wingame sync` makes covers.
pub(super) const COVER_RATIO: f32 = 3.0 / 4.0;
/// Cells are between these widths: as many columns as fit at the minimum share the window.
const CELL_MIN: f32 = 160.0;
pub(super) const CELL_MAX: f32 = 240.0;
const GAP: f32 = 18.0;
const PAD: f32 = 24.0;
const TITLE: f32 = 30.0;

pub(super) fn row_key(row: usize) -> String {
    format!("row-{row}")
}

pub(super) fn view(s: &State, cx: &mut Cx<State>) -> El {
    // Clicks leave the search focused, so typing and arrows always work.
    cx.keyboard_focus_only();
    let k = Kit::neutral(cx.system_dark());
    let width = cx.window_size().0;

    let mut layer = Vec::new();
    if let Some(log) = &s.log {
        log_dialog(s, log, cx.window_size(), &k, &mut layer);
    }
    let mut page = col().w_full().h_full().child(header(s, width, &k));
    if s.categories.len() > 1 {
        page = page.child(categories(s, &k));
    }
    page = page.child(match &s.load {
        Load::Loading => message(&k, Some(Spinner::new().build(&k)), "Loading games…", "", None),
        Load::Failed(error) => {
            let retry = Button::new("Try again").on_press(|s: &mut State| s.reload()).build(&k);
            message(&k, None, "Couldn't load your games", error, Some(retry))
        }
        Load::Ready if s.visible.is_empty() => no_games(s, &k),
        Load::Ready => grid(s, width, &k),
    });
    el().w_full()
        .h_full()
        .fill(k.c.bg_base)
        .preserve_focus_on_press(true)
        .child(page)
        .child(notices(s, &k))
        .children(layer)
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
        .child(row().grow(1.0).shrink().min_w(0.0).child(row().w_full().max_w(460.0).child(search)));
    if !s.library.broken.is_empty() && width > 640.0 {
        let label = match s.library.broken.len() {
            1 => "1 unreadable config".to_owned(),
            n => format!("{n} unreadable configs"),
        };
        bar = bar.child(
            Button::new(label).variant(ButtonVariant::Ghost).on_press(|s: &mut State| s.open_broken_configs()).build(k),
        );
    }
    // Only games the grid may show count here, so a hidden one doesn't give itself away.
    let filter = s.filter();
    let running = s.library.games.iter().filter(|g| filter.allows(g) && s.is_running(&g.slug)).count();
    if running > 0 {
        bar = bar.child(Badge::new(format!("{running} running")).variant(BadgeVariant::Success).build(k));
    }
    // The neutral kit's "off" track is white on white in light mode.
    let mut switch_kit = k.clone();
    switch_kit.c.layer_04 = k.c.bg_base.mix(k.c.text_base, 0.25);
    bar.child(
        Switch::new(s.show_hidden)
            .label("Show hidden")
            .flat()
            .on_toggle_tx(|s: &mut State, tx: &mut Tx| s.toggle_hidden(tx))
            .build(&switch_kit)
            .key("show-hidden")
            .help(format!("Include games in the {HIDDEN_CATEGORY} category (Ctrl+H)")),
    )
}

fn categories(s: &State, k: &Kit) -> El {
    let labels: Vec<&str> = s
        .categories
        .iter()
        .map(|c| match c {
            Category::All => "All",
            Category::Named(name) => name,
            Category::Uncategorized => "Uncategorized",
        })
        .collect();
    let current = s.categories.iter().position(|c| *c == s.category);
    row().w_full().px(PAD).pb(12.0).child(
        SegmentedControl::new(&labels, current)
            .key("categories")
            .label("Category")
            .fit()
            .scrolls(true)
            .on_pick(|s: &mut State, i, tx: &mut Tx| s.set_category(i, tx))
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
    let rows = col().key("rows").w_full().pt(6.0).pb(PAD - GAP).growth(GrowthSpec::default()).virtual_rows(
        s.visible.len().div_ceil(columns),
        row_height,
        |_: &State, r| row_key(r).into(),
        move |s: &State, r| {
            let cells = (r * columns..s.visible.len().min((r + 1) * columns)).map(|i| game_cell(s, i, cell, &kit));
            row().w_full().px(PAD).h(row_height).gap(GAP).children(cells)
        },
    );
    col()
        .key(GRID)
        .role("listbox")
        .label("Games")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .scroll_margin(GAP)
        .child(rows)
        .scroll_bar(k)
}

fn game_cell(s: &State, index: usize, width: f32, k: &Kit) -> El {
    let game = &s.library.games[s.visible[index]];
    let selected = index == s.selected;
    let running = s.is_running(&game.slug);
    let art = el().size(width, width / COVER_RATIO).radius(10.0).clip_rounded(10.0);
    let art = match s.cover(&game.slug) {
        Some(image) => art.fill(k.c.layer_02).child(el().key(format!("cover-{}", game.slug)).w_full().h_full().pixels_fit(image.pixels(), SurfaceFit::Fill)),
        // A cover still being decoded gets a plain tile, or every start would flash placeholders.
        None if s.covers.contains_key(&game.slug) && s.covers[&game.slug].1.error().is_none() => art.fill(k.c.layer_02),
        None => placeholder(game, width, art),
    };
    let status = if running {
        Some(Badge::new("Running").variant(BadgeVariant::Success))
    } else if s.has_failed(&game.slug) {
        Some(Badge::new("Failed").variant(BadgeVariant::Danger))
    } else {
        None
    };
    let mut cover = el().size(width, width / COVER_RATIO).radius(10.0).child(art);
    if selected {
        cover = cover.outline(3.0, 2.0, k.c.border_focus);
    }
    if let Some(badge) = status {
        cover = cover.child(el().pin(Some(8.0), Some(8.0), None, None).child(badge.build(k)));
    }
    if !running {
        cover = cover.child(play_button(game, k));
    }
    let (select, launch) = (game.slug.clone(), game.slug.clone());
    col()
        .key(format!("game-{}", game.slug))
        .role("option")
        .label(&game.name)
        .a11y_selected(selected)
        .w(width)
        .gap(8.0)
        .hover_group()
        .on_press(move |s: &mut State| s.select_slug(&select))
        .on_double_press(move |s: &mut State| s.launch(&launch))
        .child(cover)
        .child(
            text(&game.name)
                .w_full()
                .truncate()
                .align(Align::Center)
                .font(if selected { k.ty.ui_medium } else { k.ty.ui })
                .color(if selected { k.c.text_base } else { k.c.text_muted }),
        )
}

/// Appears while the pointer is over the cover.
fn play_button(game: &Game, k: &Kit) -> El {
    let slug = game.slug.clone();
    el().pin(None, None, Some(10.0), Some(10.0))
        .key("play")
        .role("button")
        .label(format!("Play {}", game.name))
        .size(40.0, 40.0)
        .radius(20.0)
        .center()
        .fill(Color::BLACK.alpha(0.72))
        .hover_fill(Color::BLACK)
        .group_opacity(0.0, 1.0)
        .press_scale(0.94)
        .on_press(move |s: &mut State| {
            s.select_slug(&slug);
            s.launch(&slug);
        })
        .child(icon(k.glyph.triangle_right, 20.0).color(Color::WHITE))
}

/// Stands in for missing art: the game's initials and name on a colour of its own.
fn placeholder(game: &Game, width: f32, art: El) -> El {
    // FNV-1a, so a game keeps its colour between runs.
    let hash = game.slug.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    let hue = (hash % 360) as f32;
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
        return message(k, None, "No games yet", "Add some with “wingame scan” or “wingame add” in a terminal.", None);
    }
    if s.search.text.trim().is_empty() {
        let hint = format!("The rest are in the {HIDDEN_CATEGORY} category, which is hidden.");
        return message(k, None, "No games to show", &hint, None);
    }
    let clear = Button::new("Clear search").on_press(|s: &mut State, tx: &mut Tx| s.clear_search(tx)).build(k);
    let hint = match &s.category {
        Category::All => "",
        _ => "Only the selected category was searched.",
    };
    message(k, None, &format!("No games match “{}”", s.search.text.trim()), hint, Some(clear))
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
    s.notices.iter().fold(ToastRegion::new(), |region, n| region.toast(notice(n, k))).build(k)
}

fn notice(n: &Notice, k: &Kit) -> El {
    let (log, close) = (n.slug.clone(), n.slug.clone());
    let mut toast = Toast::new(format!("notice-{}", n.slug), &n.title)
        .wrap_title(true)
        .on_close(move |s: &mut State| s.dismiss(&close));
    if !n.detail.is_empty() {
        toast = toast.description(&n.detail);
    }
    if n.failed {
        toast = toast.lead(icon(k.glyph.circle_x, 18.0).color(k.c.danger.icon));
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
    if let Some(path) = log.path.clone() {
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
        .width((width - 48.0).min(900.0))
        .height(height)
        .child(lines)
        .footer(buttons.child(close))
        .on_close(|s: &mut State| s.log = None)
        .build(k, layer);
}
