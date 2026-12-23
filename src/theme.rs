pub const THEMES: [(&str, u32, u32); 7] = [
    ("Rose", 0xd81b60, 0xec407a),
    ("White", 0xf5f5f5, 0xffffff),
    ("Crimson", 0xe53935, 0xff5252),
    ("Ocean", 0x1e88e5, 0x42a5f5),
    ("Violet", 0x8e24aa, 0xab47bc),
    ("Emerald", 0x43a047, 0x66bb6a),
    ("Amber", 0xfb8c00, 0xffa726),
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Colors {
    pub accent: u32,
    pub bright: u32,
    pub on: u32,
}

const LIGHT: u32 = 0xf5f7f8;
const DARK: u32 = 0x111111;

pub fn parse(text: &str) -> Option<u32> {
    let hex = text.trim().trim_start_matches('#');
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u32::from_str_radix(hex, 16).ok())?
}

pub fn write(color: u32) -> String {
    format!("#{:06X}", color & 0xffffff)
}

fn luminance(color: u32) -> f64 {
    let part = |shift: u32| {
        let c = (color >> shift & 0xff) as f64 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
}

fn lighter(color: u32, by: f64) -> u32 {
    [16, 8, 0].iter().fold(0, |all, shift| {
        let c = (color >> shift & 0xff) as f64;
        all | ((c + (255.0 - c) * by).round() as u32) << shift
    })
}

pub fn colors(theme: &str) -> Colors {
    if let Some(accent) = theme.starts_with('#').then(|| parse(theme)).flatten() {
        let bright = (3..=10).map(|n| lighter(accent, n as f64 / 20.0)).find(|c| luminance(*c) > 0.18).unwrap_or(lighter(accent, 0.55));
        return Colors { accent, bright, on: if luminance(accent) > 0.4 { DARK } else { LIGHT } };
    }
    let (name, accent, bright) = THEMES.into_iter().find(|t| t.0 == theme).unwrap_or(THEMES[0]);
    Colors { accent, bright, on: if name == "White" { DARK } else { LIGHT } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colors_are_checked() {
        assert_eq!(parse(" #1E88e5 "), Some(0x1e88e5));
        assert_eq!(parse("1e88e5"), Some(0x1e88e5));
        for bad in ["", "#fff", "#12345g", "+12345", "#1234567", "ééé"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(write(0x00ff0a), "#00FF0A");
    }

    #[test]
    fn unknown_themes_fall_back_to_the_first() {
        assert_eq!(colors(""), colors("Rose"));
        assert_eq!(colors("#nope"), colors("Rose"));
        assert_eq!(colors("Ocean").accent, 0x1e88e5);
    }

    #[test]
    fn own_colors_stay_readable() {
        assert_eq!(colors("White").on, DARK);
        assert_eq!(colors("#ffee00").on, DARK);
        assert_eq!(colors("#000080").on, LIGHT);
        for c in ["#000000", "#000080", "#400000", "#d81b60", "#ffffff"] {
            assert!(luminance(colors(c).bright) > 0.18, "{c}");
        }
    }
}
