//! The numbers of the desktop's design language: what the user can set, what follows from it, and what the desktop says.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// `look` in config.json. Everything else about sizes follows from these.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct LookConfig {
    /// Corners of menus and dialogs, in points. What's inside of them has smaller ones.
    pub radius: f64,
    /// How far a corner goes over into the edges, from 0 (a circle's) to 1.
    pub smoothing: f64,
    /// Added to the height of items, buttons and fields.
    pub density: f64,
    /// Text size in points at 96 dpi. The desktop's own without it.
    pub font_size: Option<f64>,
    /// All animations take this many times as long. None at 0.
    pub motion: f64,
    /// How much of their own ground menus and dialogs have, up to 1, where the compositor blurs what's behind them. What the
    /// desktop's other programs have without it.
    pub menu_opacity: Option<f64>,
}

impl Default for LookConfig {
    fn default() -> Self {
        Self { radius: 16.0, smoothing: 0.45, density: 0.0, font_size: None, motion: 1.0, menu_opacity: None }
    }
}

/// People write this by hand, and one mistake in it shouldn't cost them all their settings.
pub fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<LookConfig, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let get = |key: &str| v.get(key).and_then(|n| n.as_f64());
    let d = LookConfig::default();
    Ok(LookConfig {
        radius: get("radius").unwrap_or(d.radius),
        smoothing: get("smoothing").unwrap_or(d.smoothing),
        density: get("density").unwrap_or(d.density),
        font_size: get("font_size"),
        motion: get("motion").unwrap_or(d.motion),
        menu_opacity: get("menu_opacity"),
    })
}

/// Where the desktop's programs keep what their menus have in common.
pub fn shared_file(config_root: &Path) -> PathBuf {
    config_root.join("qingqi").join("design.conf")
}

/// How see-through menus are, by that file.
pub fn shared_opacity(text: &str) -> Option<f64> {
    let line = text.lines().filter_map(|l| l.split('#').next()?.split_once('=')).rfind(|(k, _)| k.trim() == "menu-background-opacity")?;
    line.1.trim().parse().ok().filter(|v| (0.0..=1.0).contains(v))
}

/// Ready to draw with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    /// Text, and the smaller one for what explains it.
    pub size: f64,
    pub small: f64,
    /// Menus and dialogs, cards in the window, fields and buttons of the toolbar, and items.
    pub outer: f64,
    pub card: f64,
    pub field: f64,
    pub item: f64,
    pub smoothing: f64,
    pub motion: f32,
    density: f64,
}

impl Metrics {
    pub fn new(c: &LookConfig, desktop: &Desktop) -> Self {
        let within = |v: f64, low: f64, high: f64, or: f64| if v.is_finite() { v.clamp(low, high) } else { or };
        let r = within(c.radius, 0.0, 40.0, 16.0);
        let size = within(c.font_size.unwrap_or(desktop.font_size), 8.0, 24.0, 14.0);
        let inside = |by: f64| (r - by).max(r * 0.5);
        Self {
            size,
            small: size * 0.9,
            outer: r,
            card: inside(2.0),
            field: inside(4.0),
            item: inside(6.0),
            smoothing: within(c.smoothing, 0.0, 1.0, 0.45),
            motion: if desktop.motion { within(c.motion, 0.0, 10.0, 1.0) as f32 } else { 0.0 },
            density: within(c.density, -8.0, 12.0, 0.0),
        }
    }

    /// How high one line of text is.
    pub fn line(&self, size: f64) -> f64 {
        (size * 1.3).round()
    }

    /// How high something is that would be `h` with ordinary text and spacing.
    pub fn high(&self, h: f64) -> f64 {
        (h + self.density).max(self.line(self.size) + 8.0)
    }

    /// The corners of what's inside of others, this far from them.
    pub fn nested(&self, outer: f64, gap: f64) -> f64 {
        (outer - gap).max(outer * 0.5)
    }
}

/// What the desktop's settings say, as far as this window cares.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Desktop {
    /// In pixels at 96 dpi.
    pub font_size: f64,
    pub dark: bool,
    pub motion: bool,
}

const FILE: &str = "desktop";

impl Desktop {
    /// From what was asked last time, as asking takes a process. From GTK's own file before that.
    pub fn known(data_dir: &Path) -> Self {
        std::fs::read_to_string(data_dir.join(FILE)).ok().and_then(|s| Self::parse(&s)).unwrap_or_else(Self::from_gtk_file)
    }

    fn parse(s: &str) -> Option<Self> {
        let mut words = s.split_whitespace();
        let font_size = words.next()?.parse::<f64>().ok().filter(|n| n.is_finite())?;
        Some(Self { font_size, dark: words.next()? == "dark", motion: words.next()? == "moves" })
    }

    fn written(&self) -> String {
        format!("{} {} {}\n", self.font_size, if self.dark { "dark" } else { "light" }, if self.motion { "moves" } else { "still" })
    }

    fn from_gtk_file() -> Self {
        let dir = crate::theme::config_root();
        let text = ["gtk-3.0", "gtk-4.0"]
            .iter()
            .find_map(|d| std::fs::read_to_string(dir.join(d).join("settings.ini")).ok())
            .unwrap_or_default();
        let get = |key: &str| text.lines().find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim()));
        let on = |key: &str| get(key).map(|v| v == "1" || v == "true");
        Self {
            font_size: font_size(get("gtk-font-name").unwrap_or_default()),
            dark: on("gtk-application-prefer-dark-theme") == Some(true) || get("gtk-theme-name").is_none_or(|t| t.contains("dark")),
            motion: on("gtk-enable-animations") != Some(false),
        }
    }

    fn from_gsettings(all: &str) -> Option<Self> {
        let get = |key: &str| {
            all.lines()
                .find_map(|l| l.split_once(' ')?.1.strip_prefix(key)?.strip_prefix(' '))
                .map(|v| v.trim().trim_matches('\''))
        };
        Some(Self {
            font_size: font_size(get("font-name")?),
            dark: get("color-scheme").is_some_and(|s| s.contains("dark")),
            motion: get("enable-animations") != Some("false"),
        })
    }

    /// Asks `gsettings` meanwhile, notes the answer for the next start and calls `tell` if it isn't what's known.
    pub fn ask(self, data_dir: PathBuf, tell: impl FnOnce(Self) + Send + 'static) {
        let _ = std::thread::Builder::new().name("desktop".into()).stack_size(256 << 10).spawn(move || {
            let Ok(out) = std::process::Command::new("gsettings")
                .args(["list-recursively", "org.gnome.desktop.interface"])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
            else {
                return;
            };
            let Some(now) = Self::from_gsettings(&String::from_utf8_lossy(&out.stdout)) else { return };
            let file = data_dir.join(FILE);
            if std::fs::read_to_string(&file).ok().as_deref() != Some(&now.written()) {
                let _ = std::fs::create_dir_all(&data_dir);
                let _ = std::fs::write(&file, now.written());
            }
            if now != self {
                tell(now);
            }
        });
    }
}

/// "Adwaita Sans 11" is 11 points, of which 72 make an inch of 96 pixels.
fn font_size(name: &str) -> f64 {
    name.rsplit(' ').next().and_then(|s| s.parse::<f64>().ok()).filter(|n| n.is_finite() && *n > 0.0).unwrap_or(11.0) * 96.0 / 72.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menus_are_as_see_through_as_the_desktops() {
        assert_eq!(shared_opacity("# a = 1\nmenu-background-opacity = 0.27 # thin\nmenu-close-ms = 120\n"), Some(0.27));
        for bad in ["", "menu-background-opacity = 7", "menu-background-opacity = much", "#menu-background-opacity = 0.3"] {
            assert_eq!(shared_opacity(bad), None, "{bad}");
        }
    }

    const PLAIN: Desktop = Desktop { font_size: 14.0, dark: true, motion: true };

    #[test]
    fn corners_follow_the_outer_one() {
        let of = |radius| {
            let m = Metrics::new(&LookConfig { radius, ..LookConfig::default() }, &PLAIN);
            (m.outer, m.card, m.field, m.item)
        };
        assert_eq!(of(16.0), (16.0, 14.0, 12.0, 10.0));
        // Never less than half.
        assert_eq!(of(8.0), (8.0, 6.0, 4.0, 4.0));
        assert_eq!(of(0.0), (0.0, 0.0, 0.0, 0.0));
        assert_eq!(of(f64::NAN).0, 16.0);
    }

    #[test]
    fn the_desktop_says_how_large_text_is() {
        let all = "org.gnome.desktop.interface color-scheme 'prefer-dark'\norg.gnome.desktop.interface document-font-name 'Serif 12'\norg.gnome.desktop.interface enable-animations false\norg.gnome.desktop.interface font-name 'Adwaita Sans 12'\n";
        let d = Desktop::from_gsettings(all).unwrap();
        assert_eq!(d, Desktop { font_size: 16.0, dark: true, motion: false });
        assert_eq!(Desktop::parse(&d.written()), Some(d));
        assert_eq!(Desktop::from_gsettings(""), None);
        assert_eq!(Metrics::new(&LookConfig::default(), &d).motion, 0.0);
        assert_eq!(font_size("Sans"), 11.0 * 96.0 / 72.0);
    }

    #[test]
    fn an_older_settings_file_still_works() {
        let of = |s: &str| serde_json::from_str::<crate::config::AppConfig>(s).unwrap();
        assert_eq!(of(r#"{"listen_port": 7}"#).look, LookConfig::default());
        // One mistake costs neither the rest of it nor the other settings.
        let c = of(r#"{"listen_port": 7, "look": {"radius": 12, "density": "3", "motion": null}}"#);
        assert_eq!((c.listen_port, c.look), (7, LookConfig { radius: 12.0, ..LookConfig::default() }));
        assert_eq!(of(r#"{"look": null}"#).look, LookConfig::default());
        let again = serde_json::to_string(&c).unwrap();
        assert_eq!(of(&again).look, c.look);
    }
}
