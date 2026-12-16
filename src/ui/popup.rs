//! The launcher: the grid in a surface above all windows, from a process that stays in the
//! background with a tray icon. `hako launcher` shows it, or hides it again, through a socket.

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use rune::{
    Align, App, AppSpec, Availability, ExclusiveZone, KeyPolicy, OutsideArea, OutsideHoleFrame, OverlayHandle, OverlayInput, OverlayOptions,
    OverlaySpec, ScreenEdge, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec, Tx, el,
};

use super::{State, effects, view};
use crate::desktop;
use crate::filter::Category;
use crate::launch::Launcher;
use crate::library::own_program;
use crate::waydroid::arguments;
use crate::process::Runner;
use crate::settings::{Dirs, TrayClick};

const NAME: &str = "hako-launcher";
/// The largest it gets, and the most of the screen it takes.
const SIZE: (f32, f32) = (1080.0, 720.0);
const SHARE: f32 = 0.85;
/// How far from the top it opens when the desktop doesn't tell the size of the screen.
const MARGIN: f32 = 120.0;

const TOGGLE: &str = "toggle";

/// What the state knows about being the launcher.
#[derive(Default)]
pub(super) struct Popup {
    /// `None` in tests and snapshots.
    pub(super) surface: Option<OverlayHandle<State>>,
    pub(super) open: bool,
    /// The game started last from here: the launcher goes away once it's there.
    pub(super) waiting: Option<String>,
}

impl State {
    fn toggle_popup(&mut self, tx: &mut Tx) {
        match &self.popup {
            Some(popup) if popup.open => self.close_popup(),
            _ => self.open_popup(tx),
        }
    }

    /// Shows the launcher as if it had just been started, apart from failures nobody saw yet.
    pub(super) fn open_popup(&mut self, tx: &mut Tx) {
        let Some(popup) = &mut self.popup else { return };
        if popup.open {
            return;
        }
        popup.open = true;
        if let Some(surface) = &popup.surface {
            let screen = desktop::current().and_then(|d| d.screen());
            let (size, margin) = place(screen);
            surface.resize(size);
            surface.place(ScreenEdge::Top, margin);
            // What hears clicks outside lies above the launcher, and would take the ones inside too.
            surface.set_outside(Some(OutsideArea { holes: vec![[0.0, 0.0, size.0, size.1]], ..OutsideArea::default() }));
            surface.show();
            surface.request_keys();
        }
        (self.log, self.panel, self.menu) = (None, None, None);
        // The library's window may have changed them since.
        if let Some(backend) = &mut self.backend {
            self.settings = backend.read_settings();
        }
        self.category = Category::default();
        self.clear_search(tx);
        tx.focus(view::SEARCH, false);
        self.reload();
    }

    pub(super) fn close_popup(&mut self) {
        let Some(popup) = &mut self.popup else { return };
        (popup.open, popup.waiting) = (false, None);
        if let Some(surface) = &popup.surface {
            surface.hide();
        }
    }
}

/// The launcher's size and distance from the top, in the middle of the screen.
fn place(screen: Option<(f32, f32)>) -> ((f32, f32), f32) {
    let Some((width, height)) = screen else { return (SIZE, MARGIN) };
    let size = (SIZE.0.min(width * SHARE).round(), SIZE.1.min(height * SHARE).round());
    (size, ((height - size.1) / 2.0).round())
}

/// Shows or hides the launcher that runs already, or becomes it. `hidden` only makes sure that it
/// runs, for starting it with the desktop.
pub fn run(hidden: bool) -> Result<(), String> {
    let socket = socket();
    if let Ok(mut running) = UnixStream::connect(&socket) {
        if hidden {
            return Ok(());
        }
        return writeln!(running, "{TOGGLE}").map_err(|e| format!("the running launcher doesn't answer: {e}"));
    }
    let listener = listen(&socket).map_err(|e| format!("{}: {e}", socket.display()))?;

    super::limit_gpu_cache();
    let launcher = Launcher::from_env();
    let runner = Runner::from_env(launcher.dirs.paths.clone());
    super::START.set(Some((launcher, runner)));
    // The process has no window of its own: the library opens in another one, from the tray.
    let spec = AppSpec::new("hako", SIZE, || (), |(), _| el());
    let mut app = App::new(spec).app_id(super::APP_ID).args([]).windowless();
    let options = OverlayOptions { keys: KeyPolicy::Exclusive, input: OverlayInput::All, ..OverlayOptions::default() };
    let spec = OverlaySpec::new(NAME, SIZE, view::view)
        .options(options)
        .edge(ScreenEdge::Top)
        .align(Align::Center)
        .exclusive_zone(ExclusiveZone::Ignore)
        .outside(format!("{NAME}-outside"), |s: &mut State, _, _| s.close_popup())
        .outside_hole_frame(OutsideHoleFrame::Overlay)
        .setup(super::begin)
        .poll(super::poll)
        .on_key(super::on_key)
        .on_availability(|s, availability, _| {
            // As when its screen is unplugged.
            if availability == Availability::Unavailable {
                s.close_popup();
            }
        })
        .compositor(effects::Effects::default())
        // The game needs the graphics memory more.
        .release_gpu_when_hidden();
    let surface = app.overlay(spec, State { popup: Some(Popup::default()), ..State::new() });
    let itself = surface.clone();
    surface.update(move |s, tx| {
        s.popup = Some(Popup { surface: Some(itself), ..Popup::default() });
        if !hidden {
            s.open_popup(tx);
        }
    });

    let toggled = surface.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut line = String::new();
            if BufReader::new(stream).read_line(&mut line).is_ok() && line.trim() == TOGGLE {
                toggled.update(State::toggle_popup);
            }
        }
    });

    let quitting = app.handle();
    let on_tray = move |event| match event {
        // Read each time, since the library's window changes it.
        TrayEvent::Activate { .. } => match Dirs::from_env().settings().tray_click {
            TrayClick::Library => open_library(&surface),
            TrayClick::Launcher => surface.update(State::toggle_popup),
        },
        TrayEvent::Menu(id) => match id.as_str() {
            "show" => surface.update(State::open_popup),
            "library" => open_library(&surface),
            "quit" => {
                close_libraries();
                quitting.quit();
            }
            _ => {}
        },
        _ => {}
    };
    let tray = tray().and_then(|spec| Tray::new(spec, on_tray));
    if let Err(e) = &tray {
        eprintln!("hako: no tray icon: {e}");
    }
    // Quitting ends the process here, and leaves the socket for the next one to take over.
    app.try_run()
}

fn socket() -> PathBuf {
    crate::process::runtime_dir().join("launcher.sock")
}

/// Takes the socket over from a launcher that's gone.
fn listen(socket: &PathBuf) -> io::Result<UnixListener> {
    if let Some(dir) = socket.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::remove_file(socket).ok();
    UnixListener::bind(socket)
}

fn tray() -> Result<TraySpec, rune::TrayError> {
    let item = |id: &str, label: &str| TrayItem::Action { id: id.into(), label: label.into(), enabled: true };
    let icon = TrayIcon::from_png(include_bytes!("../../assets/hako.png"))?;
    Ok(TraySpec::new("hako", "hako", icon).tooltip("hako").menu(vec![
        item("show", "Show launcher"),
        item("library", "Open library"),
        TrayItem::Separator,
        item("quit", "Quit"),
    ]))
}

/// Goes to the library's window, or opens it in a process of its own, which outlives this one.
fn open_library(launcher: &OverlayHandle<State>) {
    launcher.update(|s, _| s.close_popup()); // It would cover the library.
    if let Some(desktop) = desktop::current() {
        let open = desktop.windows().unwrap_or_default().into_iter().find(|w| w.app_id == super::APP_ID);
        if open.is_some_and(|w| desktop.focus_window(w.id).is_some()) {
            return;
        }
    }
    let mut command = Command::new(own_program());
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    match command.spawn() {
        Ok(mut child) => drop(thread::spawn(move || child.wait())),
        Err(e) => eprintln!("hako: couldn't open the library: {e}"),
    }
}

/// Closes the library's window, as quitting is about all of hako. Games go on.
fn close_libraries() {
    let pids = libraries(Path::new("/proc"), &own_program());
    if !pids.is_empty() && let Err(e) = Command::new("kill").args(pids.iter().map(u32::to_string)).status() {
        eprintln!("hako: couldn't close the library: {e}");
    }
}

/// The processes of the library: this same program, without a command to do something else.
fn libraries(proc: &Path, program: &Path) -> Vec<u32> {
    let pids = fs::read_dir(proc).into_iter().flatten().flatten().filter_map(|e| e.file_name().to_str()?.parse().ok());
    let is_library = |pid: &u32| {
        // An update since it was opened leaves this mark.
        let exe = fs::read_link(proc.join(format!("{pid}/exe"))).unwrap_or_default();
        let exe = exe.to_string_lossy();
        Path::new(exe.strip_suffix(" (deleted)").unwrap_or(&exe)) == program
            && arguments(proc, *pid).iter().skip(1).all(String::is_empty)
    };
    pids.filter(is_library).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quitting_finds_the_library_but_no_game_that_runs() {
        let proc = tempfile::tempdir().unwrap();
        let process = |pid: u32, exe: &str, cmdline: &str| {
            let dir = proc.path().join(pid.to_string());
            fs::create_dir_all(&dir).unwrap();
            std::os::unix::fs::symlink(exe, dir.join("exe")).unwrap();
            fs::write(dir.join("cmdline"), cmdline).unwrap();
        };
        process(1, "/bin/hako", "hako\0launcher\0");
        process(2, "/bin/hako", "hako\0run\0moss\0");
        process(3, "/bin/hako (deleted)", "/bin/hako\0");
        process(4, "/bin/hako", "hako\0");
        process(5, "/elsewhere/hako", "hako\0");
        let mut found = libraries(proc.path(), Path::new("/bin/hako"));
        found.sort_unstable();
        assert_eq!(found, [3, 4]);
    }

    #[test]
    fn it_fits_the_screen_in_the_middle() {
        assert_eq!(place(Some((1706.0, 1066.0))), ((1080.0, 720.0), 173.0));
        assert_eq!(place(Some((1000.0, 600.0))), ((850.0, 510.0), 45.0));
        assert_eq!(place(None), (SIZE, MARGIN));
    }

    #[test]
    fn a_socket_left_behind_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("hako/launcher.sock");
        drop(listen(&socket).unwrap());
        assert!(socket.exists());
        let _listener = listen(&socket).unwrap();
        assert!(UnixStream::connect(&socket).is_ok());
    }
}
