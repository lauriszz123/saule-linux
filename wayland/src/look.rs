//! Linux apps in Saule's look: light or dark, the accent colour, the
//! system's font and text size, Reduce Motion and Increase Contrast, and
//! their window buttons on the side Saule's are drawn over (`frame.rs`).
//!
//! The window manager writes the look to a small file every app of Saule's
//! reads (`FILE`). Each toolkit here reads its own, which are written from
//! it as the first Linux app opens, and again when it changes:
//!
//! - GTK 3 and 4, libadwaita, Firefox, Chromium and Electron read GNOME's
//!   settings (dconf), and hear of a change at once. dconf's own service
//!   is asked to write them, over the session bus; it is started by that,
//!   and by nothing before.
//! - GTK's own widgets take their colours from a theme, of which there is
//!   one for each look (`Saule-dark-7aa3f7`): a theme is read anew only
//!   where its name changes. With more contrast it is GTK's own theme for
//!   that, and the name says so, which Chromium and Firefox go by.
//! - libadwaita has its own colours, takes the accent as one of nine
//!   names, and reads one file of ours (`gtk-4.0/saule.css`), where its
//!   buttons stand.
//! - Qt and KDE's apps read `kdeglobals`, and are told by a signal.
//! - The desktop portal has the look too (`appearance.rs`): libadwaita and
//!   apps in Flatpak's sandbox go by it. Those are let read the themes.
//!
//! A file somebody else made is added to or left alone, never replaced.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::media::Bus;

/// Where the window manager writes the look.
const FILE: &str = "/tmp/saule-look";

/// Changed when what is written from a look does, so that it is written
/// again after an update.
const VERSION: u32 = 4;

/// How often a look that keeps changing (a colour being picked) is taken.
const PACE: Duration = Duration::from_millis(300);

/// How long the first app waits for its look to be written.
const PATIENCE: Duration = Duration::from_millis(1500);

type Rgb = [u8; 3];

/// Where the window buttons are on an app's own bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Buttons {
    Left,
    Right,
    /// Over the app's bar in one of Saule's (Slate, Retro), or nowhere
    /// (a tablet): the app draws none.
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub dark: bool,
    pub accent: Rgb,
    pub text: f64,
    /// The system's font, a file; "" for the one it comes with.
    pub font: String,
    pub buttons: Buttons,
    /// Reduce Motion: things appear and go without moving there.
    pub still: bool,
    /// Increase Contrast.
    pub contrast: bool,
}

impl Default for Look {
    fn default() -> Look {
        Look {
            dark: true,
            accent: [122, 163, 247],
            text: 1.0,
            font: String::new(),
            buttons: Buttons::None,
            still: false,
            contrast: false,
        }
    }
}

impl Look {
    /// What `FILE` says.
    pub fn parse(text: &str) -> Look {
        let mut look = Look::default();
        let mut accent = [0.48, 0.64, 0.97];
        for line in text.lines() {
            let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
            match word {
                "mode" => look.dark = rest != "light",
                "accent" => {
                    let said: Vec<f64> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
                    if let [r, g, b] = said[..] {
                        accent = [r, g, b];
                    }
                }
                "text" => look.text = rest.parse().ok().filter(|t| (0.5..=4.0).contains(t)).unwrap_or(1.0),
                "motion" => look.still = rest == "reduced",
                "contrast" => look.contrast = rest == "increased",
                "font" => look.font = rest.to_string(),
                "buttons" => {
                    look.buttons = match rest {
                        "left" => Buttons::Left,
                        "right" => Buttons::Right,
                        _ => Buttons::None,
                    }
                }
                _ => {}
            }
        }
        // A little deeper on a light look, as Saule's apps have it
        // (saule-wm's `SystemLook.use`).
        if !look.dark {
            accent = [accent[0] * 0.78, accent[1] * 0.78, accent[2] * 0.82];
        }
        look.accent = accent.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        look
    }

    fn mode(&self) -> &'static str {
        if self.dark { "dark" } else { "light" }
    }

    /// The name of GTK's theme for it. Chromium and Firefox take a theme for
    /// one of more contrast by its name having "HighContrast" in it.
    fn theme(&self) -> String {
        let more = if self.contrast { "-HighContrast" } else { "" };
        format!("Saule-{}-{}{more}", self.mode(), hex(self.accent).trim_start_matches('#'))
    }

    /// The colour of a link: the accent, a little deeper on a light page,
    /// and with more contrast as far from the page as text has to be.
    fn link(&self) -> Rgb {
        let link = if self.dark { self.accent } else { shade(self.accent, 0.85) };
        if self.contrast { apart(link, self.dark) } else { link }
    }

    /// The window buttons as GNOME writes them, those of a bar's start and
    /// of its end: at the start, which an app written right to left has at
    /// the right, as Saule has.
    pub(crate) fn layout(&self) -> &'static str {
        match self.buttons {
            Buttons::Left | Buttons::Right => "close,minimize,maximize:",
            Buttons::None => ":",
        }
    }
}

fn hex(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// `c` towards black, `share` of it left.
fn shade(c: Rgb, share: f64) -> Rgb {
    c.map(|v| (f64::from(v) * share).round().clamp(0.0, 255.0) as u8)
}

/// How bright `c` is, as contrast is reckoned (WCAG's relative luminance).
fn luminance(c: Rgb) -> f64 {
    let [r, g, b] = c.map(|v| {
        let v = f64::from(v) / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// `c` taken towards white on a dark page, or towards black on a light one,
/// until it stands out from it as WCAG's strictest asks of text (7 to 1).
fn apart(c: Rgb, dark: bool) -> Rgb {
    let (end, page) = if dark { (255.0, luminance([33, 33, 38])) } else { (0.0, 1.0) };
    let stands = |c: Rgb| {
        let own = luminance(c);
        (own.max(page) + 0.05) / (own.min(page) + 0.05) >= 7.0
    };
    (0..=20)
        .map(|step| c.map(|v| (f64::from(v) + (end - f64::from(v)) * f64::from(step) / 20.0).round() as u8))
        .find(|c| stands(*c))
        .unwrap_or([end as u8; 3])
}

/// The colour of text on `c`: white, or black where white would be lost.
fn on(c: Rgb) -> Rgb {
    if luminance(c) > 0.32 { [20, 20, 24] } else { [255, 255, 255] }
}

/// GNOME's accents, the nine libadwaita has, each by its colour.
const ACCENTS: [(&str, Rgb); 9] = [
    ("blue", [0x35, 0x84, 0xe4]),
    ("teal", [0x21, 0x90, 0xa4]),
    ("green", [0x3a, 0x94, 0x4a]),
    ("yellow", [0xc8, 0x88, 0x00]),
    ("orange", [0xed, 0x5b, 0x00]),
    ("red", [0xe6, 0x2d, 0x42]),
    ("pink", [0xd5, 0x61, 0x99]),
    ("purple", [0x91, 0x41, 0xac]),
    ("slate", [0x6f, 0x83, 0x96]),
];

/// A colour's hue in degrees, and how colourful it is, 0 to 1.
fn hue(c: Rgb) -> (f64, f64) {
    let [r, g, b] = c.map(f64::from);
    let (most, least) = (r.max(g).max(b), r.min(g).min(b));
    let span = most - least;
    if span < 1.0 {
        return (0.0, 0.0);
    }
    let h = if most == r {
        60.0 * ((g - b) / span)
    } else if most == g {
        60.0 * ((b - r) / span) + 120.0
    } else {
        60.0 * ((r - g) / span) + 240.0
    };
    (h.rem_euclid(360.0), span / most)
}

/// The name of GNOME's accent nearest `c`: the grey one for what has
/// hardly a colour, else the one of the nearest hue.
fn accent_name(c: Rgb) -> &'static str {
    let (h, colourful) = hue(c);
    if colourful < 0.2 {
        return "slate";
    }
    let away = |other: Rgb| {
        let d = (hue(other).0 - h).abs();
        d.min(360.0 - d)
    };
    ACCENTS
        .iter()
        .filter(|(name, _)| *name != "slate")
        .min_by(|a, b| away(a.1).total_cmp(&away(b.1)))
        .map_or("blue", |(name, _)| name)
}

/// The family a font's file is of, as fontconfig's apps ask for it.
fn family(path: &str) -> String {
    let named = (!path.is_empty()).then(|| {
        let mut fonts = resvg::usvg::fontdb::Database::new();
        fonts.load_font_file(path).ok()?;
        let face = fonts.faces().next()?;
        face.families.first().map(|(name, _)| name.clone())
    });
    named.flatten().unwrap_or_else(|| "Inter".into())
}

// ---- GNOME's settings (dconf) -------------------------------------------------

/// A setting's value, as dconf keeps it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Setting {
    Str(String),
    Float(f64),
    Int(i32),
    Bool(bool),
}

fn settings(look: &Look, family: &str) -> Vec<(&'static str, Setting)> {
    let s = |text: &str| Setting::Str(text.to_string());
    vec![
        // Off whatever is chosen: with it on, GTK 3 and 4 have GNOME's own
        // theme for it in place of the one named here, a light one and blue.
        // Who asks for the contrast itself has it of the portal
        // (`appearance.rs`).
        ("/org/gnome/desktop/a11y/interface/high-contrast", Setting::Bool(false)),
        // For those that ask for it by name; GTK, Chromium, Firefox and
        // Electron ask whether there are animations at all.
        ("/org/gnome/desktop/a11y/interface/reduced-motion", s(if look.still { "reduce" } else { "no-preference" })),
        ("/org/gnome/desktop/interface/enable-animations", Setting::Bool(!look.still)),
        ("/org/gnome/desktop/interface/accent-color", s(accent_name(look.accent))),
        ("/org/gnome/desktop/interface/color-scheme", s(if look.dark { "prefer-dark" } else { "prefer-light" })),
        // 13 pixels, as Saule's own text.
        ("/org/gnome/desktop/interface/font-name", s(&format!("{family} 10"))),
        ("/org/gnome/desktop/interface/gtk-theme", s(&look.theme())),
        ("/org/gnome/desktop/interface/text-scaling-factor", Setting::Float(look.text)),
        ("/org/gnome/desktop/wm/preferences/button-layout", s(look.layout())),
    ]
}

/// The same as the desktop portal has them: each one's group, its name
/// there and its value.
pub(crate) fn grouped(look: &Look) -> Vec<(String, &'static str, Setting)> {
    let parts = |path: &'static str| path.trim_start_matches('/').rsplit_once('/');
    settings(look, &family(&look.font))
        .into_iter()
        .filter_map(|(path, value)| parts(path).map(|(group, key)| (group.replace('/', "."), key, value)))
        .collect()
}

/// Where a container of GVariant's says its parts end: after them, each in
/// as few bytes as the whole then needs.
fn close(mut body: Vec<u8>, ends: &[usize]) -> Vec<u8> {
    let size = [1usize, 2, 4]
        .into_iter()
        .find(|size| body.len() + ends.len() * size <= (1usize << (8 * size)) - 1)
        .unwrap_or(4);
    for end in ends {
        body.extend_from_slice(&(*end as u32).to_le_bytes()[..size]);
    }
    body
}

/// The change dconf's service is asked to write: GVariant's `a{smv}`, each
/// setting's path and its new value.
fn changes(settings: &[(&str, Setting)]) -> Vec<u8> {
    let pad = |buf: &mut Vec<u8>| buf.resize(buf.len().next_multiple_of(8), 0);
    let (mut all, mut ends) = (Vec::new(), Vec::new());
    for (path, value) in settings {
        let mut entry = path.as_bytes().to_vec();
        entry.push(0);
        let named = entry.len();
        pad(&mut entry);
        // The value, its type behind it, and the byte that says there is one.
        match value {
            Setting::Str(text) => {
                entry.extend_from_slice(text.as_bytes());
                entry.extend_from_slice(b"\0\0s\0");
            }
            Setting::Float(n) => {
                entry.extend_from_slice(&n.to_le_bytes());
                entry.extend_from_slice(b"\0d\0");
            }
            Setting::Int(n) => {
                entry.extend_from_slice(&n.to_le_bytes());
                entry.extend_from_slice(b"\0i\0");
            }
            Setting::Bool(on) => entry.extend_from_slice(&[u8::from(*on), 0, b'b', 0]),
        }
        pad(&mut all);
        all.extend_from_slice(&close(entry, &[named]));
        ends.push(all.len());
    }
    close(all, &ends)
}

// ---- Files --------------------------------------------------------------------

/// GTK's theme for `look`: its own, light or dark, with the accent. Each
/// version's style sheets by name.
///
/// GTK 4 asks for some by another name, and has GNOME's own light theme
/// where a theme lacks them: for an app that is always dark, and once the
/// portal says more contrast, which may be before the theme's name changes.
fn themes(look: &Look) -> Vec<(&'static str, String)> {
    let like = |dark: bool, contrast: bool| sheets(&Look { dark, contrast, ..look.clone() })[1].clone();
    let [three, four] = sheets(look);
    vec![
        ("gtk-3.0/gtk.css", three),
        ("gtk-4.0/gtk.css", four),
        ("gtk-4.0/gtk-dark.css", like(true, look.contrast)),
        ("gtk-4.0/gtk-hc.css", like(look.dark, true)),
        ("gtk-4.0/gtk-hc-dark.css", like(true, true)),
    ]
}

/// GTK 3's style sheet for `look`, and GTK 4's.
fn sheets(look: &Look) -> [String; 2] {
    let coloured = |sheet: &str| {
        sheet
            .replace("@accent;", &format!("{};", hex(look.accent)))
            .replace("@deep;", &format!("{};", hex(shade(look.accent, 0.72))))
            .replace("@on;", &format!("{};", hex(on(look.accent))))
            .replace("@link;", &format!("{};", hex(look.link())))
            .replace("@accent)", &format!("{})", hex(look.accent)))
            .replace("@deep)", &format!("{})", hex(shade(look.accent, 0.72))))
            .replace("@accent,", &format!("{},", hex(look.accent)))
    };
    let base = "@import url(\"resource:///org/gtk/libgtk/theme/";
    // GTK 4's sheets themselves: from 4.20 on its `gtk-dark.css` asks a
    // setting which of them to read, and is light where nobody says it.
    let (three, four) = match (look.dark, look.contrast) {
        (true, false) => ("Adwaita/gtk-contained-dark.css", "Default/Default-dark.css"),
        (false, false) => ("Adwaita/gtk-contained.css", "Default/Default-light.css"),
        (true, true) => ("HighContrast/gtk-contained-inverse.css", "Default/Default-hc-dark.css"),
        (false, true) => ("HighContrast/gtk-contained.css", "Default/Default-hc.css"),
    };
    [
        format!("{base}{three}\");\n{}", coloured(include_str!("look/gtk3.css"))),
        format!("{base}{four}\");\n{}", coloured(include_str!("look/gtk4.css"))),
    ]
}

/// What Qt and KDE's apps are told, by group of `kdeglobals`.
fn kde(look: &Look, family: &str) -> Vec<(String, Vec<(String, String)>)> {
    let rgb = |c: Rgb| format!("{},{},{}", c[0], c[1], c[2]);
    // Saule's own windows, bars, buttons and pages (saule-wm's
    // `SystemLook.modern`).
    let (window, button, page, mut text, mut dim): (Rgb, Rgb, Rgb, Rgb, Rgb) = if look.dark {
        ([38, 38, 43], [54, 54, 60], [33, 33, 38], [242, 242, 247], [150, 150, 158])
    } else {
        ([245, 245, 247], [252, 252, 253], [255, 255, 255], [26, 26, 31], [118, 118, 124])
    };
    if look.contrast {
        text = if look.dark { [255; 3] } else { [0; 3] };
        dim = apart(dim, look.dark);
    }
    let link = look.link();
    let group = |back: Rgb, other: Rgb, text: Rgb, dim: Rgb, link: Rgb| {
        [
            ("BackgroundNormal", back),
            ("BackgroundAlternate", other),
            ("DecorationFocus", look.accent),
            ("DecorationHover", look.accent),
            ("ForegroundNormal", text),
            ("ForegroundActive", link),
            ("ForegroundInactive", dim),
            ("ForegroundLink", link),
            ("ForegroundVisited", dim),
            ("ForegroundNegative", [218, 68, 83]),
            ("ForegroundNeutral", [220, 130, 50]),
            ("ForegroundPositive", [46, 160, 90]),
        ]
        .map(|(name, colour)| (name.to_string(), rgb(colour)))
        .to_vec()
    };
    let font = format!("{family},{},-1,5,50,0,0,0,0,0", (10.0 * look.text * 10.0).round() / 10.0);
    let on = on(look.accent);
    let mut general = vec![
        ("ColorScheme".to_string(), look.theme()),
        ("AccentColor".to_string(), rgb(look.accent)),
    ];
    general.extend(["font", "menuFont", "toolBarFont"].map(|name| (name.to_string(), font.clone())));
    vec![
        ("General".into(), general),
        // None take any time; else as long as the style has them.
        ("KDE".into(), vec![("AnimationDurationFactor".into(), if look.still { "0" } else { "1" }.into())]),
        ("Colors:Window".into(), group(window, button, text, dim, link)),
        ("Colors:Header".into(), group(window, button, text, dim, link)),
        ("Colors:Button".into(), group(button, window, text, dim, link)),
        ("Colors:View".into(), group(page, window, text, dim, link)),
        ("Colors:Tooltip".into(), group(button, window, text, dim, link)),
        ("Colors:Complementary".into(), group(window, button, text, dim, link)),
        ("Colors:Selection".into(), group(look.accent, shade(look.accent, 0.85), on, on, on)),
    ]
}

/// The icons Qt's apps take for their buttons, if they have none of their
/// own: KDE's, those drawn for dark windows in the dark, where the others
/// are black on black. Another set somebody chose (`have`) stays.
fn icons(look: &Look, have: &str) -> Option<(String, Vec<(String, String)>)> {
    let chosen = value_in(have, "Icons", "Theme").unwrap_or_default();
    if !["", "breeze", "breeze-dark"].contains(&chosen.as_str()) {
        return None;
    }
    let set = if look.dark { "breeze-dark" } else { "breeze" };
    Some(("Icons".into(), vec![("Theme".into(), set.into())]))
}

/// The settings file `text` with `wanted` in it, group by group: what else
/// is in it stays as it was.
fn merged(text: &str, wanted: &[(String, Vec<(String, String)>)]) -> String {
    let mut out = String::new();
    let mut left: Vec<(String, Vec<(String, String)>)> = wanted.to_vec();
    // The keys of the group being gone through not yet written.
    let mut open: Vec<(String, String)> = Vec::new();
    let finish = |out: &mut String, open: &mut Vec<(String, String)>| {
        if open.is_empty() {
            return;
        }
        // Before the empty lines the group ends with.
        let kept = out.trim_end_matches('\n').len();
        let gap = out.split_off(kept);
        for (key, value) in open.drain(..) {
            let _ = write!(out, "\n{key}={value}");
        }
        out.push_str(if gap.is_empty() { "\n" } else { &gap });
    };
    for line in text.lines() {
        let said = line.trim();
        if let Some(name) = said.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            finish(&mut out, &mut open);
            if let Some(at) = left.iter().position(|(group, _)| group == name) {
                open = left.remove(at).1;
            }
        } else if let Some((key, _)) = said.split_once('=') {
            if let Some(at) = open.iter().position(|(name, _)| name == key.trim()) {
                let (key, value) = open.remove(at);
                let _ = writeln!(out, "{key}={value}");
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    finish(&mut out, &mut open);
    for (group, keys) in left {
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = writeln!(out, "[{group}]");
        for (key, value) in keys {
            let _ = writeln!(out, "{key}={value}");
        }
    }
    out
}

/// A list in a settings file (`a;b;`) with all of `wanted` in it.
fn listed(list: &str, wanted: &[&str]) -> String {
    let mut out: Vec<&str> = list.split(';').filter(|s| !s.is_empty()).collect();
    for name in wanted {
        let bare = |s: &str| s.trim_end_matches(":ro").trim_end_matches(":create").to_string();
        if !out.iter().any(|have| bare(have) == bare(name)) {
            out.push(name);
        }
    }
    out.join(";") + ";"
}

/// The value of `key` in `group` of a settings file.
fn value_in(text: &str, group: &str, key: &str) -> Option<String> {
    let mut within = false;
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            within = name == group;
        } else if let Some((name, value)) = line.split_once('=').filter(|_| within) {
            if name.trim() == key {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

/// Write `text` to `path` where it is not what is there.
fn put(path: &Path, text: &str) -> std::io::Result<()> {
    if fs::read_to_string(path).is_ok_and(|have| have == text) {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    // Through a link of the person's own (a folder of dotfiles) to where it
    // points; and whole, never half of it where an app is reading.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let part = path.with_extension("saule-part");
    fs::write(&part, text)?;
    fs::rename(&part, &path)
}

const MARK: &str = "# Written by Saule Linux: the look chosen in Settings.\n";
const IMPORT: &str = "@import url(\"saule.css\");";

/// What Flatpak's apps are let read of the person's: GTK's themes and
/// styles, and KDE's colours.
const SHARED: [&str; 4] =
    ["xdg-data/themes:ro", "xdg-config/gtk-3.0:ro", "xdg-config/gtk-4.0:ro", "xdg-config/kdeglobals:ro"];

/// Every file of `look`, under the person's folders.
fn write(look: &Look, family: &str, config: &Path, data: &Path, flatpak: bool) -> std::io::Result<()> {
    // GTK's theme; those of the looks before are taken away.
    let all = data.join("themes");
    let name = look.theme();
    for (path, sheet) in themes(look) {
        put(&all.join(&name).join(path), &sheet)?;
    }
    for old in fs::read_dir(&all).into_iter().flatten().flatten() {
        let said = old.file_name().to_string_lossy().into_owned();
        if said != name && (said.starts_with("Saule-dark-") || said.starts_with("Saule-light-")) {
            let _ = fs::remove_dir_all(old.path());
        }
    }
    // Where libadwaita's buttons stand: read from the person's own style
    // sheet, which is kept.
    put(&config.join("gtk-4.0/saule.css"), include_str!("look/controls4.css"))?;
    let own = config.join("gtk-4.0/gtk.css");
    let sheet = fs::read_to_string(&own).unwrap_or_default();
    if !sheet.contains(IMPORT) {
        put(&own, &format!("{IMPORT}\n{sheet}"))?;
    }
    // GTK apps on X11, where nothing tells them GNOME's settings.
    let ini = config.join("gtk-3.0/settings.ini");
    let have = fs::read_to_string(&ini).unwrap_or_default();
    if have.is_empty() || have.starts_with(MARK) {
        let text = format!(
            "{MARK}[Settings]\ngtk-theme-name={name}\ngtk-font-name={family} 10\ngtk-decoration-layout={}\n\
             gtk-application-prefer-dark-theme={}\ngtk-enable-animations={}\n",
            look.layout(),
            u8::from(look.dark),
            u8::from(!look.still)
        );
        put(&ini, &text)?;
    }
    let globals = config.join("kdeglobals");
    let have = fs::read_to_string(&globals).unwrap_or_default();
    let mut told = kde(look, family);
    told.extend(icons(look, &have));
    put(&globals, &merged(&have, &told))?;
    if flatpak {
        let overrides = data.join("flatpak/overrides/global");
        let have = fs::read_to_string(&overrides).unwrap_or_default();
        let list = listed(&value_in(&have, "Context", "filesystems").unwrap_or_default(), &SHARED);
        let shared = ("Context".into(), vec![("filesystems".into(), list)]);
        // KDE's look in a Qt app (QT_QPA_PLATFORMTHEME) brings KDE's own
        // file dialog, which in there sees none of the person's files.
        let dialogs = ("Environment".into(), vec![("PLASMA_INTEGRATION_USE_PORTAL".into(), "1".into())]);
        put(&overrides, &merged(&have, &[shared, dialogs]))?;
    }
    Ok(())
}

/// Ask dconf's service to write GNOME's settings, which every open app that
/// reads them then hears of; and tell Qt's and KDE's apps.
fn tell(look: &Look, family: &str) -> Result<(), String> {
    let mut bus = Bus::session()?;
    let wrote = bus.call_bytes(
        "ca.desrt.dconf",
        "/ca/desrt/dconf/Writer/user",
        "ca.desrt.dconf.Writer",
        "Change",
        &changes(&settings(look, family)),
    );
    // Qt 6 takes its colours in again; KDE's own apps their colours (0) and
    // their fonts (1).
    bus.colour_scheme_changed(&look.theme())?;
    bus.kde_changed(0)?;
    bus.kde_changed(1)?;
    wrote
}

// ---- When ---------------------------------------------------------------------

/// The person's folders the looks are written in.
struct Folders {
    config: PathBuf,
    data: PathBuf,
    /// What was last written, so that it is not written each time the
    /// computer is started.
    stamp: PathBuf,
}

impl Folders {
    fn new() -> Option<Folders> {
        let home = PathBuf::from(std::env::var_os("HOME").filter(|h| !h.is_empty())?);
        let named = |name: &str, or: &str| {
            std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home.join(or))
        };
        Some(Folders {
            config: named("XDG_CONFIG_HOME", ".config"),
            data: named("XDG_DATA_HOME", ".local/share"),
            stamp: named("XDG_STATE_HOME", ".local/state").join("saule/linux-look"),
        })
    }
}

/// Write `look` for the toolkits, where it is not what they have. One at a
/// time: the later look is the one that stays.
fn apply(look: &Look) {
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock();
    let Some(folders) = Folders::new() else {
        return;
    };
    let flatpak = Path::new("/var/lib/flatpak").exists() || folders.data.join("flatpak").exists();
    let stamp = format!("{VERSION} {look:?} flatpak={flatpak}\n");
    let there = folders.data.join("themes").join(look.theme()).join("gtk-3.0/gtk.css").exists();
    if there && fs::read_to_string(&folders.stamp).is_ok_and(|have| have == stamp) {
        return;
    }
    let family = family(&look.font);
    if let Err(e) = write(look, &family, &folders.config, &folders.data, flatpak) {
        eprintln!("saule-wayland: the look of Linux apps could not be written: {e}");
        return;
    }
    // Without dconf (no GTK app installed yet) it is tried with the next app.
    match tell(look, &family) {
        Ok(()) => {
            let _ = put(&folders.stamp, &stamp);
        }
        Err(e) => eprintln!("saule-wayland: GNOME's settings could not be written: {e}"),
    }
}

/// The look, followed from the first Linux app on.
pub struct Looks {
    pub look: Look,
    /// An app has been opened: until then nothing is written.
    used: bool,
    /// The file's folder watched, for its being put in place anew.
    watch: Option<std::os::fd::OwnedFd>,
    /// Changed, and to be taken then.
    due: Option<Instant>,
    file: PathBuf,
}

impl Looks {
    pub fn new() -> Looks {
        let file = std::env::var_os("SAULE_LOOK").map_or_else(|| PathBuf::from(FILE), PathBuf::from);
        let look = fs::read_to_string(&file).map(|text| Look::parse(&text)).unwrap_or_default();
        Looks { look, used: false, watch: None, due: None, file }
    }

    pub fn used(&self) -> bool {
        self.used
    }

    /// A Linux app is about to open: the first finds its look written.
    pub fn opening(&mut self) {
        let first = !self.used;
        self.used = true;
        if first {
            self.watch = watch(&self.file);
            self.read();
        }
        // On a thread, not waited for past what an app can wait: the bus
        // starts dconf's service for it.
        let look = self.look.clone();
        let (done, waited) = std::sync::mpsc::channel();
        let started = std::thread::Builder::new().name("look".into()).spawn(move || {
            crate::appearance::say(&look);
            apply(&look);
            let _ = done.send(());
        });
        if first && started.is_ok() {
            let _ = waited.recv_timeout(PATIENCE);
        }
    }

    fn read(&mut self) {
        if let Ok(text) = fs::read_to_string(&self.file) {
            self.look = Look::parse(&text);
        }
    }

    /// What to wait on for a change of the look.
    pub fn fd(&self) -> Option<std::os::fd::RawFd> {
        use std::os::fd::AsRawFd;
        self.watch.as_ref().map(|fd| fd.as_raw_fd())
    }

    /// How long until a change is to be taken, where there is one.
    pub fn wait_ms(&self) -> Option<i32> {
        self.due.map(|due| due.saturating_duration_since(Instant::now()).as_millis() as i32 + 1)
    }

    /// Take a changed look in: true when it is another.
    pub fn changed(&mut self) -> bool {
        if self.watch.as_ref().is_some_and(stirred) && self.due.is_none() {
            self.due = Some(Instant::now() + PACE);
        }
        if !self.due.is_some_and(|due| Instant::now() >= due) {
            return false;
        }
        self.due = None;
        let before = self.look.clone();
        self.read();
        if self.look == before {
            return false;
        }
        self.opening();
        true
    }
}

/// Hear of `file` being put in place (it is written beside it and renamed).
fn watch(file: &Path) -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    let folder = std::ffi::CString::new(file.parent()?.as_os_str().as_bytes()).ok()?;
    // SAFETY: plain system calls; the descriptor is this function's alone
    // until it is given out.
    unsafe {
        let fd = libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC);
        if fd < 0 {
            return None;
        }
        let fd = std::os::fd::OwnedFd::from_raw_fd(fd);
        (libc::inotify_add_watch(fd.as_raw_fd(), folder.as_ptr(), libc::IN_MOVED_TO) >= 0).then_some(fd)
    }
}

/// Whether anything was said on `watch`: all of it read.
fn stirred(watch: &std::os::fd::OwnedFd) -> bool {
    use std::os::fd::AsRawFd;
    let mut any = false;
    let mut buf = [0u8; 4096];
    // SAFETY: `buf` is as long as said, and the descriptor does not wait.
    while unsafe { libc::read(watch.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {
        any = true;
    }
    any
}

#[cfg(test)]
#[path = "look_tests.rs"]
mod tests;
