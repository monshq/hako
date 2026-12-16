//! Moving folders to the trash, as freedesktop.org describes it, so that file managers show them there
//! and can put them back.

use std::fs;
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::library::xdg;

/// Moves a file or folder to the trash of the drive it's on: the one in the home folder, or
/// `.Trash-<user id>` at the top of another drive. Either all of it moves or nothing does.
pub fn throw_away(path: &Path) -> io::Result<()> {
    let home = std::env::home_dir().unwrap_or_default();
    throw_into(path, &xdg("XDG_DATA_HOME", &home, ".local/share").join("Trash"))
}

fn throw_into(path: &Path, home_trash: &Path) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    let device = fs::symlink_metadata(&path)?.dev();
    let (trash, recorded) = if existing(home_trash).metadata()?.dev() == device {
        (home_trash.to_owned(), path.clone())
    } else {
        let top = top_of(&path, device);
        let user = fs::metadata("/proc/self")?.uid();
        // On other drives paths are relative, since those can be mounted elsewhere next time.
        (top.join(format!(".Trash-{user}")), path.strip_prefix(&top).map_err(io::Error::other)?.to_owned())
    };
    for folder in ["files", "info"] {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(trash.join(folder))?;
    }
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_string_lossy().into_owned();
    let mut n = 1;
    loop {
        let as_name = if n == 1 { name.clone() } else { format!("{name}.{n}") };
        n += 1;
        let (to, info) = (trash.join("files").join(&as_name), trash.join("info").join(format!("{as_name}.trashinfo")));
        // Creating the info file reserves the name.
        let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(&info) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            file => file?,
        };
        if fs::symlink_metadata(&to).is_ok() {
            fs::remove_file(&info)?;
            continue;
        }
        let text = format!("[Trash Info]\nPath={}\nDeletionDate={}\n", escape(&recorded), now()?);
        let moved = file.write_all(text.as_bytes()).and_then(|()| fs::rename(&path, &to));
        if moved.is_err() {
            fs::remove_file(&info).ok();
        }
        return moved;
    }
}

/// The closest folder that's there already.
fn existing(path: &Path) -> &Path {
    path.ancestors().find(|p| p.exists()).unwrap_or(Path::new("/"))
}

fn top_of(path: &Path, device: u64) -> PathBuf {
    let same = |p: &&Path| p.metadata().is_ok_and(|m| m.dev() == device);
    path.ancestors().skip(1).take_while(same).last().unwrap_or(Path::new("/")).to_owned()
}

fn escape(path: &Path) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~/".contains(&b);
    let bytes = path.as_os_str().as_bytes();
    bytes.iter().map(|&b| if plain(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Local time, which the standard library can't tell.
fn now() -> io::Result<String> {
    let out = Command::new("date").arg("+%Y-%m-%dT%H:%M:%S").output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_move_with_a_note_of_where_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join("data/Trash");
        let game = dir.path().join("Möss 1");
        for n in ["a", "b"] {
            fs::create_dir(&game).unwrap();
            fs::write(game.join("x"), n).unwrap();
            throw_into(&game, &trash).unwrap();
            assert!(!game.exists());
        }
        assert_eq!(fs::read_to_string(trash.join("files/Möss 1/x")).unwrap(), "a");
        assert_eq!(fs::read_to_string(trash.join("files/Möss 1.2/x")).unwrap(), "b", "nothing is replaced");
        let info = fs::read_to_string(trash.join("info/Möss 1.2.trashinfo")).unwrap();
        assert!(info.starts_with("[Trash Info]\nPath=/") && info.contains("/M%C3%B6ss%201\nDeletionDate=20"), "{info}");
        assert!(throw_into(&game, &trash).is_err(), "it's gone already");
        assert_eq!(fs::read_dir(trash.join("info")).unwrap().count(), 2);
    }
}
