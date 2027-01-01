//! The links Linux apps open: Claude's `claude://…`, which a sign-in in
//! Web ends with. Each app says its own in its desktop entry
//! (`MimeType=x-scheme-handler/claude;`), some in an entry of its own
//! that is not among the apps (Visual Studio Code's).

use crate::apps::App;
use std::fs;

/// Where the links there are apps for are said, for Web (which asks
/// before it opens one), `open` and the window manager: a line each, the
/// link's scheme, the entry that opens it and what its app is called,
/// tabs between. Beside `apps::LIST`, and written with it.
const LIST: &str = "/tmp/saule-linux-links";

pub fn tell() {
    let apps: Vec<App> = crate::apps::entries().into_iter().filter(|app| crate::apps::draws_here(&app.exec)).collect();
    say(LIST, &lines(&apps));
    crate::openers::tell(&apps);
}

/// `text` in the file `at`, for every account to read: written beside it
/// and renamed over it, so that nobody reads half.
pub fn say(at: &str, text: &str) {
    let part = format!("{at}.{}", std::process::id());
    if fs::write(&part, text).is_ok() {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&part, fs::Permissions::from_mode(0o644));
        let _ = fs::rename(&part, at);
    }
}

/// The list: an app of the app list before one that is not, where both
/// open the same links.
fn lines(apps: &[App]) -> String {
    let mut out = String::new();
    for app in apps.iter().filter(|app| app.listed).chain(apps.iter().filter(|app| !app.listed)) {
        for link in &app.links {
            out.push_str(&format!("{link}\t{}\t{}\n", app.id, name(app, apps)));
        }
    }
    out
}

/// What the app of an entry is called: one only for links is named after
/// them ("Visual Studio Code - URL Handler"), its app by the entry whose
/// windows are the same.
fn name<'a>(app: &'a App, apps: &'a [App]) -> &'a str {
    let same = |other: &&App| other.listed && !app.class.is_empty() && other.class == app.class;
    match apps.iter().find(same) {
        Some(shown) if !app.listed => &shown.name,
        _ => &app.name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_link_is_said_with_the_app_that_opens_it() {
        let entry = |id: &str, name: &str, class: &str, links: &str, listed: bool| {
            let text = format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=x %U\nStartupWMClass={class}\nMimeType={links}\nNoDisplay={}\n",
                !listed
            );
            crate::apps::parse(id, &text).unwrap()
        };
        let apps = [
            entry("code-url-handler", "Code - URL Handler", "Code", "x-scheme-handler/vscode;", false),
            entry("code", "Code", "Code", "text/plain;", true),
            entry("com.anthropic.Claude", "Claude", "c", "x-scheme-handler/claude;application/zip;", true),
        ];
        assert_eq!(lines(&apps), "claude\tcom.anthropic.Claude\tClaude\nvscode\tcode-url-handler\tCode\n");
    }
}
