use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An sRGB colour written as `#rrggbb` or `#rrggbbaa` in theme files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}

impl FromStr for Color {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hex = s
            .strip_prefix('#')
            .ok_or_else(|| format!("colour `{s}` must start with #"))?;
        let byte = |i: usize| {
            u8::from_str_radix(hex.get(i..i + 2).unwrap_or("zz"), 16)
                .map_err(|_| format!("invalid colour `{s}`"))
        };
        match hex.len() {
            6 => Ok(Self::rgb(byte(0)?, byte(2)?, byte(4)?)),
            8 => Ok(Self::rgba(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            _ => Err(format!("colour `{s}` must be #rrggbb or #rrggbbaa")),
        }
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)?;
        if self.a != 255 {
            write!(f, "{:02x}", self.a)?;
        }
        Ok(())
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        String::deserialize(d)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiColors {
    pub background: Color,
    pub panel: Color,
    pub editor_background: Color,
    pub text: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub selection: Color,
    pub current_line: Color,
    pub gutter: Color,
    pub border: Color,
    pub error: Color,
    pub warning: Color,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    pub name: String,
    pub dark: bool,
    pub ui: UiColors,
    /// Highlight kind key (`keyword`, `string`, ...) -> colour.
    pub syntax: BTreeMap<String, Color>,
}

impl Theme {
    pub fn syntax_color(&self, key: &str) -> Color {
        self.syntax.get(key).copied().unwrap_or(self.ui.text)
    }
}

fn syntax(pairs: &[(&str, Color)]) -> BTreeMap<String, Color> {
    pairs.iter().map(|(k, c)| ((*k).to_owned(), *c)).collect()
}

/// Themes shipped with the IDE. Users add more as TOML files in `themes/`.
pub fn builtin_themes() -> Vec<Theme> {
    let c = Color::rgb;
    vec![
        Theme {
            name: "Phorge Dark".into(),
            dark: true,
            ui: UiColors {
                background: c(0x1e, 0x1f, 0x22),
                panel: c(0x2b, 0x2d, 0x30),
                editor_background: c(0x1e, 0x1f, 0x22),
                text: c(0xbc, 0xbe, 0xc4),
                text_muted: c(0x6f, 0x73, 0x7a),
                accent: c(0x35, 0x74, 0xf0),
                selection: Color::rgba(0x21, 0x42, 0x83, 0xc0),
                current_line: c(0x26, 0x28, 0x2e),
                gutter: c(0x4b, 0x50, 0x59),
                border: c(0x39, 0x3b, 0x40),
                error: c(0xf7, 0x54, 0x64),
                warning: c(0xe0, 0xb2, 0x4f),
            },
            syntax: syntax(&[
                ("keyword", c(0xcf, 0x8e, 0x6d)),
                ("function", c(0x56, 0xa8, 0xf5)),
                ("type", c(0xc7, 0x7d, 0xbb)),
                ("variable", c(0xc7, 0x7d, 0xbb)),
                ("property", c(0xc7, 0x7d, 0xbb)),
                ("constant", c(0xc7, 0x7d, 0xbb)),
                ("string", c(0x6a, 0xab, 0x73)),
                ("number", c(0x2a, 0xac, 0xb8)),
                ("comment", c(0x7a, 0x7e, 0x85)),
                ("operator", c(0xbc, 0xbe, 0xc4)),
                ("tag", c(0xe0, 0x95, 0x7b)),
                ("namespace", c(0xbc, 0xbe, 0xc4)),
            ]),
        },
        Theme {
            name: "Phorge Light".into(),
            dark: false,
            ui: UiColors {
                background: c(0xf7, 0xf8, 0xfa),
                panel: c(0xeb, 0xec, 0xf0),
                editor_background: c(0xff, 0xff, 0xff),
                text: c(0x08, 0x08, 0x08),
                text_muted: c(0x8c, 0x8c, 0x8c),
                accent: c(0x31, 0x5f, 0xbd),
                selection: Color::rgba(0xa6, 0xd2, 0xff, 0xc0),
                current_line: c(0xf5, 0xf8, 0xfe),
                gutter: c(0xae, 0xb3, 0xc2),
                border: c(0xdf, 0xe1, 0xe5),
                error: c(0xe5, 0x52, 0x30),
                warning: c(0xc2, 0x7d, 0x00),
            },
            syntax: syntax(&[
                ("keyword", c(0x00, 0x33, 0xb3)),
                ("function", c(0x00, 0x62, 0x7a)),
                ("type", c(0x00, 0x00, 0x00)),
                ("variable", c(0x87, 0x10, 0x94)),
                ("property", c(0x87, 0x10, 0x94)),
                ("constant", c(0x87, 0x10, 0x94)),
                ("string", c(0x06, 0x7d, 0x17)),
                ("number", c(0x17, 0x50, 0xeb)),
                ("comment", c(0x8c, 0x8c, 0x8c)),
                ("operator", c(0x08, 0x08, 0x08)),
                ("tag", c(0x00, 0x33, 0xb3)),
                ("namespace", c(0x00, 0x00, 0x00)),
            ]),
        },
        Theme {
            name: "Midnight".into(),
            dark: true,
            ui: UiColors {
                background: c(0x0f, 0x11, 0x1a),
                panel: c(0x16, 0x19, 0x26),
                editor_background: c(0x0f, 0x11, 0x1a),
                text: c(0xc8, 0xd3, 0xf5),
                text_muted: c(0x5a, 0x63, 0x83),
                accent: c(0x82, 0xaa, 0xff),
                selection: Color::rgba(0x2d, 0x3f, 0x76, 0xc0),
                current_line: c(0x1a, 0x1e, 0x2e),
                gutter: c(0x3b, 0x42, 0x61),
                border: c(0x22, 0x26, 0x38),
                error: c(0xff, 0x75, 0x7f),
                warning: c(0xff, 0xc7, 0x77),
            },
            syntax: syntax(&[
                ("keyword", c(0xc0, 0x99, 0xff)),
                ("function", c(0x82, 0xaa, 0xff)),
                ("type", c(0x65, 0xbc, 0xff)),
                ("variable", c(0xff, 0x96, 0x6c)),
                ("property", c(0x4f, 0xd6, 0xbe)),
                ("constant", c(0xff, 0x96, 0x6c)),
                ("string", c(0xc3, 0xe8, 0x8d)),
                ("number", c(0xff, 0x96, 0x6c)),
                ("comment", c(0x63, 0x6d, 0xa6)),
                ("operator", c(0x89, 0xdd, 0xff)),
                ("tag", c(0xff, 0x75, 0x7f)),
                ("namespace", c(0x65, 0xbc, 0xff)),
            ]),
        },
    ]
}
