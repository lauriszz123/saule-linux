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
pub const COMPANIONS: [(&str, &str); 4] = [
    ("libva2", "i965-va-driver"),
    ("libqt5gui5t64", "qtwayland5"),
    ("libqt5gui5-gles", "qtwayland5"),
    ("libqt6gui6", "qt6-wayland"),
];

pub struct Plan {
    pub order: Vec<String>,
    /// Asked for, and not there to be had.
    pub missing: Vec<String>,
}

/// The packages `wanted` and what they need, given what is installed.
pub fn plan(index: &Index, installed: &HashSet<String>, wanted: &[String]) -> Plan {
    let mut state = State {
        index,
        installed,
        seen: HashSet::new(),
        order: Vec::new(),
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
