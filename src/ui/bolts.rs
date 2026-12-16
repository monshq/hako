//! Times written in lightning: slanted digits of jagged strokes, with a glow around them. They're
//! drawn here and not a font, which would be one more file for a dozen characters.

use rune::{El, Icon, el, icon, oklch, row};

/// The box every character is drawn in, in its own units.
const VIEW: f32 = 16.0;

/// A character's strokes, and the same once more but wider, for the glow.
struct Glyph {
    core: Icon,
    glow: Icon,
    /// Where it begins and how wide it is, in units of the box. All digits are equally wide, so
    /// nothing moves while they count.
    left: f32,
    width: f32,
}

macro_rules! glyph {
    ($name:literal, $path:literal) => {
        glyph!($name, $path, 2.0, 11.2)
    };
    ($name:literal, $path:literal, $left:literal, $width:literal) => {
        Glyph {
            core: Icon {
                name: concat!("bolt-", $name),
                view: VIEW,
                body: concat!(r#"<path fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="miter" d=""#, $path, r#""/>"#),
            },
            glow: Icon {
                name: concat!("bolt-glow-", $name),
                view: VIEW,
                body: concat!(r#"<path fill="none" stroke="currentColor" stroke-width="3.4" stroke-linejoin="round" stroke-linecap="round" d=""#, $path, r#""/>"#),
            },
            left: $left,
            width: $width,
        }
    };
}

static DIGITS: [Glyph; 10] = [
    glyph!("0", "M5.4 2H12L9.6 14H3Z"),
    glyph!("1", "M6.2 4.8L10.4 2L8 9L10 7.6L7.4 14.6"),
    glyph!("2", "M4.4 2H12L10.9 7L4.4 9L3 14H10.4"),
    glyph!("3", "M4.6 2H12L7 7.6H11L9.4 14H2.6"),
    glyph!("4", "M5.8 1.4L4 9.4H12M11.8 4L10 9.8L11.4 8.8L9.2 14.6"),
    glyph!("5", "M12.4 2H5.4L4.2 7.6H11L9.4 14H2.6"),
    glyph!("6", "M12 2H5.4L2.9 14H9.7L10.9 7.8H4.4"),
    glyph!("7", "M4.4 2H12L8 9L10 7.8L6 14.6"),
    glyph!("8", "M5.4 2H12L9.6 14H3ZM4.2 8H10.8"),
    glyph!("9", "M3.4 14H9.8L12 2H5.2L4.1 8.4H10.6"),
];
static COLON: Glyph = glyph!("colon", "M8.9 4.4L8.3 6.8M7.6 9.6L7 12", 5.2, 5.4);
static POINT: Glyph = glyph!("point", "M7 11.8L6.4 14.4", 4.0, 5.2);

fn glyph(c: char) -> Option<&'static Glyph> {
    match c {
        ':' => Some(&COLON),
        '.' => Some(&POINT),
        _ => DIGITS.get(c.to_digit(10)? as usize),
    }
}

/// `time` in characters `size` points high, on a dark plate so it reads on any picture. `label`
/// says what it is.
pub(super) fn time(time: &str, size: f32, label: &str) -> El {
    // The white-hot middle of a stroke, and the light around it.
    let (core, light) = (oklch(0.9, 0.07, 245.0), oklch(0.62, 0.2, 258.0));
    let scale = size / VIEW;
    let letters = time.chars().filter_map(glyph).map(|g| {
        let layer = |i: &'static Icon, color| icon(i, size).absolute(-g.left * scale, 0.0).color(color);
        el().size(g.width * scale, size).child(layer(&g.glow, light.alpha(0.5))).child(layer(&g.core, core))
    });
    row()
        .role("timer")
        .label(format!("{label}: {time}"))
        .px(6.0)
        .py(3.0)
        .center()
        .radius(5.0)
        .fill(oklch(0.16, 0.05, 265.0).alpha(0.82))
        .border(1.0, light.alpha(0.45))
        .children(letters)
}
