//! One app as the catalogs describe it, from Flathub or Ubuntu, and the
//! App Store's categories it is put in.

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    /// Its AppStream id without `.desktop` (`org.gimp.GIMP`).
    pub id: String,
    pub name: String,
    pub summary: String,
    /// Paragraphs; a list's items each a paragraph starting "• ".
    pub description: Vec<String>,
    /// The freedesktop categories it names (`Graphics`, `2DGraphics`).
    pub categories: Vec<String>,
    pub keywords: Vec<String>,
    pub developer: String,
    /// An address (Flathub's), or a file's name in Ubuntu's icons.
    pub icon: String,
    /// Each screenshot: a smaller picture and a larger one.
    pub screenshots: Vec<(String, String)>,
    pub license: String,
    pub homepage: String,
    pub version: String,
    /// Flathub's: `app/org.gimp.GIMP/x86_64/stable`.
    pub flatpak: String,
    /// Ubuntu's: the package.
    pub deb: String,
    /// Flathub says its maker publishes it.
    pub verified: bool,
    /// Other ids it is known by (`gimp`), from `<provides><id>`.
    pub also: Vec<String>,
}

/// The App Store's categories, in the order shown, each with the
/// freedesktop categories that put an app in it: the first that names
/// one of an app's categories is its own (a game that is also graphics is
/// a game).
pub const CATEGORIES: &[(&str, &[&str])] = &[
    ("Games", &["Game"]),
    (
        "Developer Tools",
        &["Development", "IDE", "Debugger", "RevisionControl"],
    ),
    (
        "Graphics & Design",
        &[
            "Graphics",
            "2DGraphics",
            "3DGraphics",
            "VectorGraphics",
            "RasterGraphics",
            "Photography",
        ],
    ),
    (
        "Music & Video",
        &[
            "AudioVideo",
            "Audio",
            "Video",
            "Music",
            "Player",
            "Recorder",
        ],
    ),
    (
        "Education",
        &[
            "Education",
            "Science",
            "Math",
            "Astronomy",
            "Geography",
            "Languages",
        ],
    ),
    (
        "Productivity",
        &[
            "Office",
            "WordProcessor",
            "Spreadsheet",
            "Presentation",
            "Calendar",
            "ContactManagement",
            "Finance",
            "Viewer",
        ],
    ),
    (
        "Social & Internet",
        &[
            "Network",
            "Chat",
            "InstantMessaging",
            "Email",
            "WebBrowser",
            "Feed",
            "P2P",
            "FileTransfer",
        ],
    ),
    (
        "Utilities",
        &[
            "Utility",
            "System",
            "Settings",
            "Accessibility",
            "Archiving",
            "Compression",
            "FileManager",
            "TextEditor",
            "Security",
        ],
    ),
];

/// The App Store category an app with these freedesktop categories is in.
pub fn category(of: &[String]) -> &'static str {
    CATEGORIES
        .iter()
        .find(|(_, names)| of.iter().any(|c| names.contains(&c.as_str())))
        .map_or("Utilities", |(name, _)| name)
}

/// An id as it is matched across catalogs: without `.desktop`, in small
/// letters.
pub fn key(id: &str) -> String {
    id.trim_end_matches(".desktop").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_goes_in_the_first_category_that_names_it() {
        let words = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(category(&words(&["Graphics", "Game"])), "Games");
        assert_eq!(category(&words(&["AudioVideo", "Player"])), "Music & Video");
        assert_eq!(category(&words(&["Office"])), "Productivity");
        assert_eq!(category(&words(&[])), "Utilities");
        assert_eq!(key("org.gnome.Calculator.desktop"), "org.gnome.calculator");
    }
}
