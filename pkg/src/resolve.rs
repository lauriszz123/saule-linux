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
    Plan {
        order: state.order,
        missing,
    }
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
}
