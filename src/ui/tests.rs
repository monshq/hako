//! Drives the whole app headless on `fixtures/`, with the fake wingame there.

use std::path::Path;
use std::time::{Duration, Instant};

use rune::{Env, Mods, Runtime};

use super::*;
use crate::library::Paths;
use crate::settings::{Dirs, GameFolder};

/// What a window runs on: the made-up library, with a data folder of its own.
fn parts() -> (Launcher, Runner, tempfile::TempDir) {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths { configs: fixtures.join("config/wingame"), cache: fixtures.join("cache/wingame") };
    let runner = Runner::new(fixtures.join("bin/wingame").into(), paths.clone(), dir.path().join("launch"));
    let records = fixtures.join("data/hako/playtime/sessions.jsonl");
    std::fs::create_dir_all(dir.path().join("data/playtime")).unwrap();
    std::fs::copy(records, dir.path().join("data/playtime/sessions.jsonl")).unwrap();
    let dirs = Dirs { paths, data: dir.path().join("data"), config: dir.path().join("config") };
    let protons = dir.path().join("protons");
    let launcher = Launcher { dirs, settings: Settings::default(), protons, cards: vec!["nvidia", "amd"], online: false, waydroid: crate::waydroid::testing::fake(dir.path()) };
    (launcher, runner, dir)
}

struct Window {
    rt: Runtime<State>,
    _dir: tempfile::TempDir,
}

impl Window {
    fn open() -> Window {
        let (launcher, runner, dir) = parts();
        let mut window =
            Window { rt: app(launcher, runner).headless_runtime((1180.0, 800.0), Env::new(true, 1.0)), _dir: dir };
        window.until(|s| s.load == Load::Ready && !s.played.is_empty());
        window
    }

    fn until(&mut self, done: impl Fn(&State) -> bool) {
        let start = Instant::now();
        while !done(&self.rt.state) {
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            std::thread::sleep(Duration::from_millis(5));
            self.rt.frame(1.0 / 60.0);
        }
        self.rt.frame(1.0 / 60.0);
    }

    fn key(&mut self, key: Key) {
        self.rt.key(KeyEvent::from(key));
        self.rt.frame(1.0 / 60.0);
    }

    fn type_text(&mut self, text: &str) {
        text.chars().for_each(|c| self.key(Key::Text(c.to_string())));
    }

    fn selected(&self) -> &str {
        self.rt.state.selected_game().map_or("", |g| &g.slug)
    }
}

/// A look at what runs that found one game.
fn seen(slug: &str, seen: Seen) -> BTreeMap<String, Seen> {
    [(slug.to_owned(), seen)].into()
}

#[test]
fn covers_appear_once_decoded_without_any_input() {
    let mut w = Window::open();
    // `cover-` elements exist only in a view built after the picture was ready.
    let start = Instant::now();
    while w.rt.find("cover-ashen-orchard").is_none() {
        assert!(start.elapsed() < Duration::from_secs(5), "the view never showed the decoded cover");
        std::thread::sleep(Duration::from_millis(5));
        w.rt.frame(1.0 / 60.0);
    }
}

#[test]
fn typing_searches_at_once_and_escape_clears() {
    let mut w = Window::open();
    assert_eq!(w.rt.state.visible.len(), 23);
    w.type_text("harbor");
    assert_eq!(w.rt.state.visible.len(), 2);
    assert_eq!(w.selected(), "harbor-lights");
    w.key(Key::Escape);
    assert_eq!((w.rt.state.search.text.as_str(), w.rt.state.visible.len()), ("", 23));
}

#[test]
fn arrows_move_by_cell_and_row_and_stop_at_the_ends() {
    let mut w = Window::open();
    let columns = w.rt.state.columns.get();
    assert_eq!(columns, 6);
    w.key(Key::Left);
    w.key(Key::Up);
    assert_eq!(w.rt.state.selected, 0);
    w.key(Key::Right);
    w.key(Key::Down);
    assert_eq!(w.rt.state.selected, columns + 1);
    w.key(Key::Up);
    assert_eq!(w.rt.state.selected, 1);
    w.key(Key::End);
    assert_eq!(w.rt.state.selected, 22);
    w.key(Key::Down);
    w.key(Key::Right);
    assert_eq!(w.rt.state.selected, 22);
    // 23 games leave 5 in the last row; from above its empty end, Down lands on the last game.
    w.rt.state.selected = 17;
    w.key(Key::Down);
    assert_eq!(w.rt.state.selected, 22);
    for _ in 0..120 {
        w.rt.frame(1.0 / 60.0);
    }
    let (_, y) = w.rt.find(&format!("game-{}", w.selected())).expect("the selection scrolled into view");
    assert!((0.0..800.0).contains(&y), "{y}");
}

#[test]
fn other_categories_take_a_deliberate_step() {
    let mut w = Window::open();
    w.type_text("harbor after");
    assert!(w.rt.state.visible.is_empty());
    let tab = |shift| KeyEvent { key: Key::Tab, mods: Mods { ctrl: true, shift, ..Mods::default() } };
    w.rt.key(tab(false));
    w.rt.frame(1.0 / 60.0);
    assert_eq!((w.rt.state.category.label(), w.selected()), ("Horror", "harbor-after-dark"));
    w.rt.key(tab(true));
    w.rt.frame(1.0 / 60.0);
    w.rt.key(tab(true));
    w.rt.frame(1.0 / 60.0);
    assert_eq!((w.rt.state.category.label(), w.selected()), ("All", "harbor-after-dark"), "wraps around");
}

#[test]
fn a_failed_launch_shows_a_notice_and_its_log() {
    let mut w = Window::open();
    w.type_text("broken compass");
    w.key(Key::Enter);
    w.until(|s| !s.notices.is_empty());
    let s = &w.rt.state;
    assert_eq!(s.notices[0].title, "Broken Compass failed to start");
    assert!(s.notices[0].failed && s.has_failed("broken-compass") && !s.is_running("broken-compass"));
    w.rt.key(KeyEvent { key: Key::Command('l'), mods: Mods { cmd: true, ctrl: true, ..Mods::default() } });
    w.rt.frame(1.0 / 60.0);
    assert!(w.rt.state.log_text.plain_text().contains("no GE-Proton"));
    w.key(Key::Escape);
    assert!(w.rt.state.log.is_none(), "Escape closes the log");
    assert_eq!(w.rt.state.search.text, "broken compass", "and leaves the search alone");
}

#[test]
fn the_selection_follows_a_moving_pointer_but_not_a_resting_one() {
    let mut w = Window::open();
    let (x, y) = w.rt.find("game-cinder-salt").unwrap();
    w.rt.pointer_move(x, y);
    w.rt.frame(1.0 / 60.0);
    assert_eq!(w.selected(), "cinder-salt");
    // Another cover lands under the pointer, which didn't move.
    w.type_text("k");
    w.until(|s| s.now > s.moved + 1.0);
    assert_eq!(w.rt.state.selected, 0, "the best match stays selected");
    w.key(Key::Right);
    assert_eq!(w.rt.state.selected, 1);
    w.key(Key::Escape);
    w.until(|s| s.now > s.moved + 1.0);
    assert_eq!(w.rt.state.selected, 0);
    w.rt.pointer_move(x + 3.0, y);
    w.rt.frame(1.0 / 60.0);
    assert_eq!(w.selected(), "cinder-salt");
}

#[test]
fn one_click_does_nothing_and_a_double_click_launches() {
    let mut w = Window::open();
    let (x, y) = w.rt.find("game-cinder-salt").unwrap();
    let click = |w: &mut Window| {
        w.rt.pointer_down(x, y);
        w.rt.pointer_up(x, y);
        w.rt.frame(1.0 / 60.0);
    };
    w.rt.pointer_move(x, y);
    // Nothing is really launched here: the notice about it already running stands in for that.
    w.rt.state.backend = None;
    w.rt.state.phases.insert("cinder-salt".into(), Phase::Running { started: None, ready: 0.0 });
    click(&mut w);
    assert!(w.rt.state.notices.is_empty());
    click(&mut w);
    assert_eq!(w.rt.state.notices[0].title, "Cinder & Salt is already running");
    w.type_text("k");
    assert_eq!(w.rt.state.search.text, "k", "the search keeps the focus");
}

#[test]
fn a_running_game_is_seen_and_outlives_the_window() {
    let mut w = Window::open();
    w.type_text("kitefall");
    w.key(Key::Enter);
    assert!(w.rt.state.is_running("kitefall"), "shown as running from the first moment");
    assert!(w.rt.state.is_starting("kitefall"));
    let pid = |_: &State| pid_of(r"S:\games\Kitefall\Game.exe");
    w.until(|s| pid(s).is_some());
    let pid = pid(&w.rt.state).unwrap();
    // A process of its own session gets no Ctrl+C or hangup meant for this one.
    let session = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let session = session.rsplit(')').next().unwrap().split_whitespace().nth(3).unwrap().to_owned();
    assert_eq!(session, pid);
    drop(w);

    let mut reopened = Window::open();
    reopened.until(|s| s.is_running("kitefall"));
    std::process::Command::new("kill").arg(&pid).status().unwrap();
    let phase = &reopened.rt.state.phases["kitefall"];
    assert!(matches!(phase, Phase::Running { started: None, .. }), "no launch animation for it: {phase:?}");
    reopened.until(|s| !s.is_running("kitefall"));
}

fn pid_of(program: &str) -> Option<String> {
    std::fs::read_dir("/proc").unwrap().flatten().find_map(|dir| {
        let cmdline = std::fs::read(dir.path().join("cmdline")).ok()?;
        cmdline.starts_with(format!("{program}\0").as_bytes()).then(|| dir.file_name().into_string().unwrap())
    })
}

#[test]
fn the_backdrop_waits_for_the_selection_to_rest() {
    let mut w = Window::open();
    w.until(|s| s.decoding.is_empty() && s.backdrop.as_ref().is_some_and(|(slug, _)| slug == "ashen-orchard"));
    w.key(Key::Right);
    w.key(Key::Right);
    assert_eq!(w.rt.state.backdrop.as_ref().unwrap().0, "ashen-orchard", "still moving");
    w.until(|s| s.backdrop.as_ref().is_some_and(|(slug, _)| slug == "cinder-salt"));
}

#[test]
fn sorting_by_playtime_is_remembered_and_gives_way_to_a_search() {
    let mut w = Window::open();
    let top = |w: &Window, n: usize| -> Vec<String> {
        w.rt.state.visible.iter().take(n).map(|&i| w.rt.state.library.games[i].slug.clone()).collect()
    };
    w.rt.update(|s, tx| s.sort_by(Sort::MostPlayed, tx));
    w.rt.frame(1.0 / 60.0);
    assert_eq!(top(&w, 2), ["wintermark", "dustwake"]);
    w.rt.update(|s, tx| s.sort_by(Sort::Recent, tx));
    w.rt.frame(1.0 / 60.0);
    assert_eq!(top(&w, 3), ["dustwake", "wintermark", "ashen-orchard"], "the rest keeps its order");
    let dirs = w.rt.state.backend.as_ref().unwrap().launcher().dirs.clone();
    assert_eq!(dirs.settings().sort, Sort::Recent);
    w.type_text("harbor");
    assert_eq!(top(&w, 2), ["harbor-lights", "iron-harbor-2"]);
}

#[test]
fn sorting_by_size_puts_the_largest_first_and_unknown_ones_last() {
    let mut w = Window::open();
    w.rt.update(|s, tx| {
        s.sort_by(Sort::Size, tx);
        s.handle(Event::Sized([("kitefall".to_owned(), 5_000_000_000), ("rookwood".into(), 70_000_000_000)].into()));
    });
    w.rt.frame(1.0 / 60.0);
    let s = &w.rt.state;
    let top: Vec<&str> = s.visible.iter().take(3).map(|&i| s.library.games[i].slug.as_str()).collect();
    assert_eq!(top, ["rookwood", "kitefall", "ashen-orchard"]);
    assert_eq!(w.selected(), "ashen-orchard", "the selection stays with its game");
}

#[test]
fn games_show_up_in_order_at_once() {
    let (launcher, runner, dir) = parts();
    std::fs::write(dir.path().join("data/sizes.json"), r#"{"kitefall": 5}"#).unwrap();
    let backend = Backend::start(launcher, runner, std::sync::Arc::new(|| {}));
    let mut known = (false, false);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        match backend.next_event() {
            Some(Event::Played(played)) => known.0 = !played.is_empty(),
            Some(Event::Sized(sizes)) => known.1 = sizes.get("kitefall") == Some(&5),
            Some(Event::Loaded(_)) => break,
            _ => std::thread::sleep(Duration::from_millis(1)),
        }
    }
    assert_eq!(known, (true, true), "what they're sorted by comes before the games");
}

#[test]
fn a_new_folder_takes_a_category_and_shows_its_games_before_adding_any() {
    let mut w = Window::open();
    let games = w._dir.path().join("games");
    std::fs::create_dir_all(games.join("Brand New v1")).unwrap();
    std::fs::write(games.join("Brand New v1/new.exe"), "").unwrap();
    w.rt.update(|s, _| s.ask_about(games.clone(), true));
    w.rt.frame(1.0 / 60.0);
    let ask = |w: &mut Window, category: &str| {
        w.rt.update(|s, _| {
            s.set_new_category(category);
            s.look_in_added();
        });
        w.rt.frame(1.0 / 60.0);
        w.until(|s| s.jobs.is_empty() && (s.panel.is_some() || !s.notices.is_empty()));
    };
    ask(&mut w, " Puzzle ");
    let s = &w.rt.state;
    assert_eq!(s.settings.game_folders, [GameFolder { path: games.clone(), category: Some("Puzzle".into()) }]);
    let Some(Panel::Review(review)) = &s.panel else { panic!("nothing to look over") };
    assert_eq!(review.summary(), [("Brand New v1", "Puzzle", true)]);
    assert_eq!(s.library.games.len(), 30, "nothing is added yet");
    w.key(Key::Escape);
    assert!(w.rt.state.panel.is_none());
    std::fs::remove_dir_all(games.join("Brand New v1")).unwrap();
    w.rt.update(|s, _| s.ask_about(games.clone(), true));
    ask(&mut w, "");
    assert_eq!(w.rt.state.notices[0].title, "No new games");
    assert_eq!(w.rt.state.settings.game_folders, [GameFolder { path: games, category: None }], "once, as said last");
}

#[test]
fn models_are_listed_for_the_chosen_program_and_picked_from_the_settings() {
    let mut w = Window::open();
    let model = |id: &str| Model { id: id.into(), name: format!("The {id}") };
    w.rt.update(|s, _| {
        s.settings.llm = Some(crate::settings::Llm { program: Agent::Codex, model: String::new() });
        // As if listed already, so that nothing is run here.
        s.models.insert(Agent::Codex, Models { list: vec![model("small"), model("large")], ..Models::default() });
        s.open_settings();
    });
    for _ in 0..30 {
        w.rt.frame(1.0 / 60.0);
    }
    w.rt.update(|_, tx| tx.scroll_into_view("refresh-models"));
    for _ in 0..90 {
        w.rt.frame(1.0 / 60.0);
    }
    w.rt.update(|s, _| {
        s.handle(Event::Models { agent: Agent::Codex, models: Err("offline".into()) });
    });
    let models = &w.rt.state.models[&Agent::Codex];
    assert!(models.list.len() == 2 && models.trouble.is_some(), "a failed refresh keeps the list");
    for _ in 0..30 {
        w.rt.frame(1.0 / 60.0);
    }
    let (x, y) = w.rt.find("models-trigger").expect("the selector is there");
    w.rt.pointer_move(x, y);
    w.rt.pointer_down(x, y);
    w.rt.pointer_up(x, y);
    for _ in 0..30 {
        w.rt.frame(1.0 / 60.0);
    }
    w.type_text("large");
    w.key(Key::Enter);
    assert_eq!(w.rt.state.settings.llm.as_ref().unwrap().model, "large");
    let saved = w.rt.state.backend.as_ref().unwrap().launcher().dirs.settings();
    assert_eq!(saved.llm.unwrap().model, "large");
    assert!(w.rt.state.panel.is_some() && w.rt.state.search.text.is_empty(), "only the list closes");
}

#[test]
fn new_games_come_up_in_place_of_the_settings_but_interrupt_nothing_else() {
    let mut w = Window::open();
    let found = || {
        let game = crate::add::Proposal { name: "New".into(), ..Default::default() };
        Event::Found { games: vec![game], without: vec![], trouble: None }
    };
    w.rt.update(|s, _| {
        s.open_settings();
        s.handle(found());
    });
    w.until(|s| matches!(s.panel, Some(Panel::Review(_))));
    w.rt.update(|s, _| {
        s.open_game("kitefall");
        s.handle(found());
    });
    for _ in 0..10 {
        w.rt.frame(1.0 / 60.0);
    }
    assert!(matches!(w.rt.state.panel, Some(Panel::Game(_))), "something may be half typed there");
    w.key(Key::Escape);
    w.until(|s| matches!(s.panel, Some(Panel::Review(_))));
}

#[test]
fn a_picked_folder_waits_for_the_dialog_that_came_up_meanwhile() {
    let mut w = Window::open();
    let found = |name: &str| {
        let game = crate::add::Proposal { name: name.into(), ..Default::default() };
        Event::Found { games: vec![game], without: vec![], trouble: None }
    };
    let shown = |w: &Window| match &w.rt.state.panel {
        Some(Panel::Review(review)) => review.summary()[0].0.to_owned(),
        Some(Panel::Adding(_)) => "a folder".to_owned(),
        _ => "nothing".to_owned(),
    };
    w.rt.update(|s, _| {
        s.handle(found("First"));
    });
    w.until(|s| s.panel.is_some());
    w.rt.update(|s, _| {
        s.ask_about("/games".into(), true);
        s.handle(found("Second"));
    });
    for next in ["First", "a folder", "Second", "nothing"] {
        w.rt.frame(1.0 / 60.0);
        assert_eq!(shown(&w), next);
        w.key(Key::Escape);
    }
}

#[test]
fn searches_wait_for_each_other() {
    let mut w = Window::open();
    let games = w._dir.path().join("games");
    let place = |name: &str| {
        std::fs::create_dir_all(games.join(name)).unwrap();
        std::fs::write(games.join(name).join("new.exe"), "").unwrap();
        vec![backend::Place::Game(games.join(name), "Puzzle".into())]
    };
    let (first, second) = (place("Brand New"), place("Newer Still"));
    w.rt.update(|s, _| {
        s.look(first.clone(), false);
        s.look(second.clone(), false);
        s.look(second, false);
        s.look(first, false);
        assert_eq!(s.searches.len(), 2, "the same one isn't done twice");
    });
    for name in ["Brand New", "Newer Still"] {
        w.until(|s| s.panel.is_some());
        let Some(Panel::Review(review)) = &w.rt.state.panel else { panic!("nothing to look over") };
        assert_eq!(review.summary(), [(name, "Puzzle", true)]);
        w.key(Key::Escape);
    }
    assert!(w.rt.state.searches.is_empty() && w.rt.state.jobs.is_empty() && w.rt.state.waiting.is_empty());
}

#[test]
fn notices_can_be_closed_above_an_open_dialog() {
    let mut w = Window::open();
    w.rt.update(|s, _| {
        s.open_settings();
        s.tell("news", "Something happened".into());
    });
    for _ in 0..60 {
        w.rt.frame(1.0 / 60.0);
    }
    let notice = |e: &rune::ElementInfo| e.key.as_deref().is_some_and(|k| k.contains("notice-news"));
    let close = w.rt.elements().into_iter().find(notice).unwrap();
    // The close button is in the top right corner.
    let [x, y, width, _] = close.rect;
    let (x, y) = (x + width - 20.0, y + 20.0);
    w.rt.pointer_move(x, y);
    w.rt.pointer_down(x, y);
    w.rt.pointer_up(x, y);
    w.rt.frame(1.0 / 60.0);
    assert!(w.rt.state.notices.is_empty(), "the notice is gone");
    assert!(w.rt.state.panel.is_some(), "and the dialog stays");
}

#[test]
fn installing_proton_shows_in_the_settings_and_else_as_a_notice() {
    let mut w = Window::open();
    w.rt.update(|s, _| {
        s.open_settings();
        s.handle(Event::Proton { name: "GE-Proton9-1".into(), step: Step::Checking });
    });
    w.rt.frame(1.0 / 60.0);
    assert!(w.rt.find("update-proton").is_none(), "nothing to press while it works");
    w.rt.update(|s, _| {
        s.open_settings();
        assert!(s.proton.runs(), "opening them again keeps showing it");
        s.handle(Event::ProtonDone(Ok("done".into())));
    });
    assert!(w.rt.state.notices.is_empty());
    w.key(Key::Escape);
    w.rt.update(|s, _| {
        s.handle(Event::ProtonDone(Err("no luck".into())));
    });
    assert!(w.rt.state.notices[0].failed);
}

#[test]
fn uninstalling_asks_first() {
    let mut w = Window::open();
    w.rt.update(|s, _| s.open_uninstall("kitefall"));
    w.until(|s| matches!(&s.panel, Some(Panel::Uninstall(u)) if u.is_planned()));
    w.key(Key::Escape);
    assert!(w.rt.state.panel.is_none() && w.rt.state.library.get("kitefall").is_some());
}

#[test]
fn a_right_click_opens_a_menu_that_keeps_keys_to_itself() {
    let mut w = Window::open();
    let (x, y) = w.rt.find("game-cinder-salt").unwrap();
    let right_click = |w: &mut Window| {
        w.rt.pointer_move(x, y);
        w.rt.secondary_down(x, y);
        w.rt.secondary_up(x, y);
        for _ in 0..5 {
            w.rt.frame(1.0 / 60.0);
        }
    };
    right_click(&mut w);
    assert_eq!((w.rt.state.menu.as_ref().unwrap().0.as_str(), w.selected()), ("cinder-salt", "cinder-salt"));
    w.key(Key::Down);
    assert_eq!(w.selected(), "cinder-salt", "arrows move in the menu");
    w.key(Key::Escape);
    assert!(w.rt.state.menu.is_none());
    w.type_text("k");
    assert_eq!(w.rt.state.search.text, "k", "typing searches again");
    w.key(Key::Escape);
    for _ in 0..60 {
        w.rt.frame(1.0 / 60.0);
    }
    right_click(&mut w);
    // The game's folder is made up, so showing it explains that.
    w.key(Key::Down);
    w.key(Key::Down);
    w.key(Key::Enter);
    assert!(w.rt.state.menu.is_none());
    assert!(w.rt.state.notices[0].detail.contains("/games/Cinder & Salt isn't there"), "{}", w.rt.state.notices[0].detail);
}

#[test]
fn the_game_page_opens_by_key_and_keeps_typing_to_itself() {
    let mut w = Window::open();
    w.rt.key(KeyEvent { key: Key::Command('e'), mods: Mods { cmd: true, ctrl: true, ..Mods::default() } });
    w.rt.frame(1.0 / 60.0);
    assert!(matches!(w.rt.state.panel, Some(Panel::Game(_))));
    w.type_text("x");
    w.key(Key::Right);
    assert_eq!((w.rt.state.search.text.as_str(), w.rt.state.selected), ("", 0));
    w.key(Key::Escape);
    assert!(w.rt.state.panel.is_none());
    w.type_text("k");
    assert_eq!(w.rt.state.search.text, "k", "and typing searches again");
}

#[test]
fn news_about_jobs_comes_and_goes_but_failures_stay() {
    let mut w = Window::open();
    w.rt.update(|s, _| {
        s.job("Good", |_| Ok("All good".into()));
        s.job("Quiet", |_| Ok(String::new()));
        s.job("Bad", |_| Err("no luck".into()));
    });
    w.rt.frame(1.0 / 60.0);
    w.until(|s| s.jobs.is_empty());
    let titles = |s: &State| s.notices.iter().map(|n| n.title.clone()).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(titles(&w.rt.state), ["All good".to_owned(), "Bad failed".into()].into());
    for _ in 0..500 {
        w.rt.frame(1.0 / 60.0);
    }
    assert_eq!(titles(&w.rt.state), ["Bad failed".to_owned()].into());
}

#[test]
fn effects_keep_the_time_of_launches_however_long_the_window_rested() {
    let mut w = Window::open();
    // A game that no other test really starts, since those are seen here too.
    w.rt.frame_after_gap(600.0);
    w.rt.frame(1.0 / 60.0);
    w.rt.update(|s, _| {
        s.looked(&seen("rookwood", Seen::Ready));
    });
    w.rt.frame(1.0 / 60.0);
    let ready = w.rt.state.phases["rookwood"].ready().unwrap() as f32;
    let since = effects::clock(&w.rt) - ready;
    assert!((0.0..1.0).contains(&since), "{since}");
}

#[test]
fn a_panel_goes_away_with_its_game() {
    let mut w = Window::open();
    let all = w.rt.state.library.clone();
    let without = |slug: &str| {
        let mut library = all.clone();
        library.games.retain(|g| g.slug != slug);
        Event::Loaded(Ok(library))
    };
    for open in [|s: &mut State| s.open_game("kitefall"), |s: &mut State| s.open_uninstall("kitefall")] {
        w.rt.update(|s, _| {
            s.handle(Event::Loaded(Ok(all.clone())));
            open(s);
            s.handle(without("rookwood"));
        });
        w.rt.frame(1.0 / 60.0);
        assert!(w.rt.state.panel.is_some(), "another game's going is no reason");
        w.rt.update(|s, _| {
            s.handle(without("kitefall"));
        });
        w.rt.frame(1.0 / 60.0);
        assert!(w.rt.state.panel.is_none());
        w.key(Key::Right);
        assert_eq!(w.rt.state.selected, 1, "the grid has its keys back");
        w.key(Key::Left);
    }
}

#[test]
fn an_open_log_ends_with_the_games_last_words() {
    let mut w = Window::open();
    let file = w._dir.path().join("launch/rookwood.launch");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "started\n").unwrap();
    w.rt.update(|s, _| {
        s.starts("rookwood");
        s.open_log("rookwood");
    });
    w.rt.frame(1.0 / 60.0);
    std::fs::write(&file, "started\nout of memory\n").unwrap();
    w.rt.update(|s, _| {
        s.handle(Event::Exited { slug: "rookwood".into(), exit: Exit::Closed, seen: None });
    });
    w.rt.frame(1.0 / 60.0);
    assert!(w.rt.state.log_text.plain_text().contains("out of memory"));
}

#[test]
fn games_are_stopped_apart_from_each_other() {
    let mut w = Window::open();
    w.rt.update(|s, _| {
        s.stop("rookwood");
        s.stop("rookwood");
        s.stop("wintermark");
        assert_eq!(s.jobs.len(), 2, "{:?}", s.jobs);
    });
    // Neither runs, so each has something to say.
    w.until(|s| s.jobs.is_empty());
    assert_eq!(w.rt.state.notices.len(), 2);
}

#[test]
fn quick_changes_to_a_game_are_all_made() {
    let (mut launcher, runner, dir) = parts();
    let configs = dir.path().join("configs");
    std::fs::create_dir_all(&configs).unwrap();
    std::fs::write(configs.join("moss.conf"), "NAME=Moss\nEXE=/g/Moss.exe\n").unwrap();
    launcher.dirs.paths.configs = configs.clone();
    launcher.dirs.paths.cache = dir.path().join("cache");
    let mut w = Window { rt: app(launcher, runner).headless_runtime((1180.0, 800.0), Env::new(true, 1.0)), _dir: dir };
    w.until(|s| s.library.get("moss").is_some());
    w.rt.update(|s, _| {
        s.change_game("moss".into(), Change { appid: Some("42".into()), ..Change::default() });
        s.change_game("moss".into(), Change { appid: Some("none".into()), ..Change::default() });
        s.change_game("moss".into(), Change { gpu: Some("amd".into()), ..Change::default() });
    });
    w.until(|s| s.jobs.is_empty() && s.changes.is_empty());
    let config = std::fs::read_to_string(configs.join("moss.conf")).unwrap();
    assert!(config.contains("APPID=\"42\"") && config.contains("GPU=\"amd\""), "{config}");
    let s = &w.rt.state;
    assert!(s.notices.len() == 1 && s.notices[0].detail.contains("Moss: a Steam app id is a number"), "one that fails is told about");
}

/// The launcher as it is while open, without a surface. Like the surface it has no key capture of
/// its own, so the view has to see to that.
fn launcher() -> Window {
    let (launcher, runner, dir) = parts();
    START.set(Some((launcher, runner)));
    let spec = AppSpec { setup: Some(begin), poll: Some(poll), on_key: Some(on_key), ..AppSpec::new("", (1080.0, 720.0), State::new, view::view) };
    let mut w = Window { rt: App::new(spec).headless_runtime((1080.0, 720.0), Env::new(true, 1.0)), _dir: dir };
    w.until(|s| s.load == Load::Ready && !s.played.is_empty());
    w.rt.state.popup = Some(Popup::default());
    w.rt.update(|s, tx| s.open_popup(tx));
    w.rt.frame(1.0 / 60.0);
    w
}

fn is_open(s: &State) -> bool {
    s.popup.as_ref().is_some_and(|p| p.open)
}

#[test]
fn the_launcher_starts_a_game_with_one_click_and_goes_once_it_runs() {
    let mut w = launcher();
    let (x, y) = w.rt.find("game-cinder-salt").unwrap();
    for _ in 0..2 {
        w.rt.pointer_move(x, y);
        w.rt.pointer_down(x, y);
        w.rt.pointer_up(x, y);
        w.rt.frame(1.0 / 60.0);
        assert!(w.rt.state.is_running("cinder-salt") && is_open(&w.rt.state), "stays while the game starts");
        assert!(w.rt.state.notices.is_empty(), "a double click is as good as one");
    }
    // Sent by hand, since a window that never opens takes a while to give up on.
    w.rt.state.handle(Event::Running(seen("cinder-salt", Seen::Running)));
    assert!(is_open(&w.rt.state));
    w.rt.state.handle(Event::Running(seen("cinder-salt", Seen::Ready)));
    assert!(!is_open(&w.rt.state));
    let pid = |_: &State| pid_of(r"S:\games\Cinder & Salt\Game.exe");
    w.until(|s| pid(s).is_some());
    std::process::Command::new("kill").arg(pid(&w.rt.state).unwrap()).status().unwrap();
}

#[test]
fn the_launcher_stays_to_tell_about_a_failure() {
    let mut w = launcher();
    w.type_text("broken compass");
    w.key(Key::Enter);
    w.until(|s| !s.notices.is_empty());
    assert!(is_open(&w.rt.state) && w.rt.state.popup.as_ref().unwrap().waiting.is_none());
}

#[test]
fn escape_closes_the_launcher_even_with_a_search() {
    let mut w = launcher();
    w.type_text("harbor");
    w.key(Key::Right);
    assert_eq!(w.rt.state.selected, 1, "arrows move in the grid, not in the search");
    w.key(Key::Escape);
    assert!(!is_open(&w.rt.state));
    // The next time starts afresh.
    w.rt.update(|s, tx| s.open_popup(tx));
    w.rt.frame(1.0 / 60.0);
    assert!(is_open(&w.rt.state) && w.rt.state.search.text.is_empty());
    assert_eq!(w.rt.state.visible.len(), 23);
}

#[test]
fn a_start_shows_its_progress_from_the_second_time_on() {
    let mut w = launcher();
    let start = |w: &mut Window, seconds: f64| {
        // Launched on the state alone: no game needs to run for this.
        w.rt.update(|s, _| {
            s.starts("kitefall");
        });
        w.rt.frame_after_gap(seconds);
        w.rt.frame(1.0 / 60.0);
    };
    start(&mut w, 10.0);
    assert!(w.rt.find("progress").is_none() && w.rt.find("stopwatch").is_some(), "nothing to go by yet");
    w.rt.update(|s, _| {
        s.looked(&seen("kitefall", Seen::Ready));
        s.exited("kitefall".into(), Exit::Closed, None);
    });
    let expected = w.rt.state.backend.as_ref().unwrap().expected_start("kitefall").unwrap();
    assert!((9.5..11.0).contains(&expected), "{expected}");
    start(&mut w, 5.0);
    assert!(w.rt.find("progress").is_some() && w.rt.find("stopwatch").is_none());
}

#[test]
fn an_android_start_takes_longer_with_waydroid_in_it() {
    let mut w = Window::open();
    let s = &mut w.rt.state;
    scenes::android(s);
    let mut start = |waydroid: Option<Status>, seconds: f64| {
        s.waydroid = waydroid;
        s.starts("kitefall");
        let Phase::Starting(Start { expected, .. }) = s.phases["kitefall"] else { panic!("not starting") };
        // It's up by the time the game is there.
        s.waydroid = Some(Status::default());
        s.now += seconds;
        s.looked(&seen("kitefall", Seen::Ready));
        s.exited("kitefall".into(), Exit::Closed, None);
        expected
    };
    assert_eq!(start(None, 17.0), None);
    assert_eq!(start(Some(Status::default()), 4.0), None, "not the time with Waydroid");
    assert_eq!(start(None, 17.0), Some(17.0));
    assert_eq!(start(Some(Status::default()), 4.0), Some(4.0));
}

#[test]
fn an_android_game_without_its_window_can_be_stopped_but_not_started() {
    let mut w = Window::open();
    let s = &mut w.rt.state;
    scenes::android(s);
    s.starts("kitefall");
    s.handle(Event::Running(seen("kitefall", Seen::Runner)));
    assert!(s.is_starting("kitefall"), "it has no window yet");
    s.handle(Event::Running(seen("kitefall", Seen::Ready)));
    assert!(s.is_running("kitefall") && !s.is_starting("kitefall"));
    // ALAS keeps the runner after the window closes.
    s.handle(Event::Running(seen("kitefall", Seen::Runner)));
    assert!(!s.is_running("kitefall") && s.is_active("kitefall"));
    s.launch("kitefall");
    assert!(s.notices[0].title.contains("still runs without a window"), "{}", s.notices[0].title);
    assert_eq!(s.phases["kitefall"], Phase::Background, "nothing is started that would only fail");
    s.handle(Event::Running(seen("kitefall", Seen::Ready)));
    s.exited("kitefall".into(), Exit::Closed, Some(Seen::Ready));
    assert!(s.is_running("kitefall"), "the previous runner exited after the window reopened");
    s.handle(Event::Running(BTreeMap::new()));
    assert!(s.waydroid.is_some() && !s.is_active("kitefall"));
}

#[test]
fn a_game_that_outlives_its_runner_still_runs() {
    let (launcher, _, dir) = parts();
    let script = dir.path().join("runner");
    // Leaves the game to itself, as one that starts through a launcher of its own does.
    let game = r#"WINEPREFIX=/fixtures/prefixes/$2 setsid bash -c "exec -a 'S:\\games\\Umbra Valley\\Game.exe' sleep 60" >/dev/null 2>&1 &"#;
    std::fs::write(&script, format!("#!/usr/bin/env bash\n{game}\nsleep 1\n")).unwrap();
    std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let runner = Runner::new(script.into(), launcher.dirs.paths.clone(), dir.path().join("launch"));
    let mut w = Window { rt: app(launcher, runner).headless_runtime((1180.0, 800.0), Env::new(true, 1.0)), _dir: dir };
    w.until(|s| s.load == Load::Ready);
    w.rt.update(|s, _| s.launch("umbra-valley"));
    // The runner's end comes with a notice, since it was quick.
    w.until(|s| !s.notices.is_empty());
    assert!(w.rt.state.is_running("umbra-valley"));
    let pid = pid_of(r"S:\games\Umbra Valley\Game.exe").unwrap();
    std::process::Command::new("kill").arg(pid).status().unwrap();
    w.until(|s| !s.is_active("umbra-valley"));
}

#[test]
fn waydroid_shows_above_the_games_once_there_are_android_ones() {
    let mut w = Window::open();
    assert!(w.rt.find("android").is_none());
    w.rt.update(|s, _| scenes::android(s));
    w.rt.frame(1.0 / 60.0);
    assert!(w.rt.find("restart-waydroid").is_some() && w.rt.find("stop-alas").is_some() && w.rt.find("alas").is_some());
    // Nothing to restart once it's stopped; ALAS is still there to tell about.
    let alas = HashMap::from([("harbor-lights".to_owned(), Doing::NeedsYou { since: "08:05".into() })]);
    assert!(w.rt.state.handle(Event::Android { waydroid: None, alas: alas.clone() }));
    w.rt.update(|_, _| ());
    w.rt.frame(1.0 / 60.0);
    assert!(w.rt.find("restart-waydroid").is_none() && w.rt.find("stop-alas").is_none() && w.rt.find("open-alas").is_some());
    w.rt.update(|s, tx| {
        s.category = Category::General;
        s.filter_changed(tx);
    });
    w.rt.frame(1.0 / 60.0);
    assert!(w.rt.find("waydroid").is_some(), "whatever the category");
    assert!(w.rt.state.handle(Event::Android { waydroid: Some(Status::default()), alas }));
}
