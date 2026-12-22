use cosmic_text::Color;
use serde::Deserialize;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

const BUNDLED: &str = "Atkinson Hyperlegible Next";
const MONO: &str = "Atkinson Hyperlegible Mono";

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub colors: Palette,
    pub spacing: Spacing,
    pub typography: Typography,
    pub window: WindowSize,
    pub system_font_fallback: bool,
    pub local_images: bool,
    pub web_images: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            colors: Palette::default(),
            spacing: Spacing::default(),
            typography: Typography::default(),
            window: WindowSize::default(),
            system_font_fallback: false,
            local_images: true,
            web_images: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Rgb(pub u32);

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let s = s.strip_prefix('#').unwrap_or(&s);
        if s.len() != 6 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(serde::de::Error::custom(
                "expected six hex digits (#rrggbb)",
            ));
        }
        u32::from_str_radix(s, 16)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

impl Rgb {
    pub fn cosmic(self) -> Color {
        Color::rgb((self.0 >> 16) as u8, (self.0 >> 8) as u8, self.0 as u8)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Palette {
    pub background: Rgb,
    pub foreground: Rgb,
    pub muted: Rgb,
    pub accent: Rgb,
    pub border: Rgb,
    pub code: Rgb,
    pub selection: Rgb,
}

impl Default for Palette {
    fn default() -> Self {
        Self {
            background: Rgb(0xf7f6f3),
            foreground: Rgb(0x252522),
            muted: Rgb(0x55534d),
            accent: Rgb(0x0f52ba),
            border: Rgb(0xc9c7c0),
            code: Rgb(0xebe9e3),
            selection: Rgb(0xb9d4fa),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Spacing {
    pub margin: f32,
    pub paragraph_gap: f32,
    pub line_height: f32,
    /// Maximum width of the reading column in logical pixels.
    pub measure: f32,
}

impl Default for Spacing {
    fn default() -> Self {
        Self {
            margin: 32.0,
            paragraph_gap: 11.0,
            line_height: 1.42,
            measure: 720.0,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Typography {
    pub family: String,
    pub mono_family: String,
    pub font_size: f32,
    /// Additional tracking in em.
    pub letter_spacing: f32,
    /// Font files are read directly; no system discovery is required.
    pub font_files: Vec<PathBuf>,
}

impl Default for Typography {
    fn default() -> Self {
        Self {
            family: BUNDLED.into(),
            mono_family: MONO.into(),
            font_size: 18.0,
            letter_spacing: 0.0,
            font_files: vec![],
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WindowSize {
    pub width: u32,
    pub height: u32,
}

impl Default for WindowSize {
    fn default() -> Self {
        Self {
            width: 820,
            height: 620,
        }
    }
}

impl Config {
    pub fn load(explicit: Option<&Path>) -> Result<Self, String> {
        let p = explicit
            .map(Path::to_owned)
            .or_else(|| env::var_os("QUIDOC_CONFIG").map(PathBuf::from));
        let required = p.is_some();
        let path = p.or_else(config_home);
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if !required && error.kind() == io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let mut config: Self =
            toml::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
        for font in &mut config.typography.font_files {
            if let Some(dir) = path.parent().filter(|_| font.is_relative()) {
                *font = dir.join(&*font);
            }
        }
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<(), String> {
        let values = [
            ("spacing.margin", self.spacing.margin, 0., 120.),
            ("spacing.paragraph_gap", self.spacing.paragraph_gap, 0., 48.),
            ("spacing.line_height", self.spacing.line_height, 1., 2.8),
            ("spacing.measure", self.spacing.measure, 160., 3000.),
            ("typography.font_size", self.typography.font_size, 8., 64.),
            (
                "typography.letter_spacing",
                self.typography.letter_spacing,
                -0.08,
                0.25,
            ),
        ];
        for (name, value, min, max) in values {
            if !(min..=max).contains(&value) {
                return Err(format!("{name} must be between {min} and {max}"));
            }
        }
        if !(240..=4000).contains(&self.window.width) || !(160..=3000).contains(&self.window.height)
        {
            return Err("window width must be 240..=4000 and height 160..=3000".into());
        }
        Ok(())
    }
}

fn config_home() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let dir = env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(target_os = "windows"))]
    let dir = env::var_os("XDG_CONFIG_HOME")
        .filter(|p| Path::new(p).is_absolute())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    Some(dir?.join("quidoc").join("config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_parses_colors_and_rejects_invalid_metrics() {
        let cfg = toml::from_str::<Config>(
            "[colors]\nbackground='#100f0e'\n[typography]\nfont_size=21\n",
        )
        .unwrap();
        assert_eq!(cfg.colors.background.0, 0x100f0e);
        assert_eq!(cfg.typography.font_size, 21.0);
        assert!(cfg.validate().is_ok());
        let cfg = toml::from_str::<Config>("[spacing]\nline_height=nan\n").unwrap();
        assert!(cfg.validate().is_err());
        assert!(toml::from_str::<Config>("[colors]\nbackground='#123'\n").is_err());
    }
}
