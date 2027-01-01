//! What has to be installed for what was asked: each package and all it
//! needs that is not there yet, the needed first.

use std::collections::HashSet;

use crate::index::Index;

/// Never installed, whatever needs them: Saule Linux has its own init and
/// its own way with devices, and nothing needs them to run; and its own
/// system files (`base-files` would say the system is Ubuntu).
pub const NEVER: [&str; 7] = [
    "systemd",
    "systemd-sysv",
    "udev",
    "sysvinit-core",
    "init",
    "systemd-timesyncd",
    "base-files",
];

/// Installed with the package before them, which works without them but
/// not well: Ubuntu only recommends them, and pkg does not install what
/// is recommended.
///
/// - The graphics chip's video driver, with libva (what decodes video on
///   the chip): without it every video is decoded on the processor, which
///   an Atom cannot keep up with. `i965-va-driver` is Intel's for the
///   chips from the GMA X4500 to Coffee Lake, these computers' (Bay
///   Trail's, Skylake's).
/// - Qt's Wayland platform plugin, with Qt: without it a Qt app says
///   "Could not find the Qt platform plugin wayland" and ends. With the
///   library rather than after an app is installed, so that it is there
///   before the app is first opened, however it was installed.
/// - What lists the apps that open a kind of file, with the kinds
///   themselves: without it a GTK app's "Open With" is empty, and a file
///   opened from one finds no app.
/// - What apps keep passwords and sign-ins through (libsecret, to the
///   bridge's `secrets.rs`), with NSS, which every Chromium and Electron app
///   needs: they look for it as they run, and most do not say so (Visual
///   Studio Code). Without it passwords are kept in the clear, or a sign-in
///   is forgotten (Claude).
/// - EGL, with what finds OpenGL for Xwayland and GTK: it opens it by name
///   and ends the program where it is not there.
/// - The table of accents typed with a dead key (an umlaut on its own),
///   which every toolkit reads through libxkbcommon from X11's folder.
/// - What draws SVG for Qt: the icons of its apps' buttons are SVG, and
///   were not there at all. Falkon has none of its own and does not say
///   whose it wants: KDE's.
pub const COMPANIONS: [(&str, &str); 11] = [
    ("libxkbcommon0", "libx11-data"),
    ("libnss3", "libsecret-1-0"),
    ("libepoxy0", "libegl1"),
    ("libva2", "i965-va-driver"),
    ("libqt5gui5t64", "qtwayland5"),
    ("libqt5gui5-gles", "qtwayland5"),
    ("libqt6gui6", "qt6-wayland"),
    ("libqt5gui5t64", "libqt5svg5"),
    ("libqt6gui6", "qt6-svg-plugins"),
    ("falkon", "breeze-icon-theme"),
    ("shared-mime-info", "desktop-file-utils"),
];

/// Whether a package of this version is only Ubuntu's stand-in for a snap
/// (Firefox, Thunderbird, Chromium), whose program says that the snap is
/// to be installed: there are no snaps here.
pub fn snap_only(version: &str) -> bool {
    version.split_once(':').map_or(version, |(_, rest)| rest).starts_with("1snap1")
}

pub struct Plan {
    pub order: Vec<String>,
    /// Asked for, and not there to be had.
    pub missing: Vec<String>,
    /// Packages, each with what it needs that is not to be had: Steam's
    /// from Ubuntu and its 32-bit libraries, a downloaded package made for
    /// another release.
    pub unmet: Vec<(String, String)>,
}

/// The packages `wanted` and what they need, given what is installed.
pub fn plan(index: &Index, installed: &HashSet<String>, wanted: &[String]) -> Plan {
    let mut state = State {
        index,
        installed,
        seen: HashSet::new(),
        order: Vec::new(),
        unmet: Vec::new(),
    };
    let mut missing = Vec::new();
    for name in wanted {
        match state.real(name) {
            Some(real) => state.visit(&real),
            None => missing.push(name.clone()),
        }
    }
    // Also for one there before, that came before its companion.
    for (with, companion) in COMPANIONS {
        if state.installed.contains(with) || state.seen.contains(with) {
            state.visit(companion);
        }
    }
    Plan {
        order: state.order,
        missing,
        unmet: state.unmet,
    }
}

/// What the archive's versions of `of` need that is not installed:
/// each such package and what it needs in turn, the needed first. A
/// package's new version can need a package its old one did not (Mesa
/// 26.2 needs LLVM 22, where 26.0 needed LLVM 21).
pub fn needed_by(index: &Index, installed: &HashSet<String>, of: &[String]) -> Vec<String> {
    let mut state = State {
        index,
        installed,
        seen: HashSet::new(),
        order: Vec::new(),
        unmet: Vec::new(),
    };
    for name in of {
        let Some(package) = index.get(name) else {
            continue;
        };
        for group in package.depends.clone() {
            if group.iter().any(|need| state.met(&need.name) || NEVER.contains(&need.name.as_str())) {
                continue;
            }
            if let Some(real) = group.iter().find_map(|need| state.real(&need.name)) {
                state.visit(&real);
            }
        }
    }
    state.order
}

/// Of the packages `installed`, those `asked` for and all they need: of a
/// choice, the one asked for, which stays whatever goes, or else each that
/// is there, as it may be the one an app came to use. And those of them the index does not know, whose
/// needs can't be told.
pub fn in_use(index: &Index, installed: &HashSet<String>, asked: &[String]) -> (HashSet<String>, Vec<String>) {
    let mut kept: HashSet<String> = HashSet::new();
    let mut unknown = Vec::new();
    let mut todo: Vec<String> = asked.to_vec();
    while let Some(name) = todo.pop() {
        if !installed.contains(&name) || !kept.insert(name.clone()) {
            continue;
        }
        let Some(package) = index.get(&name) else {
            unknown.push(name);
            continue;
        };
        for group in &package.depends {
            if group.len() > 1 && group.iter().any(|need| asked.contains(&need.name) && installed.contains(&need.name)) {
                continue;
            }
            for need in group {
                todo.push(need.name.clone());
                todo.extend(index.providers.get(&need.name).into_iter().flatten().cloned());
            }
        }
        todo.extend(COMPANIONS.iter().filter(|(with, _)| *with == name).map(|(_, companion)| companion.to_string()));
    }
    unknown.sort();
    (kept, unknown)
}

/// `chosen`, and every package of `outdated` that one of them needs, and
/// so on: a library upgraded without the libraries it was built with
/// (Mesa's parts, one of them new and the rest old) does not load.
pub fn with_needs(index: &Index, outdated: &HashSet<String>, chosen: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut todo: Vec<String> = chosen.to_vec();
    while let Some(name) = todo.pop() {
        if !outdated.contains(&name) || !seen.insert(name.clone()) {
            continue;
        }
        if let Some(package) = index.get(&name) {
            for group in &package.depends {
                for need in group {
                    if outdated.contains(&need.name) && !seen.contains(&need.name) {
                        todo.push(need.name.clone());
                    }
                }
            }
        }
        out.push(name);
    }
    out.sort();
    out
}

struct State<'a> {
    index: &'a Index,
    installed: &'a HashSet<String>,
    seen: HashSet<String>,
    order: Vec<String>,
    unmet: Vec<(String, String)>,
}

impl State<'_> {
    /// The package called `name`, or the first to provide it.
    fn real(&self, name: &str) -> Option<String> {
        if self.index.get(name).is_some() {
            return Some(name.to_string());
        }
        self.index.providers.get(name)?.first().cloned()
    }

    /// Whether `name` is there or on its way, itself or something that
    /// provides it.
    fn met(&self, name: &str) -> bool {
        let has = |n: &str| self.installed.contains(n) || self.seen.contains(n);
        if has(name) {
            return true;
        }
        self.index
            .providers
            .get(name)
            .is_some_and(|list| list.iter().any(|p| has(p)))
    }

    fn visit(&mut self, name: &str) {
        if self.seen.contains(name) || self.installed.contains(name) || NEVER.contains(&name) {
            return;
        }
        self.seen.insert(name.to_string());
        let Some(package) = self.index.get(name) else {
            return;
        };
        for group in package.depends.clone() {
            if group.iter().any(|need| self.met(&need.name) || NEVER.contains(&need.name.as_str())) {
                continue;
            }
            if let Some(real) = group.iter().find_map(|need| self.real(&need.name)) {
                self.visit(&real);
            } else if let Some(first) = group.first() {
                self.unmet.push((name.to_string(), first.name.clone()));
            }
        }
        self.order.push(name.to_string());
        for (with, companion) in COMPANIONS {
            if name == with {
                self.visit(companion);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::{needs, Package};

    fn p(name: &str, depends: &str, provides: &[&str]) -> Package {
        Package {
            name: name.into(),
            version: "1".into(),
            depends: needs(depends),
            provides: provides.iter().map(|s| s.to_string()).collect(),
            filename: format!("{name}.deb"),
            ..Package::default()
        }
    }

    #[test]
    fn a_new_version_s_new_needs_are_found() {
        let index = Index::from([
            p("libgbm1", "libc6, libllvm22", &[]),
            p("libllvm22", "libc6, libz3", &[]),
            p("libz3", "", &[]),
            p("libc6", "", &[]),
        ]);
        let has: HashSet<String> = ["libgbm1".to_string(), "libc6".to_string()].into();
        assert_eq!(needed_by(&index, &has, &["libgbm1".into()]), ["libz3", "libllvm22"]);
        let all: HashSet<String> = ["libgbm1".to_string(), "libc6".to_string(), "libllvm22".to_string(), "libz3".to_string()].into();
        assert!(needed_by(&index, &all, &["libgbm1".into()]).is_empty());
    }

    #[test]
    fn what_ubuntu_leaves_unsaid_comes_along() {
        for (with, companion) in [("libnss3", "libsecret-1-0"), ("libepoxy0", "libegl1"), ("libxkbcommon0", "libx11-data"), ("libqt6gui6", "qt6-svg-plugins"), ("libqt5gui5t64", "libqt5svg5")] {
            let index = Index::from([p(with, "", &[]), p(companion, "", &[])]);
            assert_eq!(plan(&index, &HashSet::new(), &[with.to_string()]).order.len(), 2, "{with}");
        }
    }

    /// Which app opens a kind of file is found with a program that
    /// Ubuntu's desktop always has, so no package asks for it.
    #[test]
    fn an_app_that_opens_files_can_be_found_by_their_kind() {
        let index = Index::from([p("kate", "shared-mime-info", &[]), p("shared-mime-info", "", &[]), p("desktop-file-utils", "", &[])]);
        let order = plan(&index, &HashSet::new(), &["kate".to_string()]).order;
        assert!(order.contains(&"desktop-file-utils".to_string()), "{order:?}");
    }

    #[test]
    fn what_an_app_from_a_file_needs_is_in_use() {
        let mut index = Index::from([
            p("libnss3", "libc6", &[]),
            p("libc6", "", &[]),
            p("gvfs", "", &[]),
            p("kde-cli-tools", "", &[]),
            p("mawk", "", &["awk"]),
            p("libva2", "", &[]),
            p("i965-va-driver", "", &[]),
            p("left", "", &[]),
        ]);
        let installed: HashSet<String> = ["discord", "libnss3", "libc6", "gvfs", "mawk", "libva2", "i965-va-driver", "left"].iter().map(|s| s.to_string()).collect();
        let asked = ["discord".to_string()];
        assert_eq!(in_use(&index, &installed, &asked).1, ["discord"]);
        // Known by what its file said: a choice is met by the one that is
        // there, not by the first.
        index.add_missing([p("discord", "libnss3, kde-cli-tools | gvfs, awk, libva2", &[])]);
        let (kept, unknown) = in_use(&index, &installed, &asked);
        assert!(unknown.is_empty());
        let mut kept: Vec<String> = kept.into_iter().collect();
        kept.sort();
        assert_eq!(kept, ["discord", "gvfs", "i965-va-driver", "libc6", "libnss3", "libva2", "mawk"]);
        // One of a choice asked for by itself is enough of it.
        let installed: HashSet<String> = installed.into_iter().chain(["kde-cli-tools".to_string()]).collect();
        assert!(in_use(&index, &installed, &asked).0.contains("kde-cli-tools"));
        let kept = in_use(&index, &installed, &["discord".into(), "gvfs".into()]).0;
        assert!(kept.contains("gvfs") && !kept.contains("kde-cli-tools"));
    }

    #[test]
    fn a_chosen_upgrade_brings_the_upgrades_it_needs() {
        let index = Index::from([
            p("mesa-libgallium", "libc6, libdrm2", &[]),
            p("libgbm1", "mesa-libgallium", &[]),
            p("libdrm2", "", &[]),
            p("libc6", "", &[]),
            p("git", "libc6", &[]),
        ]);
        let outdated: HashSet<String> = ["mesa-libgallium", "libgbm1", "libdrm2", "git"].iter().map(|s| s.to_string()).collect();
        assert_eq!(with_needs(&index, &outdated, &["libgbm1".into()]), ["libdrm2", "libgbm1", "mesa-libgallium"]);
        assert_eq!(with_needs(&index, &outdated, &["git".into()]), ["git"]);
    }

    #[test]
    fn what_is_needed_and_not_to_be_had_is_told() {
        let mut index = Index::default();
        for package in [p("steam-installer", "steam-libs, steam-libs-i386", &[]), p("steam-libs", "", &[])] {
            index.packages.insert(package.name.clone(), package);
        }
        let plan = plan(&index, &HashSet::new(), &["steam-installer".into()]);
        assert_eq!(plan.order, ["steam-libs", "steam-installer"]);
        assert_eq!(plan.unmet, [("steam-installer".to_string(), "steam-libs-i386".to_string())]);
    }

    #[test]
    fn a_stand_in_for_a_snap_is_known_by_its_version() {
        for version in ["2:1snap1-0ubuntu3", "1:1snap1-0ubuntu8"] {
            assert!(snap_only(version), "{version}");
        }
        for version in ["2.72+ubuntu26.04", "1.0-1", "2:140.5+snapshot1"] {
            assert!(!snap_only(version), "{version}");
        }
    }

    #[test]
    fn what_is_needed_comes_first_and_once() {
        let index = Index::from([
            p("git", "libc6, perl | perl-base, git-man, systemd", &[]),
            p("libc6", "", &[]),
            p("perl", "libc6", &[]),
            p("perl-base", "", &[]),
            p("git-man", "", &[]),
            p("mawk", "", &["awk"]),
            p("x", "awk", &[]),
        ]);
        let none = HashSet::new();
        let plan = plan(&index, &none, &["git".into(), "x".into(), "nope".into()]);
        assert_eq!(plan.order, ["libc6", "perl", "git-man", "git", "mawk", "x"]);
        assert_eq!(plan.missing, ["nope"]);
        assert!(plan.unmet.is_empty());
        let has: HashSet<String> = ["libc6".to_string(), "perl-base".to_string()].into();
        let plan = super::plan(&index, &has, &["git".into()]);
        assert_eq!(plan.order, ["git-man", "git"]);
    }

    #[test]
    fn the_video_driver_comes_with_libva() {
        let index = Index::from([
            p("libc6", "", &[]),
            p("libva2", "libc6", &[]),
            p("i965-va-driver", "libc6", &[]),
            p("gst-va", "libva2", &[]),
            p("nano", "libc6", &[]),
        ]);
        let none = HashSet::new();
        let plan = plan(&index, &none, &["gst-va".into()]);
        assert_eq!(plan.order, ["libc6", "libva2", "i965-va-driver", "gst-va"]);
        // libva there from before the driver was a companion: the next
        // install brings it.
        let has: HashSet<String> = ["libc6".to_string(), "libva2".to_string()].into();
        let plan = super::plan(&index, &has, &["nano".into()]);
        assert_eq!(plan.order, ["nano", "i965-va-driver"]);
    }

    #[test]
    fn qts_wayland_plugin_comes_with_qt() {
        let index = Index::from([
            p("libqt5gui5t64", "", &[]),
            p("libqt6gui6", "", &[]),
            p("qtwayland5", "libqt5gui5t64", &[]),
            p("qt6-wayland", "libqt6gui6", &[]),
            p("fceux", "libqt5gui5t64 | libqt5gui5-gles", &[]),
            p("kate", "libqt6gui6", &[]),
        ]);
        let none = HashSet::new();
        let plan = plan(&index, &none, &["fceux".into()]);
        assert_eq!(plan.order, ["libqt5gui5t64", "qtwayland5", "fceux"]);
        let plan = super::plan(&index, &none, &["kate".into()]);
        assert_eq!(plan.order, ["libqt6gui6", "qt6-wayland", "kate"]);
    }
}
