//! Graphics cards: which kinds this computer has, and how to make a game use one of them.

use std::fs;
use std::path::Path;

/// What configs call them, what people do, and their makers' PCI ids.
const KINDS: [(&str, &str, &str); 3] =
    [("nvidia", "NVIDIA", "0x10de"), ("amd", "AMD", "0x1002"), ("intel", "Intel", "0x8086")];

pub fn is_known(card: &str) -> bool {
    KINDS.iter().any(|(name, ..)| *name == card)
}

pub fn label(card: &str) -> &str {
    KINDS.iter().find(|(name, ..)| *name == card).map_or(card, |(_, label, _)| label)
}

/// The kinds of cards in `drm`, normally `/sys/class/drm`.
pub fn installed(drm: &Path) -> Vec<&'static str> {
    let entries = fs::read_dir(drm).into_iter().flatten().flatten();
    let vendors: Vec<String> = entries.filter_map(|e| fs::read_to_string(e.path().join("device/vendor")).ok()).collect();
    let here = |id: &str| vendors.iter().any(|v| v.trim() == id);
    KINDS.iter().filter(|(_, _, id)| here(id)).map(|(name, ..)| *name).collect()
}

/// The variables that make a game use `card`. None if there's no such card: whatever the system
/// picks is better than asking for one that isn't there.
pub fn environment(card: &str, installed: &[&str]) -> &'static [(&'static str, &'static str)] {
    if !installed.contains(&card) {
        return &[];
    }
    match card {
        "nvidia" => &[
            ("__NV_PRIME_RENDER_OFFLOAD", "1"),
            ("__VK_LAYER_NV_optimus", "NVIDIA_only"),
            ("__GLX_VENDOR_LIBRARY_NAME", "nvidia"),
            ("PROTON_ENABLE_NVAPI", "1"),
        ],
        "amd" => &[("DXVK_FILTER_DEVICE_NAME", "AMD")],
        "intel" => &[("DXVK_FILTER_DEVICE_NAME", "Intel")],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_cards_that_are_there_are_asked_for() {
        let drm = tempfile::tempdir().unwrap();
        for (card, vendor) in [("card0", "0x8086\n"), ("card1", "0x10de\n"), ("renderD128", "0x10de\n")] {
            fs::create_dir_all(drm.path().join(card).join("device")).unwrap();
            fs::write(drm.path().join(card).join("device/vendor"), vendor).unwrap();
        }
        fs::create_dir(drm.path().join("card0-HDMI-A-1")).unwrap();
        let cards = installed(drm.path());
        assert_eq!(cards, ["nvidia", "intel"]);
        assert_eq!(environment("intel", &cards), [("DXVK_FILTER_DEVICE_NAME", "Intel")]);
        assert!(environment("amd", &cards).is_empty() && environment("nvidia", &["amd"]).is_empty());
        assert!(installed(Path::new("/nonexistent")).is_empty());
    }
}
