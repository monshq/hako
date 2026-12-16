//! Having an LLM check new games before they're added. It may only read and search; what it answers is
//! checked here, and the user sees it before anything is written.

use std::fs::{self, File};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::add::{Proposal, is_program};
use crate::launch::Launcher;
use crate::saves;
use crate::settings::{Agent, Llm};

/// Games per question: small enough for models that run at home.
const AT_ONCE: usize = 6;
/// The longest to wait for the answer to one question.
const PATIENCE: Duration = Duration::from_secs(20 * 60);

impl Agent {
    pub fn label(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code",
            Agent::Opencode => "OpenCode",
        }
    }
}

impl Llm {
    pub fn label(&self) -> String {
        let program = self.program.label();
        if self.model.is_empty() { program.to_owned() } else { format!("{program} ({})", self.model) }
    }

    /// The command that reads a question from its input and prints the answer. It can't write files,
    /// run programs, or read outside the folder it's started in.
    fn command(&self) -> Command {
        let mut command;
        match self.program {
            Agent::Claude => {
                const TOOLS: &str = "Read,Glob,Grep,WebSearch,WebFetch";
                command = Command::new("claude");
                command.args(["-p", "--restricted", "--strict-mcp-config", "--no-session-persistence"]);
                command.args(["--tools", TOOLS, "--allowedTools", TOOLS]);
            }
            Agent::Opencode => {
                let allowed = json!({ "permission": {
                    "*": "deny", "read": "allow", "glob": "allow", "grep": "allow", "list": "allow",
                    "websearch": "allow", "webfetch": "allow",
                }});
                command = Command::new("opencode");
                command.arg("run").env("OPENCODE_CONFIG_CONTENT", allowed.to_string()).env("OPENCODE_ENABLE_EXA", "1");
            }
        }
        if !self.model.is_empty() {
            command.args(["--model", &self.model]);
        }
        command
    }
}

impl Launcher {
    /// Has the LLM from the settings check `games`, all found below `folder`. What it gets wrong or
    /// leaves out stays as it was. Returns what went wrong, if anything did.
    pub fn consult(&self, folder: &Path, games: &mut [Proposal]) -> Result<(), String> {
        let Some(llm) = &self.settings.llm else { return Ok(()) };
        for some in games.chunks_mut(AT_ONCE) {
            let answer = self.ask(llm.command(), folder, &question(some), PATIENCE)?;
            apply(&answer, some)?;
        }
        Ok(())
    }

    fn ask(&self, mut command: Command, folder: &Path, question: &str, patience: Duration) -> Result<String, String> {
        let program = command.get_program().to_string_lossy().into_owned();
        let files = self.dirs.data.join("llm");
        let told = |e: std::io::Error| format!("{program}: {e}");
        fs::create_dir_all(&files).map_err(told)?;
        let file = |name: &str| files.join(name);
        fs::write(file("question.md"), question).map_err(told)?;
        command.current_dir(folder).stdin(File::open(file("question.md")).map_err(told)?);
        command.stdout(File::create(file("answer.md")).map_err(told)?).stderr(File::create(file("errors.log")).map_err(told)?);
        // A group of its own, so that everything it started can be ended with it.
        let mut child = command.process_group(0).spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("{program} isn't installed"),
            _ => told(e),
        })?;
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().map_err(told)? {
                break status;
            }
            if start.elapsed() > patience {
                let group = format!("-{}", child.id());
                Command::new("kill").args(["-9", "--", &group]).stderr(Stdio::null()).status().ok();
                child.wait().ok();
                return Err(format!("{program} didn't answer within {} minutes", patience.as_secs() / 60));
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let answer = fs::read_to_string(file("answer.md")).map_err(told)?;
        if !status.success() {
            let errors = fs::read_to_string(file("errors.log")).unwrap_or_default();
            let said = errors.lines().chain(answer.lines()).rfind(|l| !l.trim().is_empty()).unwrap_or("no reason given").to_owned();
            return Err(format!("{program} failed: {said}"));
        }
        Ok(answer)
    }
}

fn question(games: &[Proposal]) -> String {
    let game = |(id, g): (usize, &Proposal)| {
        let exe = g.exe.strip_prefix(&g.dir).unwrap_or(&g.exe);
        let mut files: Vec<String> = fs::read_dir(g.exe.parent().unwrap_or(&g.dir))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        files.truncate(40);
        json!({ "id": id, "dir": g.dir, "name": g.name, "exe": exe, "appid": g.appid, "files_beside_exe": files }).to_string()
    };
    let games: Vec<String> = games.iter().enumerate().map(game).collect();
    format!("{}```json\n[\n{}\n]\n```\n", include_str!("discover.md"), games.join(",\n"))
}

/// The last JSON list of objects in a text: models like to talk around it.
fn last_list(text: &str) -> Option<Vec<Value>> {
    text.rmatch_indices('[').find_map(|(at, _)| {
        let list = serde_json::Deserializer::from_str(&text[at..]).into_iter::<Vec<Value>>().next()?.ok()?;
        list.first().is_some_and(|g| g.get("id").is_some()).then_some(list)
    })
}

/// Takes over what's usable of the LLM's answer.
fn apply(answer: &str, games: &mut [Proposal]) -> Result<(), String> {
    let list = last_list(answer).ok_or("the LLM's answer has no list of games in it")?;
    for said in list {
        let id = said["id"].as_u64().or_else(|| said["id"].as_str()?.parse().ok());
        let Some(game) = id.and_then(|id| games.get_mut(usize::try_from(id).ok()?)) else { continue };
        let text = |field: &str| {
            let value = match &said[field] {
                Value::Number(n) => n.to_string(),
                value => value.as_str().unwrap_or_default().trim().to_owned(),
            };
            Some(value).filter(|v| !v.is_empty() && !v.chars().any(char::is_control))
        };
        if let Some(name) = text("name") {
            game.name = name;
        }
        if let Some(exe) = text("exe").and_then(|exe| program(&game.dir, &exe)) {
            game.exe = exe;
        }
        if let Some(appid) = text("appid").filter(|a| a.chars().all(|c| c.is_ascii_digit())) {
            game.appid = appid;
        }
        if let Some(saves) = text("saves").filter(|s| saves::is_valid(s)) {
            game.saves = saves;
        }
        if let Some(cover) = text("cover").filter(|c| c.starts_with("https://")) {
            game.cover = cover;
        }
        if let Some(doubt) = text("skip") {
            game.doubt = doubt;
        }
    }
    Ok(())
}

/// A program the LLM named, if it's really there and in the game's folder.
fn program(dir: &Path, exe: &str) -> Option<PathBuf> {
    let exe = dir.join(exe.replace('\\', "/")).canonicalize().ok()?;
    (exe.starts_with(dir) && exe.is_file() && is_program(&exe)).then_some(exe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::testing::Setup;

    fn game(dir: &Path) -> Proposal {
        fs::create_dir_all(dir.join("bin")).unwrap();
        for file in ["moss.exe", "bin/real.exe", "notes.txt"] {
            fs::write(dir.join(file), "").unwrap();
        }
        let dir = dir.canonicalize().unwrap();
        Proposal { exe: dir.join("moss.exe"), dir, name: "Moss.v1".into(), appid: "480".into(), ..Proposal::default() }
    }

    #[test]
    fn only_what_holds_up_is_taken_from_an_answer() {
        let dir = tempfile::tempdir().unwrap();
        let before = game(&dir.path().join("Moss"));
        let mut games = vec![before.clone(), before.clone(), before.clone()];
        let answer = r#"I looked at [both] of them, see [1].
```json
[{"id": 0, "name": "Moss", "exe": "bin\\real.exe", "appid": 42, "saves": "%LOCALLOW%\\A\\Moss", "cover": "https://x/y.jpg", "skip": ""},
 {"id": "1", "name": " ", "exe": "../../../../bin/sh", "appid": "x", "saves": "C:\\saves", "cover": "http://x", "skip": "a tool"},
 {"id": 9, "name": "Nobody"}]
```
Anything else [let me know]?"#;
        apply(answer, &mut games).unwrap();
        let expected = Proposal {
            name: "Moss".into(),
            exe: before.dir.join("bin/real.exe"),
            appid: "42".into(),
            saves: r"%LOCALLOW%\A\Moss".into(),
            cover: "https://x/y.jpg".into(),
            ..before.clone()
        };
        assert_eq!(games, [expected, Proposal { doubt: "a tool".into(), ..before.clone() }, before.clone()]);
        assert!(apply("I found nothing, sorry.", &mut games).is_err());
        assert_eq!((program(&before.dir, "notes.txt"), program(&before.dir, "gone.exe")), (None, None));
    }

    #[test]
    fn the_question_goes_in_and_the_answer_comes_out() {
        let s = Setup::new();
        let game = game(&s.dir.path().join("Moss"));
        let sh = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            command
        };
        let ask = |script: &str, patience: u64| s.launcher.ask(sh(script), &game.dir, &question(std::slice::from_ref(&game)), Duration::from_secs(patience));
        let echoed = ask("cat; pwd", 60).unwrap();
        assert!(echoed.contains(r#""exe":"moss.exe""#) && echoed.contains(r#""notes.txt""#), "{echoed}");
        assert!(echoed.ends_with("/Moss\n"), "it runs where it may read");
        assert!(ask("echo oops >&2; exit 3", 60).unwrap_err().ends_with("failed: oops"));
        assert!(ask("sleep 30 & wait", 0).unwrap_err().contains("didn't answer"));
        let missing = s.launcher.ask(Command::new("no-such-llm"), &game.dir, "", PATIENCE);
        assert!(missing.unwrap_err().contains("isn't installed"));
    }
}
