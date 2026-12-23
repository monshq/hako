//! How long each game took to start the last few times, to tell how far along the next start is.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::library::Game;
use crate::settings::write_whole;
use crate::waydroid::Status;

/// How many starts are kept per game: enough to outvote an odd one, few enough to follow a change.
const KEPT: usize = 5;
/// A bar follows the clock up to here, and then slows down so that it never arrives too early.
const STEADY: f64 = 0.9;

/// What a game's times are kept under. An Android game takes much longer if Waydroid has to start
/// with it, and longer still if it has to stop first, as a paused one does. So those are kept apart.
pub fn key(game: &Game, waydroid: Option<&Status>) -> String {
    let slug = &game.slug;
    match waydroid {
        _ if !game.is_android() => slug.clone(),
        None => format!("{slug}/stopped"),
        Some(status) if status.paused => format!("{slug}/paused"),
        Some(_) => format!("{slug}/running"),
    }
}

/// The time for a key. Older times of Android games don't tell how Waydroid was, and have to do
/// until there's a better one.
pub fn find(times: &HashMap<String, f64>, key: &str) -> Option<f64> {
    times.get(key).or_else(|| times.get(key.split_once('/')?.0)).copied()
}

/// The file with the seconds each game took, newest last, by [`key`].
pub struct Starts(PathBuf);

impl Starts {
    pub fn new(data: &Path) -> Starts {
        Starts(data.join("starts.json"))
    }

    fn read(&self) -> BTreeMap<String, Vec<f64>> {
        fs::read(&self.0).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    /// How many seconds the game most likely takes. `None` before its first start.
    pub fn expected(&self, key: &str) -> Option<f64> {
        find(&self.all_expected(), key)
    }

    /// The same for every key with a start, to look up with [`find`].
    pub fn all_expected(&self) -> HashMap<String, f64> {
        self.read().into_iter().filter_map(|(key, took)| Some((key, usual(took)?))).collect()
    }

    pub fn record(&self, key: &str, seconds: f64) -> io::Result<()> {
        let mut all = self.read();
        let took = all.entry(key.to_owned()).or_default();
        took.push((seconds * 10.0).round() / 10.0);
        took.drain(..took.len().saturating_sub(KEPT));
        if let Some(dir) = self.0.parent() {
            fs::create_dir_all(dir)?;
        }
        write_whole(&self.0, &serde_json::to_vec(&all)?)
    }
}

fn usual(mut took: Vec<f64>) -> Option<f64> {
    took.sort_by(f64::total_cmp);
    // Of two in the middle the faster one: the very first start is often the slow one.
    took.get(took.len().saturating_sub(1) / 2).copied().filter(|&seconds| seconds > 0.0)
}

/// How far along a start is, from 0 to just under 1.
pub fn progress(elapsed: f64, expected: f64) -> f64 {
    let part = (elapsed / expected).max(0.0);
    let rest = 1.0 - STEADY;
    if part < STEADY { part } else { 1.0 - rest * (-(part - STEADY) / rest).exp() }
}

/// A start's length in words.
pub fn length(seconds: f64) -> String {
    match seconds.round().max(1.0) as u64 {
        seconds @ ..60 => format!("{seconds} s"),
        seconds if seconds % 60 == 0 => format!("{} min", seconds / 60),
        seconds => format!("{} min {} s", seconds / 60, seconds % 60),
    }
}

/// How long a start takes or took so far, as a stopwatch shows it: with tenths below ten seconds.
pub fn stopwatch(elapsed: f64) -> String {
    let tenths = (elapsed.max(0.0) * 10.0 + 1e-6) as u64;
    if tenths < 100 {
        return format!("{}.{}", tenths / 10, tenths % 10);
    }
    let seconds = tenths / 10;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// What's left of a start, in steps that don't flicker by.
pub fn remaining(elapsed: f64, expected: f64) -> String {
    let left = expected - elapsed;
    if left <= 1.0 {
        return "Any moment now".into();
    }
    let step = if left > 10.0 { 5.0 } else { 1.0 };
    format!("About {} s left", (left / step).ceil() * step)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_middle_of_the_last_starts_is_expected() {
        let dir = tempfile::tempdir().unwrap();
        let starts = Starts::new(&dir.path().join("data"));
        assert_eq!(starts.expected("moss"), None);
        starts.record("moss", 20.0).unwrap();
        assert_eq!(starts.expected("moss"), Some(20.0));
        for seconds in [90.0, 21.04, 22.0] {
            starts.record("moss", seconds).unwrap();
        }
        assert_eq!(starts.expected("moss"), Some(21.0), "one slow start doesn't count for much");
        starts.record("slow at first", 90.0).unwrap();
        starts.record("slow at first", 20.0).unwrap();
        assert_eq!(starts.expected("slow at first"), Some(20.0));
        for _ in 0..KEPT {
            starts.record("moss", 5.0).unwrap();
        }
        assert_eq!(starts.read()["moss"], [5.0; KEPT], "old ones are forgotten");
        assert_eq!(starts.expected("other"), None);
    }

    #[test]
    fn android_games_have_a_time_for_each_state_of_waydroid() {
        let dir = tempfile::tempdir().unwrap();
        let starts = Starts::new(dir.path());
        let android = Game { slug: "azur".into(), android: "com.example.Azur".into(), ..Game::default() };
        let (up, paused) = (Status::default(), Status { paused: true, ..Status::default() });
        let expected = || [None, Some(&paused), Some(&up)].map(|w| starts.expected(&key(&android, w)));
        starts.record(&key(&android, Some(&up)), 4.0).unwrap();
        assert_eq!(expected(), [None, None, Some(4.0)], "nothing is known about a start with Waydroid");
        starts.record(&key(&android, None), 17.0).unwrap();
        // From before they were kept apart.
        starts.record("azur", 16.0).unwrap();
        assert_eq!(expected(), [Some(17.0), Some(16.0), Some(4.0)]);
        let other = Game { slug: "moss".into(), ..Game::default() };
        assert_eq!([None, Some(&up)].map(|w| key(&other, w)), ["moss", "moss"]);
    }

    #[test]
    fn progress_keeps_moving_but_never_arrives() {
        assert_eq!(progress(5.0, 20.0), 0.25);
        let late: Vec<f64> = [18.0, 20.0, 25.0, 30.0].map(|t| progress(t, 20.0)).into();
        assert!(late.is_sorted() && late[0] < late[1] && late[3] < 1.0, "{late:?}");
        assert!((progress(18.001, 20.0) - progress(17.999, 20.0)).abs() < 0.001, "no jump");
    }

    #[test]
    fn times_are_told_in_minutes_and_seconds() {
        assert_eq!([-0.1, 3.2, 9.99, 10.0, 125.0].map(stopwatch), ["0.0", "3.2", "9.9", "0:10", "2:05"]);
        assert_eq!([0.2, 24.4, 60.0, 95.0].map(length), ["1 s", "24 s", "1 min", "1 min 35 s"]);
    }

    #[test]
    fn what_is_left_is_told_roughly() {
        assert_eq!(remaining(0.0, 32.0), "About 35 s left");
        assert_eq!(remaining(25.5, 32.0), "About 7 s left");
        assert_eq!(remaining(40.0, 32.0), "Any moment now");
    }
}
