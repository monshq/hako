//! Making covers: from the image a config names, from Steam, or from what the game itself brings.

use std::fs;
use std::path::{Path, PathBuf};

use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use serde_json::{Value, json};

use crate::curate::CoverSource;
use crate::filter;
use crate::launch::Launcher;
use crate::library::{self, Game};
use crate::settings::write_whole;
use crate::web;

/// The size covers are saved at.
const WIDTH: u32 = 528;
const HEIGHT: u32 = 704;

impl Launcher {
    pub(crate) fn art(&self, slug: &str) -> PathBuf {
        self.dirs.paths.cache.join("art").join(slug)
    }

    /// Makes a game's cover again. Fails only when it can't be saved: with nothing to make one
    /// from there's just none, and the app shows a placeholder.
    pub fn make_cover(&self, game: &Game) -> Result<CoverSource, String> {
        let custom = Some(&game.custom_cover).filter(|c| !c.is_empty()).and_then(|c| image::open(c).ok());
        let (cover, source) = if let Some(image) = custom.as_ref().filter(|i| i.height() > i.width()) {
            (Some(fill(image)), CoverSource::Custom(Some((image.width() as usize, image.height() as usize))))
        } else if let Some(image) = custom {
            let size = (image.width() as usize, image.height() as usize);
            (Some(compose(&image)), CoverSource::Custom(Some(size)))
        } else if let Some(image) = if self.online { self.steam_or_keep(game)? } else { None } {
            (Some(fill(&image)), CoverSource::Steam)
        } else {
            let exe = Path::new(&game.exe);
            let found = if game.is_android() { android_icon(&game.android) } else { title_art(exe).or_else(|| icon(exe)) };
            (found.map(|image| compose(&image)), CoverSource::Composed)
        };
        let folder = self.art(&game.slug);
        fs::remove_dir_all(&folder).ok();
        let Some(cover) = cover else { return Ok(CoverSource::Missing) };
        let mut jpeg = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90);
        DynamicImage::ImageRgba8(cover).into_rgb8().write_with_encoder(encoder).map_err(|e| e.to_string())?;
        fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        fs::write(folder.join(".source"), source.label()).map_err(|e| e.to_string())?;
        write_whole(&folder.join("cover.jpg"), &jpeg).map_err(|e| e.to_string())?;
        Ok(source)
    }
}

impl Launcher {
    /// Without an answer from Steam, a cover that's there already is better than what else we'd make.
    fn steam_or_keep(&self, game: &Game) -> Result<Option<DynamicImage>, String> {
        match steam_cover(game) {
            Err(e) if self.art(&game.slug).join("cover.jpg").is_file() => Err(format!("kept the old cover: {e}")),
            Err(_) => Ok(None),
            Ok(image) => Ok(image),
        }
    }
}

/// Scaled to cover the whole size, with what sticks out cut off evenly.
fn fill(image: &DynamicImage) -> RgbaImage {
    image.resize_to_fill(WIDTH, HEIGHT, FilterType::Lanczos3).into_rgba8()
}

/// A picture that's no cover itself, an icon or a title screen, in front of its own blurred colours.
fn compose(picture: &DynamicImage) -> RgbaImage {
    // Blurring a small version and enlarging it looks the same and takes no time.
    let small = flatten(&picture.resize_to_fill(WIDTH / 16, HEIGHT / 16, FilterType::Triangle).into_rgba8());
    let blurred = imageops::blur(&small, 3.0);
    let mut cover = imageops::resize(&blurred, WIDTH, HEIGHT, FilterType::CatmullRom);
    for pixel in cover.pixels_mut() {
        let [r, g, b, _] = pixel.0.map(|v| (f32::from(v) * 0.45) as u8);
        *pixel = Rgba([r, g, b, 255]);
    }
    let wide = picture.width() > picture.height() * 5 / 4;
    let front = if wide { picture.resize(WIDTH, HEIGHT, FilterType::Lanczos3) } else { picture.resize(WIDTH / 2, WIDTH / 2, FilterType::Lanczos3) };
    let at = |space: u32, size: u32| i64::from((space - size) / 2);
    imageops::overlay(&mut cover, &front.to_rgba8(), at(WIDTH, front.width()), at(HEIGHT, front.height()));
    cover
}

/// Transparent parts turn dark grey, or an icon's hidden colours would show in the blur.
fn flatten(image: &RgbaImage) -> RgbaImage {
    let mut flat = RgbaImage::from_pixel(image.width(), image.height(), Rgba([48, 48, 56, 255]));
    imageops::overlay(&mut flat, image, 0, 0);
    flat
}

/// The portrait art from the game's Steam page: by its app id, or else by its exact name.
fn steam_cover(game: &Game) -> Result<Option<DynamicImage>, String> {
    // 480 is Valve's test app, which many cracks claim to be.
    let mut id = Some(&game.appid).filter(|a| !a.is_empty() && *a != "480").and_then(|a| a.parse().ok());
    if id.is_none() {
        let url = format!("https://store.steampowered.com/api/storesearch/?l=english&cc=US&term={}", web::escape(&game.name));
        id = find_by_name(&web::json(&url)?, &game.name);
    }
    let Some(id) = id else { return Ok(None) };
    let query = json!({ "ids": [{ "appid": id }], "context": { "language": "english", "country_code": "US" },
        "data_request": { "include_assets": true } });
    let url = format!("https://api.steampowered.com/IStoreBrowseService/GetItems/v1/?input_json={}", web::escape(&query.to_string()));
    let Some(art) = cover_url(&web::json(&url)?) else { return Ok(None) };
    Ok(image::load_from_memory(&web::bytes(&art)?).ok())
}

fn find_by_name(answer: &Value, name: &str) -> Option<u64> {
    let same = |i: &&Value| i["name"].as_str().is_some_and(|n| filter::same_title(n, name));
    answer["items"].as_array()?.iter().find(same)?["id"].as_u64()
}

fn cover_url(answer: &Value) -> Option<String> {
    let assets = answer.pointer("/response/store_items/0/assets")?;
    let file = assets["library_capsule_2x"].as_str().or(assets["library_capsule"].as_str())?;
    let path = assets["asset_url_format"].as_str()?.replace("${FILENAME}", file);
    Some(format!("https://shared.steamstatic.com/store_item_assets/{path}"))
}

/// The title screen that Ren'Py and RPG Maker games keep in a known place.
fn title_art(exe: &Path) -> Option<DynamicImage> {
    let dir = exe.parent()?;
    let mut found = Vec::new();
    for (folder, start) in [("game/gui", "main_menu"), ("www/img/titles1", ""), ("img/titles1", "")] {
        let files = fs::read_dir(dir.join(folder)).into_iter().flatten().flatten().map(|e| e.path());
        let named = |f: &PathBuf| f.file_stem().is_some_and(|s| s.to_string_lossy().starts_with(start));
        let mut files: Vec<PathBuf> = files.filter(|f| f.is_file() && named(f)).collect();
        files.sort();
        found.extend(files);
    }
    found.iter().filter_map(|f| image::open(f).ok()).find(|i| i.width() >= 640 && i.width() > i.height())
}

/// The icon Waydroid keeps for its apps' entries in the desktop's menu.
fn android_icon(package: &str) -> Option<DynamicImage> {
    let data = library::xdg("XDG_DATA_HOME", &std::env::home_dir()?, ".local/share");
    image::open(data.join(format!("waydroid/data/icons/{package}.png"))).ok()
}

fn icon(exe: &Path) -> Option<DynamicImage> {
    let dir = exe.parent()?;
    let loose = ["game/gui/window_icon.png", "game/window_icon.png", "www/icon/icon.png", "icon/icon.png"];
    if let Some(icon) = loose.iter().find_map(|f| image::open(dir.join(f)).ok()) {
        return Some(icon);
    }
    // Launchers and loaders often have none, so the other programs get a say, the largest first.
    let mut others: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    others.retain(|f| f.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")));
    others.sort_by_key(|f| std::cmp::Reverse(f.metadata().map_or(0, |m| m.len())));
    std::iter::once(exe.with_extension("exe")).chain(others).find_map(|f| exe_icon(&f))
}

/// The largest picture of a Windows program's first icon.
fn exe_icon(file: &Path) -> Option<DynamicImage> {
    use std::os::unix::fs::FileExt;
    let file = fs::File::open(file).ok()?;
    let read = |offset: u64, len: usize| {
        let mut bytes = vec![0; len];
        file.read_exact_at(&mut bytes, offset).ok().map(|()| bytes)
    };
    image::load_from_memory_with_format(&ico(&read)?, ImageFormat::Ico).ok()
}

/// Reads the icon from a program's resources and puts it together as an .ico file. Everything in
/// the program is untrusted, so each read is checked and nothing is followed twice.
fn ico(read: &dyn Fn(u64, usize) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let u16_at = |b: &[u8], o: usize| Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |b: &[u8], o: usize| Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?));
    let dos = read(0, 64)?;
    let pe = u64::from(u32_at(&dos, 0x3c)?);
    let header = read(pe, 24)?;
    if !dos.starts_with(b"MZ") || !header.starts_with(b"PE\0\0") {
        return None;
    }
    let (section_count, optional_size) = (usize::from(u16_at(&header, 6)?), usize::from(u16_at(&header, 20)?));
    let optional = read(pe + 24, optional_size)?;
    let directories = if u16_at(&optional, 0)? == 0x20b { 112 } else { 96 };
    let resources = u32_at(&optional, directories + 16)?;
    let sections = read(pe + 24 + optional_size as u64, section_count * 40)?;
    let offset = |address: u32| {
        sections.as_chunks::<40>().0.iter().find_map(|s| {
            let (start, size, raw) = (u32_at(s, 12)?, u32_at(s, 8)?.max(u32_at(s, 16)?), u32_at(s, 20)?);
            let inside = address.checked_sub(start).filter(|d| *d < size)?;
            Some(u64::from(raw) + u64::from(inside))
        })
    };
    let base = offset(resources).filter(|_| resources != 0)?;
    // A folder of resources: (id, where it leads) of each entry.
    let entries = |at: u32| {
        let head = read(base + u64::from(at), 16)?;
        let count = usize::from(u16_at(&head, 12)?) + usize::from(u16_at(&head, 14)?);
        let table = read(base + u64::from(at) + 16, count.min(4096) * 8)?;
        table.as_chunks::<8>().0.iter().map(|e| Some((u32_at(e, 0)?, u32_at(e, 4)?))).collect::<Option<Vec<_>>>()
    };
    const FOLDER: u32 = 0x8000_0000;
    // Below a type come its names, then their languages, then the data.
    let data = |mut at: u32| {
        for _ in 0..3 {
            if at & FOLDER == 0 {
                let leaf = read(base + u64::from(at), 8)?;
                let size = u32_at(&leaf, 4)? as usize;
                return if size < 16 << 20 { read(offset(u32_at(&leaf, 0)?)?, size) } else { None };
            }
            at = entries(at & !FOLDER)?.first()?.1;
        }
        None
    };
    let types = entries(0)?;
    let folder = |kind: u32| types.iter().find(|(id, _)| *id == kind).and_then(|(_, at)| entries(at & !FOLDER));
    let (icons, groups) = (folder(3)?, folder(14)?);
    let group = data(groups.first()?.1)?;
    let mut pictures = Vec::new();
    for entry in group.get(6..)?.as_chunks::<14>().0 {
        let id = u32::from(u16_at(entry, 12)?);
        if let Some(bytes) = icons.iter().find(|(i, _)| *i == id).and_then(|(_, at)| data(*at)) {
            pictures.push((entry[..8].to_vec(), bytes));
        }
    }
    let mut file = vec![0, 0, 1, 0];
    file.extend(u16::try_from(pictures.len()).ok()?.to_le_bytes());
    let mut at = 6 + pictures.len() * 16;
    for (entry, bytes) in &pictures {
        file.extend(entry);
        file.extend(u32::try_from(bytes.len()).ok()?.to_le_bytes());
        file.extend(u32::try_from(at).ok()?.to_le_bytes());
        at += bytes.len();
    }
    pictures.iter().for_each(|(_, bytes)| file.extend(bytes));
    (!pictures.is_empty()).then_some(file)
}

/// A PNG of `image`, for tests and icons.
#[cfg(test)]
fn png(image: &RgbaImage) -> Vec<u8> {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, ImageFormat::Png).unwrap();
    bytes.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(width: u32, height: u32, colour: [u8; 4]) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(width, height, Rgba(colour)))
    }

    #[test]
    fn covers_always_have_one_size() {
        for image in [plain(600, 900, [9, 9, 9, 255]), plain(100, 20, [9, 9, 9, 255]), plain(1, 1, [0, 0, 0, 0])] {
            assert_eq!(fill(&image).dimensions(), (WIDTH, HEIGHT));
            assert_eq!(compose(&image).dimensions(), (WIDTH, HEIGHT));
        }
        let icon = compose(&plain(64, 64, [250, 0, 0, 255]));
        assert_eq!(icon.get_pixel(WIDTH / 2, HEIGHT / 2).0, [250, 0, 0, 255], "the icon in the middle");
        assert!(icon.get_pixel(5, 5).0[0] < 130, "its colour, dimmed, around it");
    }

    #[test]
    fn steam_answers_are_matched_by_exact_title() {
        let found = json!({ "items": [{ "id": 1, "name": "Moss & Mortar Demo" }, { "id": 2, "name": "MOSS™ and Mortar" },
            { "id": 3, "name": "Moss & Mortar®" }] });
        assert_eq!(find_by_name(&found, "Moss & Mortar"), Some(3));
        assert_eq!(find_by_name(&found, "Moss"), None);
        assert_eq!(find_by_name(&json!({}), "Moss"), None);
        let assets = json!({ "response": { "store_items": [{ "assets": {
            "asset_url_format": "steam/apps/3/${FILENAME}?t=1", "library_capsule": "a.jpg", "library_capsule_2x": "b.jpg" } }] } });
        assert_eq!(cover_url(&assets).unwrap(), "https://shared.steamstatic.com/store_item_assets/steam/apps/3/b.jpg?t=1");
    }

    /// A minimal program: one section that holds an icon group with one picture.
    fn program(picture: &[u8]) -> Vec<u8> {
        let mut exe = vec![0u8; 0x200];
        exe[..2].copy_from_slice(b"MZ");
        exe[0x3c] = 0x40;
        exe[0x40..0x44].copy_from_slice(b"PE\0\0");
        exe[0x46] = 1; // sections
        exe[0x54] = 0xf0; // size of the optional header
        let optional = 0x58;
        exe[optional..optional + 2].copy_from_slice(&0x20b_u16.to_le_bytes());
        exe[optional + 128..optional + 132].copy_from_slice(&0x1000_u32.to_le_bytes());
        let section = optional + 0xf0;
        for (at, value) in [(8, 0x10_0000_u32), (12, 0x1000), (16, 0x10_0000), (20, 0x200)] {
            exe[section + at..section + at + 4].copy_from_slice(&value.to_le_bytes());
        }
        let folder = |entries: &[(u32, u32)]| {
            let mut bytes = vec![0; 12];
            bytes.extend([0, 0]);
            bytes.extend((entries.len() as u16).to_le_bytes());
            entries.iter().for_each(|(id, at)| bytes.extend([id.to_le_bytes(), at.to_le_bytes()].concat()));
            bytes
        };
        let sub = 0x8000_0000_u32;
        let mut resources = folder(&[(3, sub | 32), (14, sub | 56)]); // 0..32
        resources.extend(folder(&[(1, 80)])); // 32..56
        resources.extend(folder(&[(1, 96)])); // 56..80
        let leaf = |at: u32, size: usize| [(0x1000 + at).to_le_bytes(), (size as u32).to_le_bytes(), [0; 4], [0; 4]].concat();
        resources.extend(leaf(132, picture.len())); // 80..96
        resources.extend(leaf(112, 20)); // 96..112
        resources.extend([0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0]); // the group
        resources.extend((picture.len() as u32).to_le_bytes());
        resources.extend([1, 0]);
        resources.extend(picture);
        exe.extend(resources);
        exe
    }

    #[test]
    fn icons_come_out_of_programs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Moss.exe");
        let bytes = program(&png(&RgbaImage::from_pixel(16, 16, Rgba([1, 2, 3, 255]))));
        fs::write(&file, &bytes).unwrap();
        let icon = exe_icon(&file).unwrap().into_rgba8();
        assert_eq!((icon.dimensions(), icon.get_pixel(8, 8).0), ((16, 16), [1, 2, 3, 255]));
        // However a file is cut short or garbled, it only ever yields no icon.
        for len in (0..bytes.len()).step_by(7) {
            fs::write(&file, &bytes[..len]).unwrap();
            exe_icon(&file);
            let mut garbled = bytes.clone();
            garbled[len] ^= 0xff;
            fs::write(&file, garbled).unwrap();
            exe_icon(&file);
        }
    }
}
