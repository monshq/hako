//! Finding games whose title or cover needs work, and changing those two things. This is the only
//! part of the app that writes to wingame's configs.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::library::{self, Game, Library, Paths};

/// Covers must be this wide to stay sharp on the widest tile of a 2x display.
pub const MIN_COVER_WIDTH: usize = 480;

/// Where a game's cover came from. wingame saves all of them at one size, so the picture itself
/// doesn't tell whether it was enlarged from an icon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CoverSource {
    Missing,
    /// `COVER=` in the config, with its size if it's a readable image.
    Custom(Option<(usize, usize)>),
    Steam,
    /// wingame composed it from an icon or a title screen.
    Composed,
}

impl CoverSource {
    pub fn of(game: &Game) -> CoverSource {
        let Some(cover) = &game.cover else { return CoverSource::Missing };
        if !game.custom_cover.is_empty() {
            return CoverSource::Custom(image_size(Path::new(&game.custom_cover)));
        }
        // wingame leaves this stamp out when Steam had no cover for an app id. 480 is the
        // placeholder id it doesn't look up.
        let stamped = cover.path.with_file_name(".inputs").is_file();
        if !game.appid.is_empty() && game.appid != "480" && stamped { CoverSource::Steam } else { CoverSource::Composed }
    }

    fn label(&self) -> &'static str {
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
        "appid": game.appid,
        "categories": game.categories,
        "cover": {
            "file": game.cover.as_ref().map(|c| &c.path),
            "source": source.label(),
            "problem": source.problem(),
        },
    })
}

#[derive(Clone, Debug, Default)]
pub struct Change {
    pub name: Option<String>,
    pub cover: Option<PathBuf>,
    /// Takes covers that are too small or not portrait.
    pub force: bool,
}

pub struct Curator {
    pub paths: Paths,
    /// Our own folder, for covers and the original configs.
    pub data: PathBuf,
    pub wingame: std::ffi::OsString,
}

impl Curator {
    pub fn from_env() -> Curator {
        let home = std::env::home_dir().unwrap_or_default();
        Curator {
            paths: Paths::from_env(),
            data: library::xdg("XDG_DATA_HOME", &home, ".local/share").join("gameui"),
            wingame: library::wingame_command(),
        }
    }

    /// Applies `change` to the config of `slug`, then has wingame rebuild its art.
    pub fn apply(&self, slug: &str, change: &Change) -> io::Result<()> {
        let library = library::load(&self.paths)?;
        let game = library.get(slug).ok_or_else(|| missing(&library, slug))?;
        let mut vars = Vec::new();
        if let Some(name) = &change.name {
            let name = name.trim();
            if name.is_empty() || name.chars().any(char::is_control) {
                return Err(invalid("a name can't be empty or contain line breaks or tabs"));
            }
            vars.push(("NAME", name.to_owned()));
        }
        if let Some(cover) = &change.cover {
            let cover = self.keep_cover(slug, cover, change.force)?;
            vars.push(("COVER", cover.to_str().ok_or_else(|| invalid("the cover's path isn't UTF-8"))?.to_owned()));
        }
        self.edit(game, &vars)?;
        let status = Command::new(&self.wingame).args(["art", slug]).status()?;
        if !status.success() {
            return Err(io::Error::other(format!("the config is changed, but `wingame art {slug}` failed ({status})")));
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
        let folder = self.data.join("covers");
        fs::create_dir_all(&folder)?;
        let kept = folder.join(format!("{slug}.{extension}"));
        write_whole(&kept, &bytes)?;
        Ok(kept)
    }

    /// Sets variables in a game's config. Configs are bash, so the result is evaluated and compared:
    /// unless exactly these variables changed, the file stays as it was.
    fn edit(&self, game: &Game, vars: &[(&str, String)]) -> io::Result<()> {
        let file = self.paths.configs.join(format!("{}.conf", game.slug));
        let file = file.canonicalize()?; // A symlink, into a dotfiles repository say, stays one.
        let before = fs::read_to_string(&file)?;
        let mut after = before.clone();
        let mut expected = game.clone();
        for (var, value) in vars {
            after = assign(&after, var, value);
            match *var {
                "NAME" => expected.name.clone_from(value),
                _ => expected.custom_cover.clone_from(value),
            }
        }
        if after == before {
            return Ok(());
        }
        let trial = self.data.join("trial");
        fs::create_dir_all(&trial)?;
        let trial_file = trial.join(format!("{}.conf", game.slug));
        fs::write(&trial_file, &after)?;
        let result = library::load(&Paths { configs: trial, cache: self.paths.cache.clone() });
        fs::remove_file(&trial_file)?;
        if result?.get(&game.slug) != Some(&expected) {
            return Err(invalid(&format!("{} is too unusual to change safely; edit it by hand", file.display())));
        }
        let backup = self.data.join("original-configs").join(format!("{}.conf", game.slug));
        if !backup.exists() {
            fs::create_dir_all(backup.parent().unwrap_or(&self.data))?;
            fs::copy(&file, &backup)?;
        }
        write_whole(&file, after.as_bytes())
    }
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

/// Replaces the last line that assigns `var`, or adds one.
fn assign(config: &str, var: &str, value: &str) -> String {
    let line = format!("{var}={}", quote(value));
    let mut lines: Vec<&str> = config.lines().collect();
    match lines.iter().rposition(|l| l.trim_start().strip_prefix(var).is_some_and(|rest| rest.starts_with('='))) {
        Some(i) => lines[i] = &line,
        None => lines.push(&line),
    }
    lines.join("\n") + "\n"
}

/// `value` in double quotes, as wingame writes its configs.
fn quote(value: &str) -> String {
    let mut quoted = String::from('"');
    for c in value.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted + "\""
}

/// Replaces a file in one step, keeping its permissions, so a crash can't leave half of it.
fn write_whole(file: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = file.with_extension("gameui-tmp");
    fs::write(&temporary, bytes)?;
    if let Ok(meta) = fs::metadata(file) {
        fs::set_permissions(&temporary, meta.permissions())?;
    }
    fs::rename(&temporary, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = "# mine\nNAME=\"Moss.v1.2\"\nEXE=\"/g/Moss.exe\"\nARGS=(-a \"b c\")\nCATEGORIES=(\"Puzzle\")\n# export X=1\n";

    struct Setup {
        dir: tempfile::TempDir,
        curator: Curator,
    }

    impl Setup {
        fn new(config: &str) -> Setup {
            let dir = tempfile::tempdir().unwrap();
            let paths = Paths { configs: dir.path().join("config"), cache: dir.path().join("cache") };
            fs::create_dir_all(&paths.configs).unwrap();
            fs::write(paths.configs.join("moss.conf"), config).unwrap();
            let curator = Curator { paths, data: dir.path().join("data"), wingame: "true".into() };
            Setup { dir, curator }
        }

        fn config(&self) -> String {
            fs::read_to_string(self.curator.paths.configs.join("moss.conf")).unwrap()
        }

        fn rename(&self, name: &str) -> io::Result<()> {
            self.curator.apply("moss", &Change { name: Some(name.into()), ..Change::default() })
        }

        fn set_cover(&self, file: &Path, force: bool) -> io::Result<()> {
            self.curator.apply("moss", &Change { cover: Some(file.to_owned()), force, ..Change::default() })
        }

        fn game(&self) -> Game {
            library::load(&self.curator.paths).unwrap().get("moss").unwrap().clone()
        }

        /// A PNG header, which is all that's read of an image here.
        fn png(&self, width: u32, height: u32) -> PathBuf {
            let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            bytes.extend(width.to_be_bytes());
            bytes.extend(height.to_be_bytes());
            bytes.extend([8, 2, 0, 0, 0, 0, 0, 0, 0]);
            let file = self.dir.path().join(format!("{width}x{height}.png"));
            fs::write(&file, bytes).unwrap();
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
        let original = fs::read_to_string(s.curator.data.join("original-configs/moss.conf")).unwrap();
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
        let unknown = s.curator.apply("nope", &Change::default()).unwrap_err();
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
        let kept = s.curator.data.join("covers/moss.png");
        assert_eq!(s.game().custom_cover, kept.to_str().unwrap());
        assert_eq!(s.config().lines().count(), CONFIG.lines().count() + 1);
        s.set_cover(&s.png(300, 450), true).unwrap();
        assert_eq!(image_size(&kept), Some((300, 450)), "forced, and in place of the old one");
    }

    #[test]
    fn a_symlinked_config_stays_a_symlink() {
        let s = Setup::new(CONFIG);
        let (link, real) = (s.curator.paths.configs.join("moss.conf"), s.dir.path().join("real.conf"));
        fs::rename(&link, &real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        s.rename("Moss").unwrap();
        assert!(link.is_symlink() && fs::read_to_string(&real).unwrap().contains("NAME=\"Moss\""));
    }

    #[test]
    fn a_failing_wingame_is_reported() {
        let mut s = Setup::new(CONFIG);
        s.curator.wingame = "false".into();
        assert!(s.rename("Moss").unwrap_err().to_string().contains("wingame art moss"));
    }

    #[test]
    fn cover_problems_follow_from_where_the_cover_came_from() {
        let s = Setup::new(CONFIG);
        let problem = || CoverSource::of(&s.game()).problem();
        assert_eq!(CoverSource::of(&s.game()), CoverSource::Missing);
        let art = s.curator.paths.cache.join("art/moss");
        fs::create_dir_all(&art).unwrap();
        fs::write(art.join("cover.jpg"), "").unwrap();
        assert_eq!(CoverSource::of(&s.game()), CoverSource::Composed);

        let config = s.curator.paths.configs.join("moss.conf");
        fs::write(&config, format!("{CONFIG}APPID=42\n")).unwrap();
        assert_eq!(CoverSource::of(&s.game()), CoverSource::Composed, "Steam had nothing for it");
        fs::write(art.join(".inputs"), "").unwrap();
        assert_eq!((CoverSource::of(&s.game()), problem()), (CoverSource::Steam, None));
        fs::write(&config, format!("{CONFIG}APPID=480\n")).unwrap();
        assert_eq!(CoverSource::of(&s.game()), CoverSource::Composed);

        s.set_cover(&s.png(600, 900), false).unwrap();
        assert_eq!((CoverSource::of(&s.game()), problem()), (CoverSource::Custom(Some((600, 900))), None));
        fs::remove_dir_all(s.curator.data.join("covers")).unwrap();
        assert!(problem().unwrap().contains("missing"));
    }
}
