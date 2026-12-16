//! What shows above the games as soon as one of them is an Android one: how Waydroid does, and ALAS.

use rune::{El, col, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Kit};

use super::State;
use super::view::{PAD, RADIUS};
use crate::alas::{Alas, Doing};
use crate::folders;
use crate::library::Game;
use crate::waydroid::{self, Status};

const RESTARTING: &str = "Restarting Waydroid";
const STOPPING: &str = "Stopping Waydroid";

impl State {
    pub(super) fn shows_android(&self) -> bool {
        self.library.games.iter().any(Game::is_android)
    }

    fn with_alas(&mut self, job: &str, slug: &str, work: fn(&Alas) -> Result<(), String>) {
        if let Some(alas) = self.library.get(slug).and_then(Game::alas) {
            self.job(job, move |_| work(&alas).map(|()| String::new()));
        }
    }

    pub(super) fn open_alas(&mut self, slug: &str) {
        self.with_alas("Opening ALAS", slug, Alas::open);
    }

    pub(super) fn stop_alas(&mut self, slug: &str) {
        self.with_alas("Stopping ALAS", slug, Alas::stop);
    }

    fn restart_waydroid(&mut self) {
        let games = self.library.games.clone();
        self.job(RESTARTING, move |launcher| launcher.restart_waydroid(&games).map(|()| String::new()));
    }

    fn stop_waydroid(&mut self) {
        let games = self.library.games.clone();
        self.job(STOPPING, move |launcher| launcher.stop_waydroid(&games).map(|()| String::new()));
    }
}

/// "Up for 3 h 12 min · 2.9 GB of memory · 35% of a core"
fn facts(status: &Status) -> String {
    let mut facts = vec![format!("Up for {}", waydroid::uptime(status.minutes))];
    facts.extend(status.memory.map(|bytes| format!("{} of memory", folders::readable(bytes))));
    facts.extend(status.cpu.filter(|_| !status.paused).map(|percent| format!("{percent}% of a core")));
    facts.join(" · ")
}

pub(super) fn section(s: &State, width: f32, k: &Kit) -> Option<El> {
    if !s.shows_android() {
        return None;
    }
    let button = |label: &str| Button::new(label).variant(ButtonVariant::Ghost);
    let (word, variant, about) = match &s.waydroid {
        None => ("Stopped", BadgeVariant::Neutral, "Starts with the first game".to_owned()),
        Some(status) if status.paused => ("Paused", BadgeVariant::Neutral, format!("{} · No app is open", facts(status))),
        Some(status) => ("Running", BadgeVariant::Success, facts(status)),
    };
    let busy = s.jobs.contains(RESTARTING) || s.jobs.contains(STOPPING);
    let buttons = s.waydroid.map(|_| {
        row()
            .gap(4.0)
            .child(button("Restart").disabled(busy).on_press(|s: &mut State| s.restart_waydroid()).build(k).key("restart-waydroid"))
            .child(button("Stop").disabled(busy).on_press(|s: &mut State| s.stop_waydroid()).build(k).key("stop-waydroid"))
    });
    let mut lines = col().w_full().gap(6.0).child(line("Waydroid", word, variant, &about, buttons, k).key("waydroid"));
    for game in &s.library.games {
        let Some(doing) = s.alas.get(&game.slug) else { continue };
        let (word, variant) = match doing {
            Doing::Nothing => ("Stopped", BadgeVariant::Neutral),
            Doing::NeedsYou { .. } => ("Needs you", BadgeVariant::Danger),
            _ => ("Running", BadgeVariant::Success),
        };
        let (open, stop) = (game.slug.clone(), game.slug.clone());
        let open = button("Open").on_press(move |s: &mut State| s.open_alas(&open)).build(k).key("open-alas");
        let stop = button("Stop").on_press(move |s: &mut State| s.stop_alas(&stop)).build(k).key("stop-alas");
        let buttons = row().gap(4.0).child(open).children(doing.plays().then_some(stop));
        lines = lines.child(line("ALAS", word, variant, &doing.long(), Some(buttons), k).key(format!("alas-{}", game.slug)));
    }
    let card = lines.max_w(width - 2.0 * PAD).px(14.0).py(8.0).radius(RADIUS).fill(k.c.bg_base.alpha(0.5)).border(1.0, k.c.border_base);
    Some(row().key("android").w_full().px(PAD).pt(12.0).child(card))
}

fn line(name: &str, word: &str, variant: BadgeVariant, about: &str, buttons: Option<El>, k: &Kit) -> El {
    row()
        .w_full()
        .min_h(32.0)
        .gap(12.0)
        .center_y()
        .child(text(name).w(72.0).font(k.ty.ui_medium).color(k.c.text_base))
        .child(Badge::new(word).variant(variant).build(k))
        .child(text(about).grow(1.0).shrink().min_w(0.0).truncate().font(k.ty.ui).color(k.c.text_muted))
        .children(buttons)
}
