//! The commands beside the window, for the terminal, for scripts and for LLMs.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::add::{Looked, New, Proposal};
use crate::alas::Alas;
use crate::curate::{self, Change, MIN_COVER_WIDTH};
use crate::filter::Category;
use crate::folders;
use crate::launch::Launcher;
use crate::library::{self, Game, Library, Paths};
use crate::playtime::{self, Records};
use crate::proton;
use crate::settings::{Dirs, GameFolder};

const HELP: &str = "\
hako                        open the library
hako launcher [--hidden]    show the launcher above all windows, or hide it again; it stays in the
                            background (--hidden: start it there, without showing it)
hako run <slug> [args...]   start a game and wait for it
hako stop <slug>            end a running game
hako restart <slug>         restart Waydroid with an Android game in it, and wait for the game
hako list                   show every game, with its playtime
hako log <slug>             show the last run's log
hako open <slug>            open the game's folder
hako edit <slug>            open the game's config in $EDITOR
hako cfg <slug>             winecfg in the game's prefix
hako tricks <slug> <verb>...        winetricks in the game's prefix
hako exec <slug> <exe> [args...]    run another .exe in the game's prefix
hako ce <slug>              open Cheat Engine, attached to the game
hako add <folder> [--exe <path>] [--name <title>] [--category <name>]   register the game in a folder,
                            or each one if there are several
hako scan [--plain] [<folder>]      register every new game in a folder (or in those from the settings),
                            checked by the LLM from the settings unless it's --plain
hako install <setup.exe> <parent folder> [<title>]    run a GOG installer, then register the game
hako cover <slug>...        make covers again (--missing: for every game without one)
hako proton                 install the newest GE-Proton, if there's a newer one
hako import-lutris          take over the playtime Lutris has counted (again and again if you like)

hako llm                    print instructions for an LLM to fix titles and covers
hako games [games]          print game data as JSON, which the LLM asks for itself
hako set <slug> [--name <title>] [--cover <image>] [--category <name>]... [--exe <path>]
                [--appid <id>] [--saves <folder>] [--gpu nvidia|amd|intel] [--proton <build>] [--force]
                            change a game's settings (--category General: none;
                            --saves: as in %APPDATA%\\Studio\\Game, %GAME%\\save or ~/.config/game;
                            --force: take even a small or wide cover)

[games] is which games to include: slugs, --category <name>, or --all.
Without it, only those without a category (“General”).

To let Claude Code do it:     claude \"$(hako llm)\"
With a wish of your own:      claude \"$(hako llm) Only the category Puzzle.\"
";

/// Runs the command in `args` (without the program's name) and returns its exit code. `None` means
/// there's none, and the window should open; arguments for Rune's own tooling start with a dash and
/// end up there too.
pub fn run(args: &[String]) -> Option<Result<i32, String>> {
    let (command, rest) = args.split_first()?;
    let done = |result: Result<(), String>| result.map(|()| 0);
    let launcher = Launcher::from_env;
    Some(match (command.as_str(), rest) {
        ("launcher", []) => done(crate::ui::run_launcher(false)),
        ("launcher", [hidden]) if hidden == "--hidden" => done(crate::ui::run_launcher(true)),
        ("run", [slug, extra @ ..]) => launcher().run(slug, extra),
        // Started along with the page of ALAS, not by hand.
        ("alas-window", [dir, hemolane]) => done(Alas::new(dir, hemolane).end_with_window()),
        ("stop" | "kill", [slug]) => done(launcher().stop(slug)),
        ("restart", [slug]) => launcher().restart(slug),
        ("list", []) => done(list()),
        ("log", [slug]) => with_file(Command::new("less").arg("+G"), &Paths::from_env().log(slug)),
        ("edit", [slug]) => with_file(&mut editor(), &Paths::from_env().configs.join(format!("{slug}.conf"))),
        ("open", [slug]) => open(slug),
        ("cfg", [slug]) => launcher().run_in_prefix(slug, &["winecfg".into()]),
        ("tricks", [slug, verbs @ ..]) if !verbs.is_empty() => {
            let program: Vec<String> = std::iter::once("winetricks".into()).chain(verbs.iter().cloned()).collect();
            launcher().run_in_prefix(slug, &program)
        }
        ("exec", [slug, program @ ..]) if !program.is_empty() => launcher().run_in_prefix(slug, program),
        ("ce", [slug]) => done(launcher().cheat_engine(slug)),
        ("add", rest) => done(add(rest)),
        ("scan", folders) => done(scan(folders)),
        ("install", [setup, parent]) => done(install(setup, parent, None)),
        ("install", [setup, parent, name]) => done(install(setup, parent, Some(name))),
        ("cover", slugs) if !slugs.is_empty() => done(cover(slugs)),
        ("proton", []) => done(proton()),
        ("import-lutris", []) => done(import_lutris()),
        ("llm", []) => done(print(&instructions())),
        ("llm", _) => Err("llm takes nothing after it: the LLM gets the games itself, with “hako games”".into()),
        ("games", rest) => done(selected(rest).and_then(|games| print(&json(&games)))),
        ("set", rest) => done(set(rest)),
        ("help" | "--help" | "-h", _) => done(print(HELP)),
        (flag, _) if flag.starts_with('-') => return None,
        (other, _) => Err(format!("“{other}” isn't a command, or is missing something\n\n{HELP}")),
    })
}

fn load() -> Result<Library, String> {
    let paths = Paths::from_env();
    library::load(&paths).map_err(|e| format!("{}: {e}", paths.configs.display()))
}

fn list() -> Result<(), String> {
    let totals = Records::new(&Dirs::from_env().data).totals();
    let line = |g: &Game| {
        let played = totals.get(&g.slug).map(|p| playtime::duration(p.seconds)).unwrap_or_default();
        format!("{:<44} {:>7}  {}\n", g.slug, played, g.name)
    };
    print(&load()?.games.iter().map(line).collect::<String>())
}

fn editor() -> Command {
    // $EDITOR can hold arguments, as in "code --wait".
    let editor = std::env::var("EDITOR").unwrap_or_default();
    let mut words = editor.split_whitespace();
    let mut command = Command::new(words.next().unwrap_or("nano"));
    command.args(words);
    command
}

fn with_file(command: &mut Command, file: &Path) -> Result<i32, String> {
    if !file.is_file() {
        return Err(format!("there's no {}", file.display()));
    }
    let status = command.arg(file).status().map_err(|e| format!("{}: {e}", command.get_program().to_string_lossy()))?;
    Ok(status.code().unwrap_or(1))
}

fn open(slug: &str) -> Result<i32, String> {
    let library = load()?;
    let game = library.get(slug).ok_or_else(|| format!("no game has the slug “{slug}”"))?;
    if game.is_android() {
        return Err(format!("{} is in Waydroid's storage", game.name));
    }
    let folder = folders::home(game, &Dirs::from_env().settings().game_folders);
    Command::new("xdg-open").arg(folder).status().map(|s| s.code().unwrap_or(1)).map_err(|e| format!("xdg-open: {e}"))
}

fn add(args: &[String]) -> Result<(), String> {
    let mut new = New::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().cloned().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--exe" => new.exe = Some(value()?.into()),
            "--name" => new.name = Some(value()?),
            "--category" => new.category = Some(value()?),
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}\n\n{HELP}")),
            dir => new.dir = dir.into(),
        }
    }
    if new.dir.as_os_str().is_empty() {
        return Err("which folder?".into());
    }
    let launcher = Launcher::from_env();
    let known = load()?.games;
    let found = if new.exe.is_none() && new.name.is_none() {
        launcher.look_at_all(&new.dir, new.category.as_deref().unwrap_or_default(), &known)?
    } else {
        vec![launcher.look(&new, &known)?]
    };
    found.into_iter().try_for_each(|game| match game {
        Looked::Known(slug) => print(&format!("{slug}: already registered\n")),
        Looked::New(game) => take_in(&launcher, &game),
    })
}

fn take_in(launcher: &Launcher, game: &Proposal) -> Result<(), String> {
    let Some(slug) = launcher.take_in(game)? else { return Ok(()) };
    let game = launcher.game(&slug)?;
    let cover = curate::CoverSource::of(&game);
    print(&format!("{slug}: {} (cover: {})\n", game.exe, cover.label()))
}

fn scan(args: &[String]) -> Result<(), String> {
    let launcher = Launcher::from_env();
    let (plain, given): (Vec<_>, Vec<_>) = args.iter().partition(|a| *a == "--plain");
    let given = given.into_iter().map(|f| GameFolder { path: f.into(), category: None });
    let mut folders: Vec<GameFolder> = given.collect();
    if folders.is_empty() {
        folders.clone_from(&launcher.settings.game_folders);
    }
    if folders.is_empty() {
        return Err("which folder? There are none in the settings.".into());
    }
    for folder in folders {
        let (mut games, problems) = launcher.scan(&folder)?;
        problems.iter().for_each(|p| eprintln!("hako: {p}"));
        if let Some(llm) = launcher.settings.llm.as_ref().filter(|_| plain.is_empty() && !games.is_empty()) {
            eprintln!("Asking {} about {} new games…", llm.label(), games.len());
            launcher.consult(&folder.path, &mut games).unwrap_or_else(|e| eprintln!("hako: {e}"));
        }
        for game in &games {
            if game.doubt.is_empty() {
                take_in(&launcher, game)?;
            } else {
                print(&format!("left out {}: {}\n", game.dir.display(), game.doubt))?;
            }
        }
        let new = games.iter().filter(|g| g.doubt.is_empty()).count();
        print(&format!("{}: {new} new\n", folder.path.display()))?;
    }
    Ok(())
}

fn install(setup: &str, parent: &str, name: Option<&String>) -> Result<(), String> {
    let launcher = Launcher::from_env();
    let slug = launcher.install(Path::new(setup), Path::new(parent), name.map(String::as_str))?;
    let cover = launcher.make_cover(&launcher.game(&slug)?)?;
    print(&format!("{slug}: installed (cover: {})\n", cover.label()))
}

fn cover(slugs: &[String]) -> Result<(), String> {
    let launcher = Launcher::from_env();
    let library = load()?;
    let wanted: Vec<&Game> = if slugs == ["--missing"] {
        library.games.iter().filter(|g| g.cover.is_none()).collect()
    } else {
        let find = |s: &String| library.get(s).ok_or_else(|| format!("no game has the slug “{s}”"));
        slugs.iter().map(find).collect::<Result<_, _>>()?
    };
    wanted.into_iter().try_for_each(|game| {
        let source = launcher.make_cover(game)?;
        print(&format!("{}: {}\n", game.slug, source.label()))
    })
}

fn proton() -> Result<(), String> {
    let launcher = Launcher::from_env();
    let latest = proton::latest()?;
    if !launcher.wants(&latest) {
        return print(&format!("{} is the newest, and installed\n", latest.name));
    }
    print(&format!("Installing {}…\n", latest.name))?;
    launcher.install_proton(&latest, &mut |_| ())?;
    print("Done\n")
}

fn import_lutris() -> Result<(), String> {
    let home = std::env::home_dir().unwrap_or_default();
    let db = library::xdg("XDG_DATA_HOME", &home, ".local/share").join("lutris/pga.db");
    let import = Records::new(&Dirs::from_env().data).import_lutris(&db, &load()?.games)?;
    let mut games: Vec<_> = import.played.iter().collect();
    games.sort_by_key(|(_, p)| std::cmp::Reverse(p.seconds));
    let mut text = format!("Took over the playtime of {} games from Lutris:\n", games.len());
    for (slug, played) in games {
        text.push_str(&format!("  {:>7}  {slug}\n", playtime::duration(played.seconds)));
    }
    for (name, played) in &import.unmatched {
        text.push_str(&format!("Left out “{name}” ({}): no game here has that name.\n", playtime::duration(played.seconds)));
    }
    print(&text)
}

fn print(text: &str) -> Result<(), String> {
    match io::stdout().write_all(text.as_bytes()) {
        // As when piped into `head`.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result.map_err(|e| e.to_string()),
    }
}

fn selected(args: &[String]) -> Result<Vec<Game>, String> {
    let library = load()?;
    for broken in &library.broken {
        eprintln!("hako: left out {}.conf, which can't be read: {}", broken.slug, broken.error);
    }
    select(library, args)
}

fn select(library: Library, args: &[String]) -> Result<Vec<Game>, String> {
    let (mut slugs, mut categories) = (Vec::new(), Vec::new());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--all" => categories.push(Category::All),
            "--category" => {
                let name = args.next().ok_or("--category needs a name")?;
                let known = crate::filter::categories(&library.games);
                let found = known.iter().find(|c| c.label().to_lowercase() == name.to_lowercase()).cloned();
                let names = || known.iter().map(Category::label).collect::<Vec<_>>().join(", ");
                categories.push(found.ok_or_else(|| format!("there's no category “{name}”, only: {}", names()))?);
            }
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}\n\n{HELP}")),
            slug if library.get(slug).is_none() => return Err(format!("no game has the slug “{slug}”")),
            slug => slugs.push(slug),
        }
    }
    if slugs.is_empty() && categories.is_empty() {
        categories.push(Category::General);
    }
    let wanted = |g: &Game| slugs.contains(&g.slug.as_str()) || categories.iter().any(|c| c.contains(g));
    Ok(library.games.into_iter().filter(wanted).collect())
}

/// One game per line: compact, and still easy to read and to grep.
fn json(games: &[Game]) -> String {
    let lines: Vec<String> = games.iter().map(|g| curate::describe(g).to_string()).collect();
    format!("[\n{}\n]\n", lines.join(",\n"))
}

fn instructions() -> String {
    let program = library::own_program().display().to_string();
    include_str!("llm.md")
        .replace("'{{hako}}'", &shell_quote(&program))
        .replace("{{hako}}", &program)
        .replace("{{min_width}}", &MIN_COVER_WIDTH.to_string())
}

/// Bare when it needs no quotes, else in single ones.
fn shell_quote(word: &str) -> String {
    if word.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c)) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

fn set(args: &[String]) -> Result<(), String> {
    let (slug, change) = parse_set(args)?;
    Launcher::from_env().change(&slug, &change).map_err(|e| e.to_string())?;
    print(&format!("{slug}: done\n"))
}

fn parse_set(args: &[String]) -> Result<(String, Change), String> {
    let (mut slug, mut change) = (None, Change::default());
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || args.next().cloned().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--name" => change.name = Some(value()?),
            "--cover" => change.cover = Some(PathBuf::from(value()?)),
            "--category" => change.categories.get_or_insert_default().push(value()?),
            "--exe" => change.exe = Some(value()?),
            "--appid" => change.appid = Some(value()?),
            "--saves" => change.saves = Some(value()?),
            "--gpu" => change.gpu = Some(value()?),
            "--proton" => change.proton = Some(value()?),
            "--force" => change.force = true,
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}\n\n{HELP}")),
            _ if slug.is_some() => return Err(format!("what is “{arg}”? Quote titles with spaces.")),
            _ => slug = Some(arg.clone()),
        }
    }
    let slug = slug.ok_or_else(|| format!("which game?\n\n{HELP}"))?;
    if change == (Change { force: change.force, ..Change::default() }) {
        return Err(format!("nothing to change\n\n{HELP}"));
    }
    Ok((slug, change))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &[&str]) -> Vec<String> {
        line.iter().map(|a| a.to_string()).collect()
    }

    fn picked(line: &[&str]) -> Result<Vec<String>, String> {
        let game = |slug: &str, categories: &[&str]| Game {
            slug: slug.into(),
            name: slug.into(),
            categories: args(categories),
            ..Game::default()
        };
        let games = vec![game("moss", &[]), game("night", &["Horror"]), game("iron", &["Puzzle"])];
        let library = Library { games, broken: Vec::new() };
        select(library, &args(line)).map(|games| games.into_iter().map(|g| g.slug).collect())
    }

    #[test]
    fn other_categories_are_handed_over_only_when_asked_for() {
        assert_eq!(picked(&[]).unwrap(), ["moss"]);
        assert_eq!(picked(&["--category", "puzzle"]).unwrap(), ["iron"]);
        assert_eq!(picked(&["--all"]).unwrap().len(), 3);
        assert_eq!(picked(&["night"]).unwrap(), ["night"], "named, so asked for");
        assert!(picked(&["nope"]).is_err() && picked(&["--category", "nope"]).unwrap_err().ends_with("General, Horror, Puzzle, All") && picked(&["--bogus"]).is_err());
    }

    #[test]
    fn the_instructions_are_complete() {
        assert!(!instructions().contains("{{"), "every placeholder is filled in");
        assert!(run(&args(&["llm", "--all"])).unwrap().is_err(), "games don't go into the prompt");
        let game = Game { slug: "moss".into(), name: "Moss \"1\"".into(), ..Game::default() };
        let data: serde_json::Value = serde_json::from_str(&json(&[game])).unwrap();
        assert_eq!(data[0]["name"], "Moss \"1\"");
        assert_eq!(data[0]["cover"]["problem"], "missing");
    }

    #[test]
    fn set_needs_one_game_and_something_to_change() {
        let (slug, change) = parse_set(&args(&["moss", "--name", "Moss 2", "--cover", "/tmp/a b.jpg"])).unwrap();
        assert_eq!((slug.as_str(), change.name.as_deref()), ("moss", Some("Moss 2")));
        assert_eq!(change.cover, Some("/tmp/a b.jpg".into()));
        for bad in [&["moss"][..], &["--name", "x"], &["moss", "--name"], &["moss", "2", "--name", "x"], &["moss", "-x"]] {
            assert!(parse_set(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_commands_keep_the_window_closed() {
        assert!(run(&[]).is_none() && run(&args(&["--snap", "x.png"])).is_none());
        assert!(run(&args(&["bogus"])).unwrap().is_err());
        assert_eq!(shell_quote("/a/my apps/it's"), r"'/a/my apps/it'\''s'");
    }
}
