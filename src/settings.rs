//! The app's own settings, saved as JSON in %APPDATA%\Glassmeter.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Layer {
    /// Behind every window, on the desktop (default).
    #[default]
    Desktop,
    /// Like a normal window: comes forward when clicked.
    Normal,
    /// Above other windows.
    OnTop,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SkinState {
    /// Folder under the skins folder, like "Glass\\Clock".
    pub config: String,
    pub file: String,
    pub x: i32,
    pub y: i32,
    /// False until the skin has been placed once.
    pub placed: bool,
    pub layer: Layer,
    pub draggable: bool,
    pub click_through: bool,
    pub snap: bool,
    /// 10 to 100.
    pub opacity: u8,
    /// Hide when the mouse is over it.
    pub hide_on_hover: bool,
}

impl Default for SkinState {
    fn default() -> Self {
        SkinState {
            config: String::new(),
            file: String::new(),
            x: 0,
            y: 0,
            placed: false,
            layer: Layer::Desktop,
            draggable: true,
            click_through: false,
            snap: true,
            opacity: 100,
            hide_on_hover: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BarMode {
    /// Windows' own look.
    Normal,
    /// Fully see-through.
    #[default]
    Clear,
    /// See-through with a colour wash.
    Tinted,
    /// Blurred glass.
    Blur,
    /// Acrylic (blur with grain and a colour).
    Acrylic,
}

impl BarMode {
    pub const ALL: [BarMode; 5] = [BarMode::Clear, BarMode::Tinted, BarMode::Blur, BarMode::Acrylic, BarMode::Normal];
    pub fn label(self) -> &'static str {
        match self {
            BarMode::Normal => "Normal (Windows' own look)",
            BarMode::Clear => "Clear",
            BarMode::Tinted => "Tinted",
            BarMode::Blur => "Blur",
            BarMode::Acrylic => "Acrylic",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Taskbar {
    pub enabled: bool,
    pub mode: BarMode,
    /// Colour for Tinted, Blur and Acrylic, as RGB.
    pub color: [u8; 3],
    /// 0 to 255.
    pub alpha: u8,
    /// A different look while a window is maximised (None = same look).
    pub maximised: Option<BarMode>,
    /// A different look while the Start menu or search is open.
    pub start_open: Option<BarMode>,
    /// On Windows 11, let the helper inside Explorer hide the bar's own
    /// background so the effect shows.
    pub win11_helper: bool,
}

impl Default for Taskbar {
    fn default() -> Self {
        Taskbar { enabled: true, mode: BarMode::Clear, color: [0, 0, 0], alpha: 0x40, maximised: Some(BarMode::Blur), start_open: None, win11_helper: true }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    pub skins: Vec<SkinState>,
    pub taskbar: Taskbar,
    /// Stop updating skins while a full-screen app or game is in front.
    pub pause_fullscreen: bool,
    /// Another folder for skins (empty = Documents\Glassmeter\Skins).
    pub skins_dir: String,
    /// Sample skins were copied once; don't copy them again.
    pub samples_installed: bool,
    /// The helper process that puts things back if the app is ended by force.
    pub watchdog: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { version: 1, skins: Vec::new(), taskbar: Taskbar::default(), pause_fullscreen: true, skins_dir: String::new(), samples_installed: false, watchdog: true }
    }
}

impl Settings {
    pub fn from_json(s: &str) -> Settings {
        serde_json::from_str(s).unwrap_or_default()
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn skin(&self, config: &str) -> Option<&SkinState> {
        self.skins.iter().find(|s| s.config.eq_ignore_ascii_case(config))
    }

    pub fn skin_mut(&mut self, config: &str) -> Option<&mut SkinState> {
        self.skins.iter_mut().find(|s| s.config.eq_ignore_ascii_case(config))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let mut s = Settings::default();
        s.skins.push(SkinState { config: "Glass\\Clock".into(), file: "Clock.ini".into(), x: 10, ..Default::default() });
        let j = s.to_json();
        assert_eq!(Settings::from_json(&j), s);
        let old = Settings::from_json("{\"taskbar\":{\"mode\":\"Blur\"}}");
        assert_eq!(old.taskbar.mode, BarMode::Blur);
        assert!(old.taskbar.enabled && old.watchdog);
        assert_eq!(Settings::from_json("garbage"), Settings::default());
    }
}
