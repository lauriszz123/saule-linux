//! How dates, times, numbers, money and paper are written where the
//! computer is used, told to each app as it is opened: the C library's
//! variables for those, naming the region's locale. The language of the
//! apps is another thing and stays as it is (`LANG`, `LC_MESSAGES`).
//!
//! `saule-system` says which locale that is once it is there to be used
//! (`../system/src/region.rs`): an app told of one that is missing takes
//! none at all, and says so. An app from Flathub has the locales of its
//! runtime and not the system's, so it is told only what those have.
//!
//! Only the apps opened here are told. The Terminal and the system's own
//! programs are not: a script there reads `1.5` and would write `1,5`.

use std::fs;
use std::path::{Path, PathBuf};

const SAID: &str = "/run/saule/system/region";
const FLATPAK: &str = "/var/lib/flatpak";
const PARTS: [&str; 5] = ["LC_TIME", "LC_NUMERIC", "LC_MONETARY", "LC_PAPER", "LC_MEASUREMENT"];

/// What the app that `words` starts is told; but for how numbers are
/// written, where it has a `shell`: scripts run there.
pub fn of(words: &[String], shell: bool) -> Vec<(&'static str, String)> {
    let said = fs::read_to_string(SAID).unwrap_or_default();
    let mut roots = vec![PathBuf::from(FLATPAK)];
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(Path::new(&home).join(".local/share/flatpak"));
    }
    told(&said, words, shell, &roots)
}

fn told(said: &str, words: &[String], shell: bool, roots: &[PathBuf]) -> Vec<(&'static str, String)> {
    let Some(locale) = said.split_whitespace().nth(1) else {
        return Vec::new();
    };
    let is_flatpak = words.iter().take(2).any(|word| word == "flatpak" || word.ends_with("/flatpak"));
    if is_flatpak && !words.iter().any(|id| in_runtime(id, locale, roots)) {
        return Vec::new();
    }
    PARTS.iter().filter(|part| !shell || **part != "LC_NUMERIC").map(|part| (*part, locale.to_string())).collect()
}

/// Whether the runtime of the Flatpak app `id` has `locale`: its
/// languages are an add-on, of which only the chosen ones are there.
fn in_runtime(id: &str, locale: &str, roots: &[PathBuf]) -> bool {
    if !id.contains('.') || id.contains('/') {
        return false;
    }
    let (Some(language), Some(name)) = (locale.split('_').next(), locale.strip_suffix(".UTF-8")) else {
        return false;
    };
    let about = roots.iter().find_map(|root| {
        fs::read_to_string(root.join("app").join(id).join("current/active/metadata")).ok()
    });
    let runtime = about.as_deref().and_then(|text| {
        text.lines().find_map(|line| line.strip_prefix("runtime="))?.split_once('/')
    });
    let Some((runtime, rest)) = runtime else {
        return false;
    };
    roots.iter().any(|root| {
        root.join("runtime")
            .join(format!("{runtime}.Locale"))
            .join(rest)
            .join("active/files")
            .join(language)
            .join("lib")
            .join(format!("{name}.utf8"))
            .is_dir()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_string).collect()
    }

    #[test]
    fn an_app_is_told_the_region_s_formats_and_nothing_of_the_language() {
        let all = told("LT lt_LT.UTF-8\n", &words("gnome-calculator"), false, &[]);
        assert_eq!(all.len(), 5);
        assert!(all.iter().all(|(_, locale)| locale == "lt_LT.UTF-8"));
        assert!(!all.iter().any(|(name, _)| ["LANG", "LC_ALL", "LC_MESSAGES", "LC_CTYPE"].contains(name)));
        let terminal = told("LT lt_LT.UTF-8\n", &words("gnome-console"), true, &[]);
        assert_eq!(terminal.len(), 4);
        assert!(!terminal.iter().any(|(name, _)| *name == "LC_NUMERIC"));
        // No region, or its locale not there.
        assert!(told("", &words("gnome-calculator"), false, &[]).is_empty());
        assert!(told("AQ\n", &words("gnome-calculator"), false, &[]).is_empty());
    }

    #[test]
    fn a_flatpak_is_told_what_its_runtime_has() {
        let root = std::env::temp_dir().join(format!("saule-formats-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let app = root.join("app/org.a.B/current/active");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("metadata"), "[Application]\nname=org.a.B\nruntime=org.gnome.Platform/x86_64/49\n").unwrap();
        let roots = [root.clone()];
        let line = words("/usr/bin/flatpak run --branch=stable --command=b org.a.B");
        assert!(told("LT lt_LT.UTF-8", &line, false, &roots).is_empty());
        let has = root.join("runtime/org.gnome.Platform.Locale/x86_64/49/active/files/lt/lib/lt_LT.utf8");
        fs::create_dir_all(has).unwrap();
        assert_eq!(told("LT lt_LT.UTF-8", &line, false, &roots).len(), 5);
        assert!(told("DE de_DE.UTF-8", &line, false, &roots).is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}
