//! Finding games whose title or cover needs work, and changing what configs say. Together with
//! `add`, which writes new ones, this is the only part of the app that writes to them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::filter::GENERAL;
use crate::launch::Launcher;
use crate::library::{self, Game, Library, Paths};
use crate::settings::write_whole;

/// Covers must be this wide to stay sharp on the widest tile of a 2x display.
pub const MIN_COVER_WIDTH: usize = 480;

/// Where a game's cover came from. they are all saved at one size, so the picture itself
/// doesn't tell whether it was enlarged from an icon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoverSource {
    Missing,
    /// `COVER=` in the config, with its size if it's a readable image.
    Custom(Option<(usize, usize)>),
    Steam,
    /// Composed from an icon or a title screen.
    Composed,
}

impl CoverSource {
    pub fn of(game: &Game) -> CoverSource {
        let Some(cover) = &game.cover else { return CoverSource::Missing };
        if !game.custom_cover.is_empty() {
            return CoverSource::Custom(image_size(Path::new(&game.custom_cover)));
        }
        match fs::read_to_string(cover.path.with_file_name(".source")).as_deref() {
            Ok("steam") => return CoverSource::Steam,
            Ok("composed") => return CoverSource::Composed,
            _ => {}
        }
        // Made by wingame, which leaves this stamp out when Steam had no cover for an app id. 480 is the
        // placeholder id it doesn't look up.
        let stamped = cover.path.with_file_name(".inputs").is_file();
        if !game.appid.is_empty() && game.appid != "480" && stamped { CoverSource::Steam } else { CoverSource::Composed }
    }

    pub fn label(&self) -> &'static str {
        match self {
            CoverSource::Missing => "none",
            CoverSource::Custom(_) => "custom",
            CoverSource::Steam => "steam",
            CoverSource::Composed => "composed",
        }
    }

    /// What's wrong with it, if anything.
    pub fn problem(&self) -> Option<String> {
        match self {
            CoverSource::Missing => Some("missing".into()),
            CoverSource::Custom(None) => Some("its COVER file is missing or not an image".into()),
            CoverSource::Custom(Some(size)) => unfit(*size),
            CoverSource::Steam => None,
            CoverSource::Composed => Some("made from the game's icon or title screen, not real cover art".into()),
        }
    }
}

fn image_size(path: &Path) -> Option<(usize, usize)> {
    imagesize::size(path).ok().map(|s| (s.width, s.height))
}

fn unfit((width, height): (usize, usize)) -> Option<String> {
    if width < MIN_COVER_WIDTH {
        Some(format!("only {width}x{height} pixels; it should be at least {MIN_COVER_WIDTH} wide"))
    } else if width >= height {
        Some(format!("{width}x{height} pixels isn't portrait"))
    } else {
        None
    }
}

/// What an LLM needs to know about a game.
pub fn describe(game: &Game) -> Value {
    let source = CoverSource::of(game);
    json!({
        "slug": game.slug,
        "name": game.name,
        "exe": game.exe,
        "android": game.android,
        "appid": game.appid,
        "categories": game.categories,
        "saves": game.saves,
        "cover": {
            "file": game.cover.as_ref().map(|c| &c.path),
            "source": source.label(),
            "problem": source.problem(),
        },
    })
}

/// New values for some of a game's settings; `None` leaves one as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub name: Option<String>,
    pub cover: Option<PathBuf>,
    pub exe: Option<String>,
    pub appid: Option<String>,
    pub categories: Option<Vec<String>>,
    /// As `saves` explains, or empty for unknown.
    pub saves: Option<String>,
    /// "nvidia", "amd" or "intel".
    pub gpu: Option<String>,
    /// A GE-Proton build, or empty for the newest.
    pub proton: Option<String>,
    /// Takes covers that are too small or not portrait.
    pub force: bool,
}

impl Launcher {
    /// Applies `change` to the config of `slug`, and makes its cover again if that can differ.
    pub fn change(&self, slug: &str, change: &Change) -> io::Result<()> {
        let library = library::load(&self.dirs.paths)?;
        let before = library.get(slug).ok_or_else(|| missing(&library, slug))?;
        let mut after = before.clone();
        if let Some(name) = &change.name {
            after.name = name.trim().to_owned();
        }
        if let Some(exe) = &change.exe {
            if !Path::new(exe).is_file() {
                return Err(invalid(&format!("{exe} isn't there")));
            }
            after.exe.clone_from(exe);
        }
        if let Some(appid) = &change.appid {
            after.appid = appid.trim().to_owned();
        }
        if let Some(categories) = &change.categories {
            let names = categories.iter().map(|c| c.trim().to_owned());
            after.categories = names.filter(|c| !c.is_empty() && c.to_lowercase() != GENERAL.to_lowercase()).collect();
        }
        if let Some(saves) = &change.saves {
            after.saves = saves.trim().to_owned();
        }
        after.gpu = change.gpu.clone().unwrap_or(after.gpu);
        after.proton = change.proton.clone().unwrap_or(after.proton);
        check(&after)?;
        if let Some(cover) = &change.cover {
            let cover = self.keep_cover(slug, cover, change.force)?;
            after.custom_cover = cover.to_str().ok_or_else(|| invalid("the cover's path isn't UTF-8"))?.to_owned();
        }
        self.edit(before, &after)?;
        // Steam is searched by title, and icons come from the program.
        let matters = |g: &Game| (g.name.clone(), g.appid.clone(), g.exe.clone());
        if change.cover.is_some() || matters(before) != matters(&after) || before.cover.is_none() {
            self.make_cover(&after).map_err(|e| io::Error::other(format!("the config is changed, but not the cover: {e}")))?;
        }
        Ok(())
    }

    /// Checks an image and copies it to our own folder, since `COVER=` refers to it from now on.
    fn keep_cover(&self, slug: &str, file: &Path, force: bool) -> io::Result<PathBuf> {
        let bytes = fs::read(file).map_err(|e| invalid(&format!("{}: {e}", file.display())))?;
        let extension = match imagesize::image_type(&bytes) {
            Ok(imagesize::ImageType::Jpeg) => "jpg",
            Ok(imagesize::ImageType::Png) => "png",
            Ok(imagesize::ImageType::Webp) => "webp",
            _ => return Err(invalid(&format!("{} isn't a JPEG, PNG or WebP image", file.display()))),
        };
        let size = imagesize::blob_size(&bytes).map_err(|e| invalid(&format!("{}: {e}", file.display())))?;
        if let Some(problem) = unfit((size.width, size.height)).filter(|_| !force) {
            return Err(invalid(&format!("{}: {problem} (--force takes it anyway)", file.display())));
        }
        image::load_from_memory(&bytes).map_err(|e| invalid(&format!("{}: {e}", file.display())))?;
        let folder = self.dirs.data.join("covers");
        fs::create_dir_all(&folder)?;
        let kept = folder.join(format!("{slug}.{extension}"));
        write_whole(&kept, &bytes)?;
        Ok(kept)
    }

    /// Brings a game's config from `old` to `new`. Configs are bash, so the result is evaluated and
    /// compared: unless it says exactly what `new` does, the file stays as it was.
    fn edit(&self, old: &Game, new: &Game) -> io::Result<()> {
        let game = new;
        let expected = new;
        let file = self.dirs.paths.configs.join(format!("{}.conf", game.slug));
        let file = file.canonicalize()?; // A symlink, into a dotfiles repository say, stays one.
        let before = fs::read_to_string(&file)?;
        let mut after = before.clone();
        let list = |items: &[String]| format!("({})", items.iter().map(|i| quote(i)).collect::<Vec<_>>().join(" "));
        for (var, old, new) in [
            ("NAME", quote(&old.name), quote(&new.name)),
            ("EXE", quote(&old.exe), quote(&new.exe)),
            ("APPID", quote(&old.appid), quote(&new.appid)),
            ("PROTON", quote(&old.proton), quote(&new.proton)),
            ("GPU", quote(&old.gpu), quote(&new.gpu)),
            ("COVER", quote(&old.custom_cover), quote(&new.custom_cover)),
            ("SAVES", quote(&old.saves), quote(&new.saves)),
            ("CATEGORIES", list(&old.categories), list(&new.categories)),
        ] {
            if old != new {
                after = assign(&after, var, &new);
            }
        }
        if after == before {
            return Ok(());
        }
        let trial = self.dirs.data.join("trial");
        fs::create_dir_all(&trial)?;
        let trial_file = trial.join(format!("{}.conf", game.slug));
        fs::write(&trial_file, &after)?;
        let result = library::load(&Paths { configs: trial, cache: self.dirs.paths.cache.clone() });
        fs::remove_file(&trial_file)?;
        if result?.get(&game.slug) != Some(expected) {
            return Err(invalid(&format!("{} is too unusual to change safely; edit it by hand", file.display())));
        }
        let backup = self.dirs.data.join("original-configs").join(format!("{}.conf", game.slug));
        if !backup.exists() {
            fs::create_dir_all(backup.parent().unwrap_or(&self.dirs.data))?;
            fs::copy(&file, &backup)?;
        }
        write_whole(&file, after.as_bytes())
    }
}

/// Refuses values that a config could hold but nothing could use.
fn check(game: &Game) -> io::Result<()> {
    let texts = [&game.name, &game.exe, &game.appid, &game.proton].into_iter().chain(&game.categories);
    if texts.into_iter().any(|t| t.chars().any(char::is_control)) {
        return Err(invalid("names and settings can't contain line breaks or tabs"));
    }
    if game.name.is_empty() {
        return Err(invalid("a name can't be empty"));
    }
    if !game.appid.chars().all(|c| c.is_ascii_digit()) {
        return Err(invalid("a Steam app id is a number"));
    }
    if !game.saves.is_empty() && !crate::saves::is_valid(&game.saves) {
        return Err(invalid("the save folder starts with %APPDATA%, %LOCALAPPDATA%, %LOCALLOW%, %DOCUMENTS%, %SAVEDGAMES%, %USERPROFILE%, %PROGRAMDATA%, %PUBLIC%, %GAME%, / or ~/"));
    }
    if !crate::cards::is_known(&game.gpu) {
        return Err(invalid("the GPU is nvidia, amd or intel"));
    }
    Ok(())
}

fn missing(library: &Library, slug: &str) -> io::Error {
    match library.broken.iter().find(|b| b.slug == slug) {
        Some(broken) => invalid(&format!("{slug}.conf can't be read: {}", broken.error)),
        None => invalid(&format!("no game has the slug “{slug}”")),
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_owned())
}

/// Replaces the last line that assigns `var`, or adds one. `value` is in bash's spelling.
fn assign(config: &str, var: &str, value: &str) -> String {
    let line = format!("{var}={value}");
    let mut lines: Vec<&str> = config.lines().collect();
    match lines.iter().rposition(|l| l.trim_start().strip_prefix(var).is_some_and(|rest| rest.starts_with('='))) {
        Some(i) => lines[i] = &line,
        None => lines.push(&line),
    }
    lines.join("\n") + "\n"
}

/// `value` in double quotes, as wingame writes its configs.
pub(crate) fn quote(value: &str) -> String {
    let mut quoted = String::from('"');
    for c in value.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted + "\""
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Dirs, Settings};

    const CONFIG: &str = "# mine\nNAME=\"Moss.v1.2\"\nEXE=\"/g/Moss.exe\"\nARGS=(-a \"b c\")\nCATEGORIES=(\"Puzzle\")\n# export X=1\n";

    struct Setup {
        dir: tempfile::TempDir,
        launcher: Launcher,
    }

    impl Setup {
        fn new(config: &str) -> Setup {
            let dir = tempfile::tempdir().unwrap();
            let paths = Paths { configs: dir.path().join("config"), cache: dir.path().join("cache") };
            fs::create_dir_all(&paths.configs).unwrap();
            fs::write(paths.configs.join("moss.conf"), config).unwrap();
            let dirs = Dirs { paths, data: dir.path().join("data"), config: dir.path().into() };
            let settings = Settings::default();
            let launcher = Launcher { dirs, settings, protons: dir.path().into(), cards: Vec::new(), online: false, waydroid: Default::default() };
            Setup { dir, launcher }
        }

        fn config(&self) -> String {
            fs::read_to_string(self.launcher.dirs.paths.configs.join("moss.conf")).unwrap()
        }

        fn rename(&self, name: &str) -> io::Result<()> {
            self.launcher.change("moss", &Change { name: Some(name.into()), ..Change::default() })
        }

        fn set_cover(&self, file: &Path, force: bool) -> io::Result<()> {
            self.launcher.change("moss", &Change { cover: Some(file.to_owned()), force, ..Change::default() })
        }

        fn game(&self) -> Game {
            library::load(&self.launcher.dirs.paths).unwrap().get("moss").unwrap().clone()
        }

        fn png(&self, width: u32, height: u32) -> PathBuf {
            let file = self.dir.path().join(format!("{width}x{height}.png"));
            image::RgbImage::new(width, height).save(&file).unwrap();
            file
        }
    }

    #[test]
    fn renaming_changes_one_line_and_survives_every_special_character() {
        let s = Setup::new(CONFIG);
        s.rename("Moss & Mortar").unwrap();
        assert_eq!(s.config(), CONFIG.replace("Moss.v1.2", "Moss & Mortar"));
        for name in [r#"A "quoted" $HOME `ls` \ it's!"#, "$(touch /tmp/x)", "星の渡し舟", "#1 (2024)"] {
            s.rename(name).unwrap();
            assert_eq!(s.game().name, name);
        }
        assert_eq!(s.game().args, ["-a", "b c"]);
        let original = fs::read_to_string(s.launcher.dirs.data.join("original-configs/moss.conf")).unwrap();
        assert_eq!(original, CONFIG, "the first version is kept");
    }

    #[test]
    fn configs_it_cant_change_safely_stay_untouched() {
        for config in ["NAME=\"two\nlines\"\nEXE=x\n", "NAME=Moss\nEXE=\"/g/$NAME.exe\"\n", "NAME=Moss; EXE=x\n"] {
            let s = Setup::new(config);
            assert!(s.rename("New").unwrap_err().to_string().contains("by hand"), "{config}");
            assert_eq!(s.config(), config);
        }
        let s = Setup::new(CONFIG);
        assert!(s.rename(" ").is_err() && s.rename("a\tb").is_err());
        let unknown = s.launcher.change("nope", &Change::default()).unwrap_err();
        assert!(unknown.to_string().contains("nope"));
        assert_eq!(s.config(), CONFIG);
    }

    #[test]
    fn covers_are_checked_and_copied() {
        let s = Setup::new(CONFIG);
        let error = |file: &Path| s.set_cover(file, false).unwrap_err().to_string();
        assert!(error(&s.png(300, 450)).contains("at least 480"));
        assert!(error(&s.png(920, 430)).contains("portrait"));
        let page = s.dir.path().join("cover.jpg");
        fs::write(&page, "<html>Not found</html>").unwrap();
        assert!(error(&page).contains("isn't a JPEG"));
        assert_eq!(s.config(), CONFIG);

        let good = s.png(600, 900);
        s.set_cover(&good, false).unwrap();
        fs::remove_file(good).unwrap();
        let kept = s.launcher.dirs.data.join("covers/moss.png");
        assert_eq!(s.game().custom_cover, kept.to_str().unwrap());
        assert_eq!(s.config().lines().count(), CONFIG.lines().count() + 1);
        s.set_cover(&s.png(300, 450), true).unwrap();
        assert_eq!(image_size(&kept), Some((300, 450)), "forced, and in place of the old one");
    }

    #[test]
    fn a_symlinked_config_stays_a_symlink() {
        let s = Setup::new(CONFIG);
        let (link, real) = (s.launcher.dirs.paths.configs.join("moss.conf"), s.dir.path().join("real.conf"));
        fs::rename(&link, &real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        s.rename("Moss").unwrap();
        assert!(link.is_symlink() && fs::read_to_string(&real).unwrap().contains("NAME=\"Moss\""));
    }

    #[test]
    fn every_setting_can_change_and_only_those_asked_for_do() {
        let s = Setup::new(CONFIG);
        let exe = s.png(1, 1).to_str().unwrap().to_owned();
        let change = Change {
            exe: Some(exe.clone()),
            appid: Some("42".into()),
            categories: Some(vec!["Co-op \"2\"".into(), " ".into(), "general".into(), "RPG".into()]),
            gpu: Some("amd".into()),
            saves: Some(r"%APPDATA%\Studio $1\Moss".into()),
            proton: Some("GE-Proton9-20".into()),
            ..Change::default()
        };
        s.launcher.change("moss", &change).unwrap();
        let game = s.game();
        assert_eq!((game.exe, game.appid.as_str(), game.gpu.as_str()), (exe, "42", "amd"));
        assert_eq!(game.saves, r"%APPDATA%\Studio $1\Moss");
        assert_eq!((game.categories, game.name.as_str()), (vec!["Co-op \"2\"".into(), "RPG".into()], "Moss.v1.2"));
        assert!(s.config().starts_with("# mine\n") && s.config().contains("ARGS=(-a \"b c\")"));
        s.launcher.change("moss", &Change { categories: Some(vec![]), ..Change::default() }).unwrap();
        assert!(s.game().categories.is_empty());
        for bad in [
            Change { gpu: Some("matrox".into()), ..Change::default() },
            Change { saves: Some("saves".into()), ..Change::default() },
            Change { appid: Some("x1".into()), ..Change::default() },
            Change { exe: Some("/nonexistent.exe".into()), ..Change::default() },
        ] {
            assert!(s.launcher.change("moss", &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn cover_problems_follow_from_where_the_cover_came_from() {
        let s = Setup::new(CONFIG);
        let problem = || CoverSource::of(&s.game()).problem();
        assert_eq!(CoverSource::of(&s.game()), CoverSource::Missing);
        let art = s.launcher.dirs.paths.cache.join("art/moss");
        fs::create_dir_all(&art).unwrap();
        fs::write(art.join("cover.jpg"), "").unwrap();
        assert_eq!(CoverSource::of(&s.game()), CoverSource::Composed);

        let config = s.launcher.dirs.paths.configs.join("moss.conf");
        fs::write(&config, format!("{CONFIG}APPID=42\n")).unwrap();
        assert_eq!(CoverSource::of(&s.game()), CoverSource::Composed, "Steam had nothing for it");
        fs::write(art.join(".inputs"), "").unwrap();
        assert_eq!((CoverSource::of(&s.game()), problem()), (CoverSource::Steam, None));
        fs::write(&config, format!("{CONFIG}APPID=480\n")).unwrap();
        assert_eq!(CoverSource::of(&s.game()), CoverSource::Composed);

        s.set_cover(&s.png(600, 900), false).unwrap();
        assert_eq!((CoverSource::of(&s.game()), problem()), (CoverSource::Custom(Some((600, 900))), None));
        fs::remove_dir_all(s.launcher.dirs.data.join("covers")).unwrap();
        assert!(problem().unwrap().contains("missing"));
    }
}
