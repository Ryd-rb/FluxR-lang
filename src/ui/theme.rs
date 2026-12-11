//! Shared semantic palettes used by browser and native hosts.
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Palette {
    pub background: &'static str,
    pub surface: &'static str,
    pub raised: &'static str,
    pub text: &'static str,
    pub muted: &'static str,
    pub border: &'static str,
    pub accent: &'static str,
    pub on_accent: &'static str,
    pub positive: &'static str,
    pub negative: &'static str,
}

pub const PRESETS: &[&str] = &["paper", "nebula", "ember", "graphite"];

/// Return readable foreground text for a validated custom hex accent.
/// Alpha is accepted for subtree appearance compatibility; contrast uses RGB.
pub fn on_accent(hex: &str) -> Option<&'static str> {
    let hex = hex.strip_prefix('#')?;
    if !matches!(hex.len(), 3 | 4 | 6 | 8) || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let short = hex.len() <= 4;
    let mut rgb = [0.0_f64; 3];
    for (index, channel) in rgb.iter_mut().enumerate() {
        let value = if short {
            u8::from_str_radix(&hex[index..index + 1], 16).ok()? * 17
        } else {
            u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).ok()?
        };
        let value = f64::from(value) / 255.0;
        *channel = if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        };
    }
    let luminance = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
    Some(if (luminance + 0.05) / 0.05 > 1.05 / (luminance + 0.05) {
        "#000000"
    } else {
        "#ffffff"
    })
}

/// Stable names are a host contract; unknown names are rejected at mutation boundaries.
pub fn palette(name: &str) -> Option<Palette> {
    Some(match name {
        "paper" => Palette {
            background: "#f6f1e7",
            surface: "#fffcf5",
            raised: "#e9e2d5",
            text: "#202b40",
            muted: "#5c6472",
            border: "#c8bead",
            accent: "#2752c7",
            on_accent: "#ffffff",
            positive: "#176846",
            negative: "#b12d3b",
        },
        "nebula" => Palette {
            background: "#110e21",
            surface: "#1c1732",
            raised: "#302646",
            text: "#f0eafa",
            muted: "#b6a8ce",
            border: "#534368",
            accent: "#d8a0f4",
            on_accent: "#271136",
            positive: "#83d7bd",
            negative: "#ff9baf",
        },
        "ember" => Palette {
            background: "#151719",
            surface: "#202326",
            raised: "#303437",
            text: "#f0eae0",
            muted: "#b8aea0",
            border: "#58534c",
            accent: "#ecb477",
            on_accent: "#2c1a0e",
            positive: "#91ceae",
            negative: "#f69d96",
        },
        "graphite" => Palette {
            background: "#17191d",
            surface: "#22252b",
            raised: "#30343c",
            text: "#edf0f5",
            muted: "#afb7c4",
            border: "#535a68",
            accent: "#c1c9d6",
            on_accent: "#20252e",
            positive: "#8dd0b0",
            negative: "#f59fa9",
        },
        _ => return None,
    })
}

/// Compatibility palette for explicit light mode with a custom accent.
pub const LIGHT: Palette = Palette {
    background: "#f7f9fc",
    surface: "#ffffff",
    raised: "#edf2f7",
    text: "#152238",
    muted: "#53657d",
    border: "#a5b3c5",
    accent: "#0f766e",
    on_accent: "#ffffff",
    positive: "#176846",
    negative: "#be123c",
};
