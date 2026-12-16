//! Fetching new GE-Proton builds from GitHub.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

use crate::launch::{Launcher, version};
use crate::web;

const LATEST: &str = "https://api.github.com/repos/GloriousEggroll/proton-ge-custom/releases/latest";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub name: String,
    archive: String,
    checksum: String,
    /// Of the archive, in bytes; 0 if GitHub doesn't say.
    size: u64,
}

/// How far installing a build is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Downloading { done: u64, size: u64 },
    Checking,
    Unpacking,
}

pub fn latest() -> Result<Release, String> {
    release(&web::json(LATEST)?).ok_or_else(|| "GitHub's answer has no build for this computer".into())
}

fn release(answer: &Value) -> Option<Release> {
    let assets = answer["assets"].as_array()?;
    let find = |ending: &str| {
        let wanted = |a: &&Value| a["name"].as_str().is_some_and(|n| n.ends_with(ending) && !n.contains("aarch64") && !n.contains("arm64"));
        assets.iter().find(wanted)
    };
    let archive = find(".tar.gz")?;
    Some(Release {
        name: archive["name"].as_str()?.strip_suffix(".tar.gz")?.to_owned(),
        archive: archive["browser_download_url"].as_str()?.to_owned(),
        size: archive["size"].as_u64().unwrap_or(0),
        checksum: find(".sha512sum")?["browser_download_url"].as_str()?.to_owned(),
    })
}

impl Launcher {
    /// Whether `release` is newer than everything installed.
    pub fn wants(&self, release: &Release) -> bool {
        self.installed_protons().last().is_none_or(|newest| version(newest) < version(&release.name))
    }

    /// Downloads, checks and unpacks a build. Games without a build of their own then use it.
    pub fn install_proton(&self, release: &Release, step: &mut dyn FnMut(Step)) -> Result<(), String> {
        fs::create_dir_all(&self.protons).map_err(|e| e.to_string())?;
        // Beside its destination, so the finished folder only needs a new name.
        let work = self.protons.join(format!(".gameui-{}", std::process::id()));
        let result = self.unpack(release, &work, step);
        fs::remove_dir_all(&work).ok();
        result
    }

    fn unpack(&self, release: &Release, work: &PathBuf, step: &mut dyn FnMut(Step)) -> Result<(), String> {
        fs::create_dir_all(work).map_err(|e| e.to_string())?;
        let archive = work.join("proton.tar.gz");
        let size = release.size;
        step(Step::Downloading { done: 0, size });
        web::download(&release.archive, &archive, &mut |done| step(Step::Downloading { done, size }))?;
        step(Step::Checking);
        let sums = web::text(&release.checksum)?;
        let expected = sums.split_whitespace().next().unwrap_or_default().to_lowercase();
        let sum = Command::new("sha512sum").arg(&archive).output().map_err(|e| format!("sha512sum: {e}"))?;
        let sum = String::from_utf8_lossy(&sum.stdout);
        if expected.len() != 128 || !sum.trim_start_matches('\\').starts_with(&expected) {
            return Err("the download is damaged: its checksum is wrong".into());
        }
        step(Step::Unpacking);
        let unpacked = Command::new("tar").arg("-xzf").arg(&archive).arg("-C").arg(work).status();
        if !unpacked.is_ok_and(|s| s.success()) {
            return Err("couldn't unpack the download".into());
        }
        let is_proton = |p: &PathBuf| p.join("proton").is_file();
        let folder = fs::read_dir(work).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).find(is_proton);
        let folder = folder.ok_or("the download holds no Proton")?;
        fs::rename(&folder, self.protons.join(folder.file_name().unwrap_or_default())).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_the_build_for_this_computer() {
        let asset = |name: &str| json!({ "name": name, "browser_download_url": format!("https://x/{name}") });
        let answer = json!({ "assets": [asset("GE-Proton12-1-aarch64.tar.gz"), asset("GE-Proton12-1-aarch64.sha512sum"),
            asset("GE-Proton12-1-x86_64.sha512sum"), asset("GE-Proton12-1-x86_64.tar.gz")] });
        let found = release(&answer).unwrap();
        assert_eq!(found.name, "GE-Proton12-1-x86_64");
        assert_eq!(found.checksum, "https://x/GE-Proton12-1-x86_64.sha512sum");
        assert_eq!(release(&json!({ "message": "rate limit" })), None);
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(version("GE-Proton9-20") < version("GE-Proton11-7-x86_64"));
        assert!(version("GE-Proton11-9-x86_64") < version("GE-Proton11-14-x86_64"));
    }
}
