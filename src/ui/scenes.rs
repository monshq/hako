//! States for headless snapshots (`--scene NAME`). They load whatever library the environment
//! points at, so run them on `fixtures/` (see the README) to keep real games out of pictures.

use super::{Load, Models, ProtonUpdate, Notice, Popup, State};
use crate::alas::Doing;
use crate::discover::Model;
use crate::filter::Category;
use crate::library;
use crate::playtime::Records;
use crate::add::Proposal;
use crate::proton::Step;
use crate::settings::{Agent, Dirs, GameFolder, Llm};
use crate::uninstall::{Place, Plan};
use crate::waydroid::Status;

type Scene = (&'static str, fn(&mut State));

pub(super) const SCENES: &[Scene] = &[
    ("grid", load),
    ("all", |s| {
        s.category = Category::All;
        load(s);
    }),
    ("search", |s| search(s, "harbor")),
    ("launcher", |s| {
        s.popup = Some(Popup::default());
        load(s);
    }),
    ("no-results", |s| search(s, "zzzz")),
    ("running", |s| {
        load(s);
        s.running.extend(s.visible.iter().take(2).map(|&i| s.library.games[i].slug.clone()));
        s.track_activity(&s.running.clone());
        for activity in s.activity.values_mut() {
            activity.ready = Some(-10.0); // Long enough ago for the glow to be all there.
        }
    }),
    // Launched at 0 s and on screen at 2.5 s, to watch the whole sequence.
    ("launching", |s| {
        load(s);
        s.launched.extend(s.selected_game().map(|g| g.slug.clone()));
        s.track_activity(&Default::default());
        for activity in s.activity.values_mut() {
            activity.ready = Some(2.5);
        }
    }),
    // Two thirds into a start of the usual length.
    ("starting", |s| {
        load(s);
        s.launched.extend(s.selected_game().map(|g| g.slug.clone()));
        s.track_activity(&Default::default());
        for activity in s.activity.values_mut() {
            (activity.started, activity.expected) = (Some(-20.0), Some(30.0));
        }
    }),
    ("first-start", |s| {
        load(s);
        s.launched.extend(s.selected_game().map(|g| g.slug.clone()));
        s.track_activity(&Default::default());
        for activity in s.activity.values_mut() {
            activity.started = Some(-9.6);
        }
    }),
    ("android", |s| {
        load(s);
        android(s);
    }),
    ("android-stopped", |s| {
        load(s);
        android(s);
        (s.waydroid, s.running) = (None, Default::default());
        s.activity.clear();
        s.alas.values_mut().for_each(|doing| *doing = Doing::NeedsYou { since: "08:05".into() });
    }),
    ("failed", failed),
    ("failed-log", |s| {
        failed(s);
        s.log = Some(super::LogWindow {
            title: format!("{} log", s.library.games[s.visible[0]].name),
            slug: None,
            path: Some("/tmp/example.log".into()),
            live: false,
        });
        s.log_text = rune_kit::AnsiLog::parse(&SAMPLE_LOG.repeat(8));
    }),
    ("settings", |s| {
        load(s);
        s.settings.llm = Some(Llm { program: Agent::Opencode, model: "local/example".into() });
        let model = |id: &str| Model { id: id.into(), name: id.into() };
        let list = ["local/example", "local/other", "else/large"].map(model).into();
        s.models.insert(Agent::Opencode, Models { list, ..Models::default() });
        s.settings.game_folders = vec![GameFolder { path: "/games".into(), category: Some("Puzzle".into()) }];
        s.open_settings();
    }),
    ("game", |s| {
        load(s);
        if let Some(slug) = s.selected_game().map(|g| g.slug.clone()) {
            s.open_game(&slug);
        }
    }),
    ("uninstall", |s| {
        load(s);
        let Some(slug) = s.selected_game().map(|g| g.slug.clone()) else { return };
        s.open_uninstall(&slug);
        let place = |dir: &str, size| Place { dir: dir.into(), size };
        let plan = Plan {
            files: Ok(place("/games/Ashen Orchard/Season 1/ashen-orchard-1.2-pc", 14_000_000_000)),
            around: Some(place("/games/Ashen Orchard", 21_000_000_000)),
            prefix: Some(place("/prefixes/ashen-orchard", 310_000_000)),
        };
        s.planned(&slug, Ok(plan));
    }),
    ("proton", |s| {
        load(s);
        s.open_settings();
        s.settings.game_folders = vec![GameFolder { path: "/games".into(), category: None }];
        s.tell("news", "Something else happened".into());
        s.proton = ProtonUpdate::Installing("GE-Proton99-1".into(), Step::Downloading { done: 182_000_000, size: 512_000_000 });
        s.jobs.insert("Looking for new games".into());
    }),
    ("review", |s| {
        load(s);
        let game = |name: &str, saves: &str, doubt: &str| Proposal {
            exe: format!("/games/{name}/{name}.exe").into(),
            name: name.into(),
            category: "Puzzle".into(),
            saves: saves.into(),
            doubt: doubt.into(),
            ..Proposal::default()
        };
        let games = vec![
            game("Moss & Mortar: Season 1", r"%LOCALLOW%\Moss Works\Moss & Mortar", ""),
            game("Moss & Mortar: Season 2", "", ""),
            game("Level Editor", "", "a tool, not a game"),
        ];
        s.found(games, &[], Some("opencode isn't installed".into()));
        s.offer_found();
    }),
    ("adding", |s| {
        load(s);
        s.settings.llm = Some(Llm { program: Agent::Opencode, model: "local/example".into() });
        s.ask_about("/games".into(), true);
    }),
    ("menu", |s| {
        load(s);
        s.menu = s.selected_game().map(|g| (g.slug.clone(), rune::PointerPress { x: 120.0, y: 220.0 }));
    }),
    ("load-failed", |s| {
        s.frozen = true;
        s.load = Load::Failed("~/.config/wingame: No such file or directory".into());
    }),
];

const SAMPLE_LOG: &str = "\
== 2026-01-01T20:15:00+01:00 Example via GE-Proton10-1
INFO: umu-launcher version 1.2.9
\u{1b}[33mwarn:\u{1b}[0m  DXVK: No adapters found
err:module:import_dll Library d3dx9_43.dll not found
\u{1b}[31mwine: failed to open \"Example.exe\": c0000135\u{1b}[0m
";

fn load(s: &mut State) {
    s.frozen = true;
    s.images = Some(rune::ImageCache::new(std::sync::Arc::new(|| {})));
    let dirs = Dirs::from_env();
    s.played = Records::new(&dirs.data).totals();
    s.settings = dirs.settings();
    match library::load(&dirs.paths) {
        Ok(library) => {
            // The made-up games have no folders to measure.
            let size = |slug: &String| slug.bytes().fold(7_u64, |h, b| h * 31 % 90_000_049 + u64::from(b)) * 900;
            s.sizes = library.games.iter().map(|g| (g.slug.clone(), size(&g.slug))).collect();
            // All times there are, and every digit; the first game and a few others have none.
            let times = [8.7, 24.0, 3.2, 95.0, 6.1, 45.0, 130.0];
            s.starts = library.games.iter().skip(1).step_by(2).map(|g| g.slug.clone()).zip(times).collect();
            s.set_library(library);
        }
        Err(e) => s.load = Load::Failed(e.to_string()),
    }
    for (_, image) in s.covers.values() {
        image.wait().ok(); // Snapshots can't wait for the decoder.
    }
}

/// Makes two of the games Android ones, one of them with an ALAS, and shows their category.
pub(super) fn android(s: &mut State) {
    let mut library = s.library.clone();
    for game in library.games.iter_mut().filter(|g| ["harbor-lights", "kitefall"].contains(&g.slug.as_str())) {
        (game.android, game.categories) = (format!("com.example.{}", game.slug), vec!["Android".into()]);
    }
    s.category = Category::Named("Android".into());
    s.set_library(library);
    s.waydroid = Some(Status { paused: false, minutes: 192, memory: Some(2_910_000_000), cpu: Some(64) });
    s.alas.insert("harbor-lights".into(), Doing::Waiting { task: "Research".into(), until: "12:16".into() });
    s.running.insert("harbor-lights".into());
    s.track_activity(&s.running.clone());
    for (_, image) in s.covers.values() {
        image.wait().ok();
    }
}

fn search(s: &mut State, query: &str) {
    s.search.insert(query);
    load(s);
}

fn failed(s: &mut State) {
    load(s);
    let Some(game) = s.selected_game() else { return };
    s.notices.push(Notice {
        slug: game.slug.clone(),
        title: format!("{} failed to start", game.name),
        detail: "wingame: no GE-Proton in ~/.local/share/Steam/compatibilitytools.d".into(),
        failed: true,
        until: None,
    });
}
