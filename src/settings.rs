//! What the user chose in the settings, kept in `~/.config/hako/settings.json`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::library::{Paths, xdg};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Sort {
    #[default]
    Name,
    Recent,
    MostPlayed,
    Size,
}

/// What a click on the tray icon opens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrayClick {
    #[default]
    Library,
    Launcher,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The workspace to move games to. `None` leaves their place to the desktop and its rules.
    pub workspace: Option<String>,
    /// Whether to switch to that workspace when a game opens.
    pub follow: bool,
    pub sort: Sort,
    pub tray_click: TrayClick,
    /// Where each game's Wine prefix goes.
    pub prefixes: PathBuf,
    /// Folders whose subfolders are games, for finding new ones.
    pub game_folders: Vec<GameFolder>,
    /// What checks new games before they're added. `None` adds them by what their folders tell.
    pub llm: Option<Llm>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Llm {
    pub program: Agent,
    /// As the program spells it; empty for its default.
    #[serde(default)]
    pub model: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Agent {
    Claude,
    Codex,
    Opencode,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameFolder {
    pub path: PathBuf,
    /// What games found there are filed under.
    #[serde(default)]
    pub category: Option<String>,
}

impl Default for Settings {
    fn default() -> Settings {
        let home = std::env::home_dir().unwrap_or_default();
        Settings {
            workspace: None,
            follow: true,
            sort: Sort::Name,
            tray_click: TrayClick::Library,
            prefixes: home.join("Games/prefixes"),
            game_folders: Vec::new(),
            llm: None,
        }
    }
}

/// All the places the app reads and writes.
#[derive(Clone, Debug)]
pub struct Dirs {
    pub paths: Paths,
    /// Covers, playtime, original configs.
    pub data: PathBuf,
    /// The folder of `settings.json`.
    pub config: PathBuf,
}

impl Dirs {
    pub fn from_env() -> Dirs {
        let home = std::env::home_dir().unwrap_or_default();
        Dirs {
            paths: Paths::from_env(),
            data: xdg("XDG_DATA_HOME", &home, ".local/share").join("hako"),
            config: xdg("XDG_CONFIG_HOME", &home, ".config").join("hako"),
        }
    }

    /// The settings, or the defaults when there are none or they can't be read.
    pub fn settings(&self) -> Settings {
        let read = fs::read(self.config.join("settings.json")).ok();
        read.and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn save(&self, settings: &Settings) -> io::Result<()> {
        fs::create_dir_all(&self.config)?;
        write_whole(&self.config.join("settings.json"), &serde_json::to_vec_pretty(settings)?)
    }
}

/// Replaces a file in one step, keeping its permissions, so a crash can't leave half of it.
pub fn write_whole(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = file.with_extension("hako-tmp");
    fs::write(&temporary, bytes)?;
    if let Ok(meta) = fs::metadata(file) {
        fs::set_permissions(&temporary, meta.permissions())?;
    }
    fs::rename(&temporary, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip_and_unknown_or_missing_fields() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths { configs: dir.path().into(), cache: dir.path().into() };
        let dirs = Dirs { paths, data: dir.path().join("data"), config: dir.path().join("config") };
        assert_eq!(dirs.settings(), Settings::default());
        let settings = Settings { workspace: Some("game".into()), sort: Sort::Recent, tray_click: TrayClick::Launcher, ..Settings::default() };
        dirs.save(&settings).unwrap();
        assert_eq!(dirs.settings(), settings);
        fs::write(dirs.config.join("settings.json"), r#"{"follow": false, "later": 1}"#).unwrap();
        assert_eq!(dirs.settings(), Settings { follow: false, ..Settings::default() });
        fs::write(dirs.config.join("settings.json"), "{ broken").unwrap();
        assert_eq!(dirs.settings(), Settings::default());
    }
}
