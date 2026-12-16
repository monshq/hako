//! The little the app asks of the desktop's window manager: which windows are open, and moving one
//! to a workspace. Wayland has no common way to do this, so each one needs its own few lines here.
//! Everything else works without.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub id: u64,
    pub app_id: String,
}

pub trait Desktop: Send {
    fn name(&self) -> &'static str;
    fn windows(&self) -> Option<Vec<Window>>;
    /// Workspaces with a name of their own, which is all that can be relied on to stay.
    fn workspaces(&self) -> Option<Vec<String>>;
    /// The size of the screen in use, in points.
    fn screen(&self) -> Option<(f32, f32)>;
    fn focus_window(&self, window: u64) -> Option<()>;
    /// Moves a window, and switches to it if `follow`.
    fn move_window(&self, window: u64, workspace: &str, follow: bool) -> Option<()>;
}

/// The running desktop, if it's one the app knows.
pub fn current() -> Option<Box<dyn Desktop>> {
    let socket = std::env::var_os("NIRI_SOCKET")?;
    Some(Box::new(Niri { socket: socket.into() }))
}

struct Niri {
    socket: PathBuf,
}

impl Niri {
    fn ask(&self, request: &Value) -> Option<Value> {
        let mut socket = UnixStream::connect(&self.socket).ok()?;
        socket.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
        socket.write_all(format!("{request}\n").as_bytes()).ok()?;
        let mut reply = String::new();
        BufReader::new(socket).read_line(&mut reply).ok()?;
        serde_json::from_str::<Value>(&reply).ok()?.get_mut("Ok").map(Value::take)
    }
}

impl Desktop for Niri {
    fn name(&self) -> &'static str {
        "niri"
    }

    fn windows(&self) -> Option<Vec<Window>> {
        let reply = self.ask(&json!("Windows"))?;
        let window = |w: &Value| Some(Window { id: w["id"].as_u64()?, app_id: w["app_id"].as_str()?.to_owned() });
        Some(reply["Windows"].as_array()?.iter().filter_map(window).collect())
    }

    fn workspaces(&self) -> Option<Vec<String>> {
        let reply = self.ask(&json!("Workspaces"))?;
        let mut named: Vec<(u64, String)> = reply["Workspaces"]
            .as_array()?
            .iter()
            .filter_map(|w| Some((w["idx"].as_u64()?, w["name"].as_str()?.to_owned())))
            .collect();
        named.sort();
        Some(named.into_iter().map(|(_, name)| name).collect())
    }

    fn screen(&self) -> Option<(f32, f32)> {
        let reply = self.ask(&json!("FocusedOutput"))?;
        let logical = &reply["FocusedOutput"]["logical"];
        Some((logical["width"].as_f64()? as f32, logical["height"].as_f64()? as f32))
    }

    fn move_window(&self, window: u64, workspace: &str, follow: bool) -> Option<()> {
        let reference = json!({ "Name": workspace });
        self.ask(&json!({ "Action": { "MoveWindowToWorkspace":
            { "window_id": window, "reference": reference, "focus": follow } } }))?;
        if follow {
            self.focus_window(window)?;
        }
        Some(())
    }

    fn focus_window(&self, window: u64) -> Option<()> {
        self.ask(&json!({ "Action": { "FocusWindow": { "id": window } } })).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// A niri that answers each request with the next of `replies`, and returns what it was asked.
    fn niri(replies: &'static [&'static str]) -> (Niri, std::thread::JoinHandle<Vec<String>>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("niri");
        let listener = UnixListener::bind(&socket).unwrap();
        let asked = std::thread::spawn(move || {
            let answer = |reply: &&str| {
                let (stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(&stream).read_line(&mut line).unwrap();
                (&stream).write_all(format!("{reply}\n").as_bytes()).unwrap();
                line.trim().to_owned()
            };
            replies.iter().map(answer).collect()
        });
        (Niri { socket }, asked, dir)
    }

    #[test]
    fn niri_lists_windows_and_named_workspaces() {
        let (niri, asked, _dir) = niri(&[
            r#"{"Ok":{"Windows":[{"id":7,"app_id":"moss.exe"},{"id":8,"app_id":null}]}}"#,
            r#"{"Ok":{"Workspaces":[{"idx":3,"name":"game"},{"idx":4,"name":null},{"idx":1,"name":"main"}]}}"#,
            r#"{"Err":"no"}"#,
        ]);
        assert_eq!(niri.windows(), Some(vec![Window { id: 7, app_id: "moss.exe".into() }]));
        assert_eq!(niri.workspaces(), Some(vec!["main".into(), "game".into()]));
        assert_eq!(niri.windows(), None);
        assert_eq!(asked.join().unwrap(), ["\"Windows\"", "\"Workspaces\"", "\"Windows\""]);
    }

    #[test]
    fn niri_moves_by_name_and_follows_only_if_asked() {
        let (niri, asked, _dir) = niri(&[r#"{"Ok":"Handled"}"#; 3]);
        niri.move_window(7, "game", false).unwrap();
        niri.move_window(7, "game", true).unwrap();
        let asked = asked.join().unwrap();
        assert!(asked[0].contains(r#""focus":false"#) && asked[0].contains(r#"{"Name":"game"}"#));
        assert!(asked[2].contains("FocusWindow"));
    }
}
