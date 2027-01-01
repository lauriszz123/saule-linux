//! Flathub's apps and Ubuntu's made one catalog, an app once, and the
//! files the App Store reads it from:
//!
//!   apps               `SAULE-STORE 1`, then an app a line, most
//!                      installed first:
//!                      ID NAME SUMMARY CATEGORY ICON FLATPAK DEB PREFER
//!                      VERIFIED INSTALLS DEVELOPER KEYWORDS, between tabs
//!                      (PREFER: `flatpak` or `deb`, which this machine
//!                      installs; VERIFIED 1 or 0; KEYWORDS between `;`)
//!   details/ID         its page: `license`, `homepage`, `version`, a
//!                      `screenshot SMALL LARGE` each, a `p TEXT` a
//!                      paragraph
//!   lists              `trending ID…`, `new ID…`, `popular ID…`:
//!                      Flathub's lists, for the front page
//!
//! An app on both is Flathub's entry with Ubuntu's package beside it,
//! matched by its id or one Flathub says it is also known by (GIMP is
//! `org.gimp.GIMP` on Flathub, `gimp` in Ubuntu).

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;

use super::entry::{self, Entry};

/// Ubuntu 26.04's packages of apps that do not work, on Ubuntu either; the
/// app is Flathub's alone. dolphin-emu 2512 is built so that it and Qt
/// disagree about where Qt's signals are (`signal not found`, not a
/// position-independent program): it runs, and never shows a window.
const BROKEN: [&str; 1] = ["dolphin-emu"];

/// Ubuntu's apps folded into Flathub's: an app both have is one.
pub fn merge(flathub: Vec<Entry>, ubuntu: Vec<Entry>) -> Vec<Entry> {
    let mut all = flathub;
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for (at, app) in all.iter().enumerate() {
        by_key.insert(entry::key(&app.id), at);
        for other in &app.also {
            by_key.entry(entry::key(other)).or_insert(at);
        }
    }
    for app in ubuntu.into_iter().filter(|app| !BROKEN.contains(&app.deb.as_str())) {
        match by_key.get(&entry::key(&app.id)) {
            Some(&at) => {
                let known = &mut all[at];
                if known.deb.is_empty() {
                    known.deb = app.deb;
                }
            }
            None => {
                by_key.insert(entry::key(&app.id), all.len());
                all.push(app);
            }
        }
    }
    all
}

/// Which an app is installed as on this machine: Ubuntu's package on a
/// small one, where it has one (it shares the system's libraries, and no
/// Flatpak runtime is downloaded for it); Flathub's elsewhere (newer, and
/// in a sandbox).
pub fn prefer(app: &Entry, small: bool) -> &'static str {
    match (app.flatpak.is_empty(), app.deb.is_empty()) {
        (false, true) => "flatpak",
        (true, false) => "deb",
        _ if small => "deb",
        _ => "flatpak",
    }
}

/// A field as one line of the index: no tabs, no line breaks.
fn field(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ")
}

/// Whether `id` is safe as a file's name.
pub fn plain_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// The index line of `app`.
pub fn line(app: &Entry, installs: u64, small: bool) -> String {
    [
        field(&app.id),
        field(&app.name),
        field(&app.summary),
        entry::category(&app.categories).to_string(),
        field(&app.icon),
        field(&app.flatpak),
        field(&app.deb),
        prefer(app, small).to_string(),
        if app.verified { "1" } else { "0" }.to_string(),
        installs.to_string(),
        field(&app.developer),
        field(&app.keywords.join(";")),
    ]
    .join("\t")
}

/// The page of `app`.
pub fn details(app: &Entry) -> String {
    let mut text = String::new();
    for (key, value) in [
        ("license", &app.license),
        ("homepage", &app.homepage),
        ("version", &app.version),
    ] {
        if !value.is_empty() {
            text.push_str(&format!("{key} {}\n", field(value)));
        }
    }
    for (small, large) in &app.screenshots {
        text.push_str(&format!("screenshot {} {}\n", field(small), field(large)));
    }
    for paragraph in &app.description {
        text.push_str(&format!("p {}\n", field(paragraph)));
    }
    text
}

/// The catalog written into `folder`, through `.new` names renamed into
/// place: a reader sees the old one or the new, never half. `installs` is
/// Flathub's count of each app's installs last month; an app it has no
/// count for (Ubuntu's own) comes after, by name. Returns how many apps.
pub fn write(
    folder: &Path,
    mut apps: Vec<Entry>,
    installs: &HashMap<String, u64>,
    lists: &[(&str, Vec<String>)],
    small: bool,
) -> io::Result<usize> {
    apps.retain(|a| plain_id(&a.id) && !a.name.is_empty());
    let count = |a: &Entry| installs.get(&a.id).copied().unwrap_or(0);
    apps.sort_by(|a, b| {
        count(b)
            .cmp(&count(a))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    let pages = folder.join("details");
    let fresh = folder.join("details.new");
    let _ = fs::remove_dir_all(&fresh);
    fs::create_dir_all(&fresh)?;
    let mut index = String::from("SAULE-STORE 1\n");
    for app in &apps {
        index.push_str(&line(app, count(app), small));
        index.push('\n');
        fs::write(fresh.join(&app.id), details(app))?;
    }
    let old = folder.join("details.old");
    let _ = fs::remove_dir_all(&old);
    if pages.exists() {
        fs::rename(&pages, &old)?;
    }
    fs::rename(&fresh, &pages)?;
    let _ = fs::remove_dir_all(&old);

    let mut said = String::new();
    for (name, ids) in lists {
        said.push_str(name);
        for id in ids.iter().filter(|id| plain_id(id)) {
            said.push(' ');
            said.push_str(id);
        }
        said.push('\n');
    }
    for (name, text) in [("lists", said), ("apps", index)] {
        let part = folder.join(format!("{name}.new"));
        fs::write(&part, text)?;
        fs::rename(&part, folder.join(name))?;
    }
    Ok(apps.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, flatpak: &str, deb: &str) -> Entry {
        Entry {
            id: id.into(),
            name: id.into(),
            flatpak: flatpak.into(),
            deb: deb.into(),
            ..Entry::default()
        }
    }

    #[test]
    fn a_package_that_does_not_work_is_not_offered() {
        let app = |id: &str, flatpak: &str, deb: &str| Entry {
            id: id.into(),
            name: id.into(),
            flatpak: flatpak.into(),
            deb: deb.into(),
            ..Entry::default()
        };
        let all = merge(
            vec![app("org.DolphinEmu.dolphin-emu", "app/org.DolphinEmu.dolphin-emu/x86_64/stable", "")],
            vec![app("dolphin-emu", "", "dolphin-emu"), app("org.kde.dolphin", "", "dolphin")],
        );
        assert_eq!(all.len(), 2);
        assert!(all[0].deb.is_empty());
        assert_eq!(prefer(&all[0], true), "flatpak");
        assert_eq!(all[1].deb, "dolphin");
    }

    #[test]
    fn an_app_on_both_is_one_with_both_ways_to_install_it() {
        let mut gimp = app("org.gimp.GIMP", "app/org.gimp.GIMP/x86_64/stable", "");
        gimp.also = vec!["gimp.desktop".into()];
        let flathub = vec![
            gimp,
            app(
                "org.gnome.Calculator",
                "app/org.gnome.Calculator/x86_64/stable",
                "",
            ),
        ];
        let ubuntu = vec![
            app("gimp", "", "gimp"),
            app("org.gnome.Calculator", "", "gnome-calculator"),
            app("hivelytracker", "", "hivelytracker"),
        ];
        let all = merge(flathub, ubuntu);
        let ways: Vec<(&str, &str)> = all
            .iter()
            .map(|a| (a.id.as_str(), a.deb.as_str()))
            .collect();
        assert_eq!(
            ways,
            [
                ("org.gimp.GIMP", "gimp"),
                ("org.gnome.Calculator", "gnome-calculator"),
                ("hivelytracker", "hivelytracker")
            ]
        );
    }

    #[test]
    fn a_small_machine_takes_ubuntus_package_where_there_is_one() {
        let both = app("a", "app/a/x86_64/stable", "a");
        assert_eq!(prefer(&both, true), "deb");
        assert_eq!(prefer(&both, false), "flatpak");
        assert_eq!(
            prefer(&app("b", "app/b/x86_64/stable", ""), true),
            "flatpak"
        );
        assert_eq!(prefer(&app("c", "", "c"), false), "deb");
    }

    #[test]
    fn the_catalog_is_written_most_installed_first() {
        let folder = std::env::temp_dir().join(format!("saule-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        let mut firefox = app(
            "org.mozilla.firefox",
            "app/org.mozilla.firefox/x86_64/stable",
            "",
        );
        firefox.summary = "Fast,\tprivate".into();
        firefox.categories = vec!["Network".into(), "WebBrowser".into()];
        firefox.verified = true;
        firefox.description = vec!["Browse.".into(), "• Tabs".into()];
        firefox.screenshots = vec![("s1".into(), "l1".into())];
        let apps = vec![
            app("zed", "", "zed"),
            app("../evil", "", "x"),
            app("abc", "", "abc"),
            firefox,
        ];
        let installs = HashMap::from([("org.mozilla.firefox".to_string(), 203580)]);
        let lists = [(
            "trending",
            vec!["org.mozilla.firefox".to_string(), "../x".to_string()],
        )];
        assert_eq!(write(&folder, apps, &installs, &lists, false).unwrap(), 3);

        let index = fs::read_to_string(folder.join("apps")).unwrap();
        let lines: Vec<&str> = index.lines().collect();
        assert_eq!(lines[0], "SAULE-STORE 1");
        assert_eq!(
            lines[1],
            "org.mozilla.firefox\torg.mozilla.firefox\tFast, private\tSocial & Internet\t\tapp/org.mozilla.firefox/x86_64/stable\t\tflatpak\t1\t203580\t\t"
        );
        assert!(lines[2].starts_with("abc\t") && lines[3].starts_with("zed\t"));
        assert_eq!(
            fs::read_to_string(folder.join("details/org.mozilla.firefox")).unwrap(),
            "screenshot s1 l1\np Browse.\np • Tabs\n"
        );
        assert_eq!(
            fs::read_to_string(folder.join("lists")).unwrap(),
            "trending org.mozilla.firefox\n"
        );
        assert!(!folder.join("details/../evil").exists());
        let _ = fs::remove_dir_all(&folder);
    }
}
