//! How long and when each game was played.
//!
//! `hako run` records a session when its game ends. While the game runs it keeps a small file up
//! to date, so a crash or a power cut costs half a minute at most. Hours from Lutris are kept
//! apart, so importing again replaces them instead of adding them twice.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::library::Game;

/// Totals for one game.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Played {
    pub seconds: u64,
    /// When it was last started, in seconds since 1970.
    pub last: Option<u64>,
}

impl Played {
    fn add(&mut self, other: Played) {
        self.seconds += other.seconds;
        self.last = self.last.max(other.last);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Session {
    slug: String,
    start: u64,
    seconds: u64,
    /// The process that records it; only of use while it's open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pid: Option<u32>,
}

/// The folder the records are in.
#[derive(Clone, Debug)]
pub struct Records(PathBuf);

impl Records {
    pub fn new(data: &Path) -> Records {
        Records(data.join("playtime"))
    }

    fn sessions(&self) -> PathBuf {
        self.0.join("sessions.jsonl")
    }

    fn open_sessions(&self) -> PathBuf {
        self.0.join("open")
    }

    fn lutris(&self) -> PathBuf {
        self.0.join("lutris.json")
    }

    /// Everything played so far, by slug, with sessions that still run included.
    pub fn totals(&self) -> HashMap<String, Played> {
        let mut totals: HashMap<String, Played> =
            fs::read(self.lutris()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let sessions = fs::read_to_string(self.sessions()).unwrap_or_default();
        let finished = sessions.lines().filter_map(|l| serde_json::from_str::<Session>(l).ok());
        for s in finished.chain(self.open().into_iter().map(|(_, s)| s)) {
            totals.entry(s.slug).or_default().add(Played { seconds: s.seconds, last: Some(s.start) });
        }
        totals
    }

    fn open(&self) -> Vec<(PathBuf, Session)> {
        let Ok(files) = fs::read_dir(self.open_sessions()) else { return Vec::new() };
        let read = |path: PathBuf| Some((path.clone(), serde_json::from_slice(&fs::read(path).ok()?).ok()?));
        files.flatten().filter_map(|f| read(f.path())).collect()
    }

    /// Files away sessions whose recorder is gone without finishing them.
    pub fn recover(&self) -> io::Result<()> {
        for (path, session) in self.open() {
            let alive = session.pid.is_some_and(|pid| {
                let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
                cmdline.split(|b| *b == 0).any(|arg| arg == session.slug.as_bytes())
            });
            if alive {
                continue;
            }
            // Only one process gets to rename it, so it can't be filed twice.
            let claimed = path.with_extension("claimed");
            if fs::rename(&path, &claimed).is_ok() {
                self.file(Session { pid: None, ..session })?;
                fs::remove_file(claimed)?;
            }
        }
        Ok(())
    }

    fn file(&self, session: Session) -> io::Result<()> {
        if session.seconds == 0 {
            return Ok(());
        }
        fs::create_dir_all(&self.0)?;
        let line = serde_json::to_string(&session)? + "\n";
        OpenOptions::new().create(true).append(true).open(self.sessions())?.write_all(line.as_bytes())
    }

    /// Starts recording a session of `slug`, which must be among this process's arguments.
    pub fn start(&self, slug: &str) -> io::Result<Recorder> {
        fs::create_dir_all(self.open_sessions())?;
        let pid = std::process::id();
        let session = Session { slug: slug.to_owned(), start: unix_now(), seconds: 0, pid: Some(pid) };
        let recorder = Recorder {
            file: self.open_sessions().join(format!("{slug}-{pid}.json")),
            records: self.clone(),
            session,
            // Stands still while the computer sleeps, as playing does.
            began: Some(Instant::now()),
            before: Duration::ZERO,
        };
        recorder.save()?;
        Ok(recorder)
    }

    /// Replaces the imported hours by what the Lutris database has now. `db` is only read.
    pub fn import_lutris(&self, db: &Path, games: &[Game]) -> Result<Import, String> {
        let import = read_lutris(db, games).map_err(|e| format!("{}: {e}", db.display()))?;
        let save = || -> io::Result<()> {
            fs::create_dir_all(&self.0)?;
            fs::write(self.lutris(), serde_json::to_vec_pretty(&import.played)?)
        };
        save().map_err(|e| e.to_string())?;
        Ok(import)
    }
}

pub struct Recorder {
    records: Records,
    file: PathBuf,
    session: Session,
    /// Since when it counts, unless it's paused, and what it had counted before that.
    began: Option<Instant>,
    before: Duration,
}

impl Recorder {
    /// Counts from now on, or doesn't.
    pub fn count(&mut self, counts: bool) {
        if counts != self.began.is_some() {
            self.before = self.counted();
            self.began = counts.then(Instant::now);
        }
    }

    fn counted(&self) -> Duration {
        self.before + self.began.map_or(Duration::ZERO, |at| at.elapsed())
    }

    /// Call this now and then while the game runs.
    pub fn beat(&mut self) -> io::Result<()> {
        self.session.seconds = self.counted().as_secs();
        self.save()
    }

    fn save(&self) -> io::Result<()> {
        // In one step, so a reader never sees half of it.
        let temporary = self.file.with_extension("tmp");
        fs::write(&temporary, serde_json::to_vec(&self.session)?)?;
        fs::rename(&temporary, &self.file)
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.session.seconds = self.counted().as_secs();
        self.records.file(Session { pid: None, ..self.session })?;
        fs::remove_file(&self.file)
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Import {
    pub played: HashMap<String, Played>,
    /// Games with hours in Lutris that match none of ours, by name.
    pub unmatched: Vec<(String, Played)>,
}

/// Reads hours from Lutris. Its entries made by `wingame sync` carry our slug; others count when
/// they have the same name as one of `games`.
fn read_lutris(db: &Path, games: &[Game]) -> rusqlite::Result<Import> {
    let db = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut query = db.prepare("select name, configpath, playtime, lastplayed from games where playtime > 0")?;
    let mut rows = query.query([])?;
    let mut import = Import::default();
    while let Some(row) = rows.next()? {
        let name: String = row.get::<_, Option<String>>(0)?.unwrap_or_default();
        let config: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
        let last = row.get::<_, Option<i64>>(3)?.and_then(|l| u64::try_from(l).ok()).filter(|l| *l > 0);
        let played = Played { seconds: (row.get::<_, f64>(2)? * 3600.0).round() as u64, last };
        let slug = config.strip_prefix("wingame-").unwrap_or_default();
        let game = games.iter().find(|g| g.slug == slug);
        match game.or_else(|| games.iter().find(|g| g.name.to_lowercase() == name.to_lowercase())) {
            Some(game) => import.played.entry(game.slug.clone()).or_default().add(played),
            None => import.unmatched.push((name, played)),
        }
    }
    Ok(import)
}

/// "45 min", "3.5 h", "138 h"; empty for less than a minute.
pub fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => String::new(),
        60..3600 => format!("{} min", seconds / 60),
        3600..36_000 => format!("{:.1} h", seconds as f64 / 3600.0).replace(".0 h", " h"),
        _ => format!("{} h", seconds / 3600),
    }
}

/// How long ago `then` was, roughly.
pub fn ago(then: u64) -> String {
    let days = unix_now().saturating_sub(then) / 86_400;
    match days {
        0 => "today".into(),
        1 => "yesterday".into(),
        2..14 => format!("{days} days ago"),
        14..60 => format!("{} weeks ago", days / 7),
        60..730 => format!("{} months ago", days / 30),
        _ => format!("{} years ago", days / 365),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn game(slug: &str, name: &str) -> Game {
        Game { slug: slug.into(), name: name.into(), ..Game::default() }
    }

    #[test]
    fn sessions_add_up_and_count_while_they_run() {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path());
        assert!(records.totals().is_empty());
        let file = |seconds, start| {
            records.file(Session { slug: "moss".into(), start, seconds, pid: None }).unwrap();
        };
        file(100, 1000);
        file(50, 3000);
        file(7, 2000);
        assert_eq!(records.totals()["moss"], Played { seconds: 157, last: Some(3000) });

        let mut recorder = records.start("moss").unwrap();
        recorder.before = Duration::from_secs(60);
        recorder.beat().unwrap();
        assert_eq!(records.totals()["moss"].seconds, 217);
        recorder.finish().unwrap();
        assert_eq!(records.totals()["moss"].seconds, 217, "not counted twice once it's over");
        assert!(records.open().is_empty());
    }

    #[test]
    fn a_paused_session_stands_still() {
        let dir = tempfile::tempdir().unwrap();
        let mut recorder = Records::new(dir.path()).start("moss").unwrap();
        recorder.count(false);
        let counted = recorder.counted();
        std::thread::sleep(Duration::from_millis(20));
        recorder.count(false);
        assert_eq!(recorder.counted(), counted);
        recorder.count(true);
        std::thread::sleep(Duration::from_millis(5));
        assert!(recorder.counted() > counted);
    }

    #[test]
    fn a_session_cut_short_is_recovered_once() {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path());
        let mut recorder = records.start("moss").unwrap();
        recorder.before = Duration::from_secs(90);
        recorder.beat().unwrap();
        // This process doesn't have the slug among its arguments, so it counts as gone.
        records.recover().unwrap();
        records.recover().unwrap();
        assert!(records.open().is_empty());
        assert_eq!(records.totals()["moss"].seconds, 90);
    }

    #[test]
    fn lutris_hours_match_by_config_or_name_and_replace_earlier_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pga.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "create table games (name text, configpath text, playtime real, lastplayed integer);
             insert into games values
                ('Old Name', 'wingame-moss', 1.5, 1000), ('Night Ferry 2', 'nf2-17', 35.5, 5000),
                ('night ferry 2', 'wingame-night-ferry-2', 0.5, 9000), ('Elsewhere', 'x-1', 2, null),
                ('Moss', 'wingame-gone', 0, 1);",
        )
        .unwrap();
        let games = [game("moss", "Moss"), game("night-ferry-2", "Night Ferry 2")];
        let records = Records::new(&dir.path().join("data"));
        let import = records.import_lutris(&path, &games).unwrap();
        assert_eq!(import.unmatched, [("Elsewhere".into(), Played { seconds: 7200, last: None })]);
        records.import_lutris(&path, &games).unwrap();
        let totals = records.totals();
        assert_eq!(totals["moss"], Played { seconds: 5400, last: Some(1000) });
        assert_eq!(totals["night-ferry-2"], Played { seconds: 36 * 3600, last: Some(9000) });
        assert!(records.import_lutris(Path::new("/nonexistent.db"), &games).is_err());
    }

    #[test]
    fn durations_read_well() {
        let read = [30, 60, 3599, 3600, 5400, 36_000, 497_600].map(duration);
        assert_eq!(read, ["", "1 min", "59 min", "1 h", "1.5 h", "10 h", "138 h"]);
        assert_eq!((ago(unix_now()), ago(unix_now() - 86_400 * 3)), ("today".into(), "3 days ago".into()));
    }
}
