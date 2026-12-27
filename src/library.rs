//! Reading wingame's game configs and art. Nothing here writes to either (`curate` does).

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use crate::alas::Alas;

/// Where wingame keeps its files, resolved as `wingame` itself does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub configs: PathBuf,
    /// wingame's cache: `<slug>.log` files and the `art` folder.
    pub cache: PathBuf,
}

impl Paths {
    pub fn from_env() -> Paths {
        let home = std::env::home_dir().unwrap_or_default();
        Paths {
            configs: xdg("XDG_CONFIG_HOME", &home, ".config").join("wingame"),
            cache: xdg("XDG_CACHE_HOME", &home, ".cache").join("wingame"),
        }
    }

    pub fn log(&self, slug: &str) -> PathBuf {
        self.cache.join(format!("{slug}.log"))
    }

    fn cover(&self, slug: &str) -> PathBuf {
        self.cache.join("art").join(slug).join("cover.jpg")
    }
}

/// `$var`, or `~/fallback` when it's unset or empty (bash's `${var:-fallback}`).
pub(crate) fn xdg(var: &str, home: &Path, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(dir) if !dir.is_empty() => dir.into(),
        _ => home.join(fallback),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Game {
    /// The config's file name without `.conf`; what every wingame command takes.
    pub slug: String,
    pub name: String,
    pub exe: String,
    pub appid: String,
    pub proton: String,
    pub gpu: String,
    pub args: Vec<String>,
    pub categories: Vec<String>,
    /// `SAVES=`: where its saves are, in the spelling that `saves` explains, or empty if unknown.
    pub saves: String,
    /// `COVER=`: the picture wingame is told to make the art from, or empty.
    pub custom_cover: String,
    /// The portrait cover `wingame sync` made, if there is one.
    pub cover: Option<Cover>,
    /// `ANDROID=`: the package of an Android app, which runs in Waydroid instead of `exe`, or empty.
    pub android: String,
    /// `ALAS=`: the folder of AzurLaneAutoScript, which then starts along with the game, or empty.
    pub alas: String,
    /// `HEMOLANE=`: the folder of Hemolane, to show instead of ALAS's own page, or empty.
    pub hemolane: String,
}

impl Game {
    pub fn is_android(&self) -> bool {
        !self.android.is_empty()
    }

    pub fn alas(&self) -> Option<Alas> {
        (!self.alas.is_empty()).then(|| Alas::new(&self.alas, &self.hemolane))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cover {
    pub path: PathBuf,
    /// Tells a cover that `wingame art` redid from the one already loaded.
    pub modified: Option<SystemTime>,
}

/// A config bash couldn't evaluate, with what it said.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrokenConfig {
    pub slug: String,
    pub error: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Library {
    /// Sorted by name.
    pub games: Vec<Game>,
    pub broken: Vec<BrokenConfig>,
}

impl Library {
    pub fn get(&self, slug: &str) -> Option<&Game> {
        self.games.iter().find(|g| g.slug == slug)
    }
}

/// Evaluates every config in `$1` the way wingame does (same defaults, same shell options), each in
/// its own subshell so one config can't affect the next. Records go to fd 3 as NUL-separated fields,
/// written only once a config has evaluated fully. Anything a config prints is kept out of them.
const EVAL: &str = r#"
exec 3>&1 </dev/null
for __f in "$1"/*.conf; do
    [[ -e $__f ]] || continue
    __slug=${__f##*/} __slug=${__slug%.conf}
    __err=$(
        exec 2>&1 >/dev/null
        set -euo pipefail
        NAME='' EXE='' APPID='' PROTON='' GPU=nvidia COVER='' SAVES='' ANDROID='' ALAS='' HEMOLANE='' ARGS=() CATEGORIES=()
        source "$__f" 3>&-
        printf '%s\0' ok "$__slug" "$NAME" "$EXE" "$APPID" "$PROTON" "$GPU" "$COVER" "$SAVES" "$ANDROID" "$ALAS" "$HEMOLANE" \
            "${#ARGS[@]}" "${ARGS[@]}" "${#CATEGORIES[@]}" "${CATEGORIES[@]}" >&3
    )
    __status=$?
    ((__status == 0)) || printf '%s\0' error "$__slug" "${__err:-exited with status $__status}" >&3
done
"#;

/// Loads every game. Blocks while bash runs (a fraction of a second for a hundred games).
pub fn load(paths: &Paths) -> io::Result<Library> {
    // Without this check a missing folder looks like an empty library.
    std::fs::read_dir(&paths.configs)?;
    let out = Command::new("bash")
        .args(["--noprofile", "--norc", "-c", EVAL, "hako"])
        .arg(&paths.configs)
        .env_remove("BASH_ENV")
        .stderr(Stdio::piped())
        .output()?;
    if !out.status.success() && out.stdout.is_empty() && !out.stderr.is_empty() {
        return Err(io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_owned()));
    }
    let mut library = parse(&out.stdout).ok_or_else(|| io::Error::other("bash returned a malformed game list"))?;
    for game in &mut library.games {
        game.cover = cover(paths.cover(&game.slug));
    }
    library.games.sort_by_cached_key(|g| (g.name.to_lowercase(), g.slug.clone()));
    Ok(library)
}

fn cover(path: PathBuf) -> Option<Cover> {
    let meta = path.metadata().ok().filter(|m| m.is_file())?;
    Some(Cover { path, modified: meta.modified().ok() })
}

/// The records `EVAL` prints, or `None` when they're cut short.
fn parse(out: &[u8]) -> Option<Library> {
    let mut library = Library::default();
    let mut fields = out.split(|b| *b == 0).map(|f| String::from_utf8_lossy(f).into_owned());
    loop {
        match fields.next()?.as_str() {
            // What follows the last NUL.
            "" => return fields.next().is_none().then_some(library),
            "ok" => {
                let slug = fields.next()?;
                let name = fields.next()?;
                library.games.push(Game {
                    name: if name.trim().is_empty() { slug.clone() } else { name },
                    slug,
                    exe: fields.next()?,
                    appid: fields.next()?,
                    proton: fields.next()?,
                    gpu: fields.next()?,
                    custom_cover: fields.next()?,
                    saves: fields.next()?,
                    android: fields.next()?,
                    alas: fields.next()?,
                    hemolane: fields.next()?,
                    args: array(&mut fields)?,
                    categories: array(&mut fields)?.into_iter().filter(|c| !c.is_empty()).collect(),
                    cover: None,
                });
            }
            "error" => library.broken.push(BrokenConfig { slug: fields.next()?, error: fields.next()? }),
            _ => return None,
        }
    }
}

fn array(fields: &mut impl Iterator<Item = String>) -> Option<Vec<String>> {
    let len = fields.next()?.parse().ok()?;
    (0..len).map(|_| fields.next()).collect()
}

/// The program to launch games with: this one, or `$HAKO_WINGAME` to try things without games.
pub fn run_command() -> OsString {
    std::env::var_os("HAKO_WINGAME").unwrap_or_else(|| own_program().into())
}

/// The path of this program, also after a rebuild or update replaced the file it was started from.
pub fn own_program() -> PathBuf {
    let path = std::env::current_exe().unwrap_or_else(|_| "hako".into());
    match path.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
        Some(replaced) => replaced.into(),
        None => path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Loads configs given as (slug, contents), with covers for the slugs in `art`.
    fn load_configs(configs: &[(&str, &str)], art: &[&str]) -> Library {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths { configs: dir.path().join("config"), cache: dir.path().join("cache") };
        fs::create_dir_all(&paths.configs).unwrap();
        for (slug, contents) in configs {
            fs::write(paths.configs.join(format!("{slug}.conf")), contents).unwrap();
        }
        for slug in art {
            let cover = paths.cover(slug);
            fs::create_dir_all(cover.parent().unwrap()).unwrap();
            fs::write(cover, "jpeg").unwrap();
        }
        load(&paths).unwrap()
    }

    #[test]
    fn reads_every_field_with_bash_quoting_and_arrays() {
        let library = load_configs(
            &[(
                "moss",
                r#"
NAME="Moss \"&\" Mortar's \$5"   # a comment
EXE='/games/Moss & Mortar (v1.2)/Moss $HOME.exe'
APPID="123"
PROTON="GE-Proton10-1"
GPU=amd
ARGS=(-windowed "--name=two words" '' $'tab\there'
      --last)
CATEGORIES=("Co-op" 'City Builder')
export SOME_FLAG="1"
"#,
            )],
            &["moss"],
        );
        assert_eq!(library.broken, []);
        let game = &library.games[0];
        assert_eq!(game.slug, "moss");
        assert_eq!(game.name, r#"Moss "&" Mortar's $5"#);
        assert_eq!(game.exe, "/games/Moss & Mortar (v1.2)/Moss $HOME.exe");
        assert_eq!((game.appid.as_str(), game.proton.as_str(), game.gpu.as_str()), ("123", "GE-Proton10-1", "amd"));
        assert_eq!(game.args, ["-windowed", "--name=two words", "", "tab\there", "--last"]);
        assert_eq!(game.categories, ["Co-op", "City Builder"]);
        assert!(game.cover.as_ref().unwrap().path.ends_with("art/moss/cover.jpg"));
    }

    #[test]
    fn missing_fields_get_wingames_defaults_and_nothing_leaks_between_configs() {
        let library = load_configs(
            &[("a", "NAME=A\nGPU=amd\nCATEGORIES=(X)\nARGS=(1)\nexport LEAK=1"), ("b", "EXE=/b.exe\nNAME=${LEAK:-}")],
            &[],
        );
        let b = library.get("b").unwrap();
        assert_eq!((b.name.as_str(), b.gpu.as_str()), ("b", "nvidia"));
        assert!(b.args.is_empty() && b.categories.is_empty() && b.cover.is_none());
    }

    #[test]
    fn a_broken_config_is_reported_and_the_rest_still_load() {
        let library = load_configs(
            &[
                ("fine", "NAME=Fine"),
                ("syntax", "NAME=\"unclosed"),
                ("unset", "NAME=$NO_SUCH_VARIABLE_HERE"),
                ("exits", "NAME=X; exit 3"),
                ("noisy", "echo hello; echo oops >&2; NAME=Noisy"),
            ],
            &[],
        );
        assert_eq!(library.games.iter().map(|g| &g.name).collect::<Vec<_>>(), ["Fine", "Noisy"]);
        let error = |slug: &str| &library.broken.iter().find(|b| b.slug == slug).unwrap().error;
        assert_eq!(library.broken.len(), 3);
        assert!(error("unset").contains("NO_SUCH_VARIABLE_HERE"));
        assert!(!error("syntax").is_empty());
        assert_eq!(error("exits"), "exited with status 3");
    }

    #[test]
    fn games_sort_by_name_ignoring_case() {
        let library = load_configs(&[("1", "NAME=beta"), ("2", "NAME=Alpha"), ("3", "NAME=Gamma")], &[]);
        assert_eq!(library.games.iter().map(|g| &g.name).collect::<Vec<_>>(), ["Alpha", "beta", "Gamma"]);
    }

    #[test]
    fn no_configs_is_an_empty_library_and_no_folder_an_error() {
        assert_eq!(load_configs(&[], &[]), Library::default());
        let gone = Paths { configs: "/nonexistent/wingame".into(), cache: "/nonexistent".into() };
        assert!(load(&gone).is_err());
    }
}
