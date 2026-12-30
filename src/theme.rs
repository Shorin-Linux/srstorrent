use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::look::{self, Desktop, LookConfig, Metrics};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self(r, g, b, 255)
    }
    pub const fn with_alpha(self, a: u8) -> Self {
        Self(self.0, self.1, self.2, a)
    }
}

#[derive(Clone, Debug)]
pub struct Theme {
    /// The window, around its cards.
    pub chrome: Rgba,
    /// The cards that hold what the window is about.
    pub view: Rgba,
    /// Menus and dialogs.
    pub menu: Rgba,
    /// The same where what's behind them is blurred.
    pub glass: Rgba,
    /// For dialogs. The window is dark behind them, and they have more to read.
    pub frost: Rgba,
    pub text: Rgba,
    /// What explains something, and what can't be pressed now.
    pub dim: Rgba,
    pub off: Rgba,
    /// Lines between groups, and the one around what floats.
    pub rule: Rgba,
    pub edge: Rgba,
    /// Around the cards, where they're nearly as light as the window.
    pub card_edge: Option<Rgba>,
    /// What the pointer is on, and what's selected.
    pub hover: Rgba,
    pub selected: Rgba,
    /// Buttons and fields.
    pub field: Rgba,
    pub accent: Rgba,
    pub accent_fg: Rgba,
    pub danger: Rgba,
    pub m: Metrics,
    stamp: Vec<Option<SystemTime>>,
}

impl Theme {
    pub fn load(look: &LookConfig, desktop: &Desktop) -> Self {
        let paths = gtk_css_paths();
        let stamp = stamps();
        let mut defs = HashMap::new();
        let mut visited = HashSet::new();
        for p in &paths {
            parse_css_file(p, &mut defs, &mut visited, 0);
        }
        let shared = std::fs::read_to_string(look::shared_file(&config_root())).ok().and_then(|t| look::shared_opacity(&t));
        Self::build(&defs, shared, look, desktop, stamp)
    }

    fn build(defs: &HashMap<String, String>, shared: Option<f64>, look: &LookConfig, desktop: &Desktop, stamp: Vec<Option<SystemTime>>) -> Self {
        let get = |names: &[&str]| names.iter().find_map(|n| resolve_color(n, defs, 0));
        // The user's colours say themselves whether they're dark.
        let own = get(&["view_bg_color", "window_bg_color", "theme_bg_color"]);
        let dark = own.map_or(desktop.dark, |c| luma(c) < 140);
        // A light look for those without any colours of their own.
        let airy = !dark && defs.is_empty();
        let pick = |names: &[&str], d: Rgb, l: Rgb| get(names).unwrap_or(if dark { d } else { l });
        let glass = look.menu_opacity.filter(|v| v.is_finite()).or(shared).unwrap_or(0.7).clamp(0.0, 1.0) as f32;
        let solid = |c: Rgb| Rgba::rgb(c.0, c.1, c.2);
        let share = |c: Rgba, k: f32| c.with_alpha((255.0 * k).round() as u8);

        let view = pick(&["view_bg_color", "window_bg_color", "theme_bg_color"], (30, 30, 30), (255, 255, 255));
        let accent = pick(&["accent_bg_color", "accent_color", "theme_selected_bg_color"], (53, 132, 228), (28, 113, 216));
        let accent_fg = get(&["accent_fg_color"]).unwrap_or(if luma(accent) > 155 { (20, 22, 26) } else { (255, 255, 255) });
        let head = pick(&["headerbar_bg_color", "window_bg_color", "theme_bg_color"], (48, 48, 48), (235, 235, 235));
        let chrome = if airy { (243, 248, 253) } else { mix_rgb(head, accent, 0.06) };
        let menu = pick(&["popover_bg_color", "dialog_bg_color", "view_bg_color"], (56, 56, 56), (255, 255, 255));
        let text = solid(pick(&["window_fg_color", "view_fg_color", "theme_fg_color"], (255, 255, 255), (36, 38, 43)));
        let accent = solid(accent);

        Theme {
            chrome: solid(chrome),
            view: solid(view),
            menu: solid(menu),
            glass: share(solid(menu), glass),
            frost: share(solid(menu), glass.max(0.7)),
            text,
            dim: share(text, 0.7),
            off: share(text, 0.4),
            rule: share(text, 0.09),
            edge: share(text, 0.12),
            card_edge: airy.then_some(Rgba::rgb(227, 229, 233)),
            hover: share(text, 0.1),
            selected: share(accent, 0.26),
            field: share(text, if airy { 0.06 } else { 0.1 }),
            accent,
            accent_fg: solid(accent_fg),
            // For words, so it has to be readable on a menu.
            danger: solid(
                get(&["error_color", "destructive_color"])
                    .filter(|c| contrast(*c, menu) >= 4.5)
                    .unwrap_or(if dark { (255, 138, 128) } else { (179, 38, 30) }),
            ),
            m: Metrics::new(look, desktop),
            stamp,
        }
    }

    /// Whether the files the colours come from aren't as they were.
    pub fn is_stale(&self) -> bool {
        stamps() != self.stamp
    }
}

type Rgb = (u8, u8, u8);

fn luma(c: Rgb) -> u32 {
    (c.0 as u32 * 299 + c.1 as u32 * 587 + c.2 as u32 * 114) / 1000
}

/// How well two colours can be told apart, from 1 to 21.
fn contrast(a: Rgb, b: Rgb) -> f32 {
    let light = |c: Rgb| {
        let f = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(c.0) + 0.7152 * f(c.1) + 0.0722 * f(c.2)
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// When the colours changed last, and GTK's settings with the font.
fn stamps() -> Vec<Option<SystemTime>> {
    let settings = ["gtk-3.0", "gtk-4.0"].map(|d| config_root().join(d).join("settings.ini"));
    gtk_css_paths().iter().chain(&settings).chain([&look::shared_file(&config_root())]).map(|p| std::fs::metadata(p).ok().and_then(|m| m.modified().ok())).collect()
}

pub fn config_root() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

fn gtk_css_paths() -> Vec<PathBuf> {
    let cfg = config_root();
    vec![
        // What comes later counts more, and other programs take GTK 3's.
        cfg.join("gtk-4.0").join("colors.css"),
        cfg.join("gtk-4.0").join("gtk.css"),
        cfg.join("gtk-3.0").join("colors.css"),
        cfg.join("gtk-3.0").join("gtk.css"),
    ]
}

fn parse_css_file(
    path: &Path,
    defs: &mut HashMap<String, String>,
    visited: &mut HashSet<PathBuf>,
    depth: u8,
) {
    if depth > 6 || path.extension().and_then(|e| e.to_str()) != Some("css") {
        return;
    }
    let Ok(canon) = std::fs::canonicalize(path) else { return };
    if !visited.insert(canon.clone()) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(&canon) else { return };
    let dir = canon.parent().unwrap_or(Path::new("/"));
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("@import") {
            let rest = rest.trim().trim_end_matches(';').trim();
            let target = rest
                .strip_prefix("url(")
                .and_then(|s| s.strip_suffix(')'))
                .unwrap_or(rest)
                .trim()
                .trim_matches(|c| c == '"' || c == '\'');
            if !target.is_empty() && !target.starts_with("http") {
                let next = if Path::new(target).is_absolute() {
                    PathBuf::from(target)
                } else {
                    dir.join(target)
                };
                parse_css_file(&next, defs, visited, depth + 1);
            }
        } else if let Some(rest) = line.strip_prefix("@define-color") {
            let rest = rest.trim().trim_end_matches(';').trim();
            if let Some((name, val)) = rest.split_once(char::is_whitespace) {
                defs.insert(name.trim().to_string(), val.trim().to_string());
            }
        }
    }
}

fn resolve_color(name: &str, defs: &HashMap<String, String>, depth: u8) -> Option<(u8, u8, u8)> {
    if depth > 8 {
        return None;
    }
    let val = defs.get(name)?.trim();
    parse_color_expr(val, defs, depth + 1)
}

fn parse_color_expr(val: &str, defs: &HashMap<String, String>, depth: u8) -> Option<(u8, u8, u8)> {
    if depth > 10 {
        return None;
    }
    let val = val.trim();
    if let Some(ref_name) = val.strip_prefix('@') {
        return resolve_color(ref_name.trim(), defs, depth + 1);
    }
    if let Some(hex) = val.strip_prefix('#') {
        return parse_hex(hex);
    }
    if let Some(inner) = val.strip_prefix("rgb(").and_then(|s| s.strip_suffix(')')) {
        let p: Vec<&str> = inner.split(',').collect();
        if p.len() == 3 {
            return Some((p[0].trim().parse().ok()?, p[1].trim().parse().ok()?, p[2].trim().parse().ok()?));
        }
    }
    if let Some(inner) = val.strip_prefix("rgba(").and_then(|s| s.strip_suffix(')')) {
        let p: Vec<&str> = inner.split(',').collect();
        if p.len() == 4 {
            return Some((p[0].trim().parse().ok()?, p[1].trim().parse().ok()?, p[2].trim().parse().ok()?));
        }
    }
    if let Some(inner) = val.strip_prefix("alpha(").and_then(|s| s.strip_suffix(')'))
        && let Some((c, _)) = inner.split_once(',')
    {
        return parse_color_expr(c, defs, depth + 1);
    }
    if let Some(inner) = val.strip_prefix("mix(").and_then(|s| s.strip_suffix(')')) {
        let p: Vec<&str> = inner.split(',').collect();
        if p.len() == 3 {
            let a = parse_color_expr(p[0], defs, depth + 1)?;
            let b = parse_color_expr(p[1], defs, depth + 1)?;
            let t = p[2].trim().parse::<f32>().ok()?.clamp(0.0, 1.0);
            return Some(mix_rgb(a, b, t));
        }
    }
    None
}

fn parse_hex(hex: &str) -> Option<(u8, u8, u8)> {
    match hex.len() {
        3 => Some((
            u8::from_str_radix(&hex[0..1], 16).ok()? * 17,
            u8::from_str_radix(&hex[1..2], 16).ok()? * 17,
            u8::from_str_radix(&hex[2..3], 16).ok()? * 17,
        )),
        6 | 8 => Some((
            u8::from_str_radix(&hex[0..2], 16).ok()?,
            u8::from_str_radix(&hex[2..4], 16).ok()?,
            u8::from_str_radix(&hex[4..6], 16).ok()?,
        )),
        _ => None,
    }
}

pub fn mix_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let f = |x: u8, y: u8| ((x as f32) * (1.0 - t) + (y as f32) * t).round().clamp(0.0, 255.0) as u8;
    (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_rgb_and_mix() {
        let mut defs = HashMap::new();
        defs.insert("base".into(), "#1e1e2e".into());
        defs.insert("accent".into(), "rgb(137, 180, 250)".into());
        defs.insert("mixed".into(), "mix(@base, @accent, 0.5)".into());
        assert_eq!(resolve_color("base", &defs, 0), Some((30, 30, 46)));
        assert_eq!(resolve_color("accent", &defs, 0), Some((137, 180, 250)));
        assert_eq!(resolve_color("mixed", &defs, 0), Some((84, 105, 148)));
    }

    fn over(top: Rgba, below: Rgb) -> Rgb {
        mix_rgb(below, (top.0, top.1, top.2), top.3 as f32 / 255.0)
    }

    #[test]
    fn words_are_readable_everywhere() {
        let user: HashMap<String, String> = [("view_bg_color", "#181c20"), ("window_bg_color", "#1c2024"), ("window_fg_color", "#e0e2e8"), ("headerbar_bg_color", "#1c2024"), ("popover_bg_color", "#1c2024"), ("accent_bg_color", "#99ccf9"), ("accent_fg_color", "#003351"), ("error_color", "#701010")]
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .into();
        for (defs, dark) in [(HashMap::new(), true), (HashMap::new(), false), (user, true)] {
            let desktop = Desktop { font_size: 14.0, dark, motion: true };
            let t = Theme::build(&defs, None, &LookConfig::default(), &desktop, vec![]);
            for ground in [t.chrome, t.view, t.menu] {
                let ground = (ground.0, ground.1, ground.2);
                for under in [ground, over(t.field, ground), over(t.selected, ground)] {
                    assert!(contrast(over(t.text, under), under) >= 4.5, "{dark} {under:?}");
                }
                assert!(contrast(over(t.dim, ground), ground) >= 4.5, "{dark} {ground:?}");
                assert!(contrast(over(t.danger, ground), ground) >= 4.5, "{dark} {ground:?}");
            }
            let accent = (t.accent.0, t.accent.1, t.accent.2);
            assert!(contrast(over(t.accent_fg, accent), accent) >= 3.5, "{dark}");
        }
    }
}
