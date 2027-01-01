//! Which files Linux apps open, for Files (which gives a file it has no
//! app of its own for to one of them) and the window manager (which lets
//! such a file through to its app): by the end of the file's name, as
//! the desktop entries say it in kinds (`MimeType=application/pdf;`) and
//! shared-mime-info has the names of each kind.

use crate::apps::App;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

/// A line for each: the end of the name (`odt`), the desktop entry, the
/// app's name, and `text` where the file is text, tabs between; of one
/// end's apps the one to open it first. Beside `apps::LIST`, and written
/// with it.
const LIST: &str = "/tmp/saule-linux-files";

/// Where the kinds there are, and what they are called, is said.
const KINDS: &str = "/usr/share/mime";

/// Kinds named here as well: what names them comes with apps for the
/// desktop, which Wine is not.
const NAMED: &str = "1:application/vnd.microsoft.portable-executable:*.exe\n1:application/x-msi:*.msi\n";

pub fn tell(apps: &[App]) {
    let read = |name: &str| fs::read_to_string(Path::new(KINDS).join(name)).unwrap_or_default();
    let chosen = std::env::var_os("HOME").and_then(|home| fs::read_to_string(Path::new(&home).join(".config/mimeapps.list")).ok());
    let text = lines(apps, &read("globs2"), &read("aliases"), &read("subclasses"), &chosen.unwrap_or_default());
    crate::links::say(LIST, &text);
}

/// The list, from shared-mime-info's own files and the person's choices.
fn lines(apps: &[App], globs: &str, aliases: &str, parents: &str, chosen: &str) -> String {
    let pair = |line: &'_ str| line.split_once(' ').map(|(a, b)| (a.to_string(), b.trim().to_string()));
    let known: HashMap<String, String> = aliases.lines().filter_map(pair).collect();
    let parents: HashMap<String, String> = parents.lines().filter_map(pair).collect();
    let chosen = choices(chosen);

    let mut openers: HashMap<String, Vec<&App>> = HashMap::new();
    for app in apps.iter().filter(|app| takes_files(&app.exec)) {
        for kind in &app.kinds {
            let list = openers.entry(known.get(kind).unwrap_or(kind).clone()).or_default();
            if !list.iter().any(|there| there.id == app.id) {
                list.push(app);
            }
        }
    }
    for (kind, list) in &mut openers {
        list.sort_by_key(|app| {
            let first = chosen.get(kind) != Some(&app.id);
            (first, !app.listed, crate::apps::of_the_system(&app.id), app.name.to_lowercase())
        });
        // An entry for one kind alone, of an app that is there already
        // (Okular has one for each it reads).
        let mut names = HashSet::new();
        list.retain(|app| names.insert(app.name.clone()));
    }

    let mut out = String::new();
    let mut said = HashSet::new();
    // The heaviest first: which kind a name is where several say so.
    let mut ends: Vec<(u32, &str, &str)> = globs.lines().chain(NAMED.lines()).filter_map(end_of).collect();
    ends.sort_by_key(|(weight, ..)| std::cmp::Reverse(*weight));
    for (_, kind, end) in ends {
        let end = end.to_ascii_lowercase();
        let text = if is_text(kind, &parents) { "text" } else { "" };
        for app in openers.get(kind).into_iter().flatten() {
            if said.insert((end.clone(), app.id.as_str())) {
                out.push_str(&format!("{end}\t{}\t{}\t{text}\n", app.id, app.name));
            }
        }
    }
    out
}

/// Whether a file of `kind` is one to write in: text, or a kind of it
/// (JSON, a script). Not a picture or a document that is only kept as text
/// (SVG, a flat OpenDocument).
fn is_text(kind: &str, parents: &HashMap<String, String>) -> bool {
    let shown = ["image/", "audio/", "video/", "application/vnd."];
    if shown.iter().any(|start| kind.starts_with(start)) {
        return false;
    }
    let mut kind = Some(kind);
    for _ in 0..8 {
        match kind {
            Some(of) if of.starts_with("text/") => return true,
            Some(of) => kind = parents.get(of).map(String::as_str),
            None => return false,
        }
    }
    false
}

/// `50:application/pdf:*.pdf`: the weight, the kind and the end of the
/// name, where the name is all that is asked of it.
fn end_of(line: &str) -> Option<(u32, &str, &str)> {
    let mut parts = line.split(':');
    let (weight, kind, glob) = (parts.next()?, parts.next()?, parts.next()?);
    let end = glob.strip_prefix("*.")?;
    let plain = !end.is_empty() && end.chars().all(|c| c.is_ascii_alphanumeric() || "+-_".contains(c));
    Some((weight.parse().ok()?, kind, end)).filter(|_| plain)
}

/// Whether an app's command takes what it is to open.
fn takes_files(exec: &str) -> bool {
    ["%f", "%F", "%u", "%U"].iter().any(|code| exec.contains(code))
}

/// Which entry opens which kind, as the person chose in an app that asks
/// to be the one ("Make VLC the default"), or with `xdg-mime`.
fn choices(text: &str) -> HashMap<String, String> {
    let mut inside = false;
    let mut out = HashMap::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[Default Applications]";
        } else if let Some((kind, entries)) = line.split_once('=').filter(|_| inside) {
            if let Some(entry) = entries.split(';').next().and_then(|e| e.trim().strip_suffix(".desktop")) {
                out.insert(kind.trim().to_string(), entry.to_string());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLOBS: &str = "# made\n50:application/vnd.oasis.opendocument.text:*.odt\n50:video/mp4:*.mp4\n50:text/csv:*.csv\n50:text/x-readme:readme*\n40:video/x-other:*.mp4\n50:image/x-xcf:*.xcf\n50:application/x-shellscript:*.sh\n";

    fn app(id: &str, name: &str, exec: &str, kinds: &str, more: &str) -> App {
        let text = format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nMimeType={kinds}\n{more}");
        crate::apps::parse(id, &text).unwrap()
    }

    #[test]
    fn a_file_is_opened_by_the_app_that_says_its_kind() {
        let apps = [
            app("mpv", "mpv", "mpv -- %U", "video/mp4;", ""),
            app("vlc", "VLC", "vlc %U", "video/mp4;x-scheme-handler/mms;", ""),
            app("writer", "Writer", "writer %U", "application/x-odt;", ""),
            app("calc", "Calc", "calc %U", "text/csv;application/x-shellscript;", ""),
            app("noFiles", "None", "none", "image/x-xcf;", ""),
        ];
        let said = lines(&apps, GLOBS, "application/x-odt application/vnd.oasis.opendocument.text\n", "application/x-shellscript text/plain\n", "");
        assert_eq!(
            said,
            "odt\twriter\tWriter\t\nmp4\tvlc\tVLC\t\nmp4\tmpv\tmpv\t\ncsv\tcalc\tCalc\ttext\nsh\tcalc\tCalc\ttext\n"
        );
        // The person's choice before any.
        let said = lines(&apps, GLOBS, "", "", "[Default Applications]\nvideo/mp4=mpv.desktop;\n");
        assert!(said.starts_with("mp4\tmpv\tmpv\t\nmp4\tvlc\tVLC\t\n"), "{said}");
    }

    /// The entry the image has for Wine, which Ubuntu's package is without.
    #[test]
    fn a_windows_program_opens_with_wine_where_that_is_installed() {
        let text = include_str!("../../rootfs/usr/share/applications/wine.desktop");
        let wine = crate::apps::parse("wine", text).unwrap();
        assert!(wine.listed, "opens its settings by itself");
        assert_eq!(wine.needs, "wine", "not there without it");
        assert_eq!(crate::apps::words(&wine.exec, Some("/home/a/Set up.exe")), ["sh", "/usr/share/saule/wine", "/home/a/Set up.exe"]);
        assert_eq!(lines(&[wine], "", "", "", ""), "exe\twine\tWine\t\nmsi\twine\tWine\t\n");
    }

    #[test]
    fn a_picture_kept_as_text_is_a_picture() {
        let of = |a: &str, b: &str| (a.to_string(), b.to_string());
        let parents = [of("application/xml", "text/plain"), of("image/svg+xml", "application/xml"), of("application/x-php", "application/xml")].into();
        assert!(is_text("application/x-php", &parents));
        assert!(!is_text("image/svg+xml", &parents));
        assert!(!is_text("application/pdf", &parents));
    }

    #[test]
    fn an_app_with_an_entry_for_each_kind_is_named_once() {
        let apps = [
            app("okular_one", "Okular", "okular %U", "image/x-xcf;", "NoDisplay=true\n"),
            app("okular_two", "Okular", "okular %U", "image/x-xcf;", "NoDisplay=true\n"),
            app("gimp", "GIMP", "gimp %U", "image/x-xcf;", ""),
        ];
        assert_eq!(lines(&apps, GLOBS, "", "", ""), "xcf\tgimp\tGIMP\t\nxcf\tokular_one\tOkular\t\n");
    }
}
