//! Reading files and writing the report's lines: what every section of
//! it is made with.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;

use super::{BUSYBOX, MOST};

pub(super) fn section(text: &mut String, title: &str) {
    let _ = writeln!(text, "\n== {title} ==");
}

pub(super) fn line(text: &mut String, name: &str, value: &str) {
    let _ = writeln!(text, "{name}: {value}");
}

pub(super) fn read(path: &str) -> String {
    fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

/// `read`, of a file an app could have put there (`files::read_small`): a
/// link in its place would bring what only root can read into the report,
/// which is written on the drives plugged in for anybody to open.
pub(super) fn read_theirs(path: &Path) -> String {
    crate::files::read_small(path, 32 * 1024 * 1024)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

pub(super) fn first_line(path: &str) -> String {
    read(path).lines().next().unwrap_or("").trim().to_string()
}

/// The value of the first `name : value` line of `text`, as
/// `/proc/cpuinfo` and `/proc/meminfo` write them.
pub(super) fn field(text: &str, name: &str) -> String {
    text.lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == name).then(|| value.trim().to_string())
        })
        .unwrap_or_default()
}

/// The entries of the folder `path`, by name.
pub(super) fn sorted(path: &str) -> Vec<(String, std::path::PathBuf)> {
    let mut entries: Vec<_> = fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| {
                    (
                        entry.file_name().to_string_lossy().into_owned(),
                        entry.path(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    entries.sort();
    entries
}

/// The last part of what the link at `path` points to: a device's
/// `driver` link names its driver.
pub(super) fn link_name(path: &Path) -> String {
    fs::read_link(path)
        .ok()
        .and_then(|to| {
            to.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
}

pub(super) fn run(args: &[&str]) -> String {
    Command::new(BUSYBOX)
        .args(args)
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default()
}

/// The end of `text`, from the start of a line, when it is longer than
/// [`MOST`]; with a line saying so.
pub(super) fn end_of(text: &str) -> String {
    if text.len() <= MOST {
        let mut out = text.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        return out;
    }
    let mut from = text.len() - MOST;
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let rest = &text[from..];
    let rest = rest.split_once('\n').map_or(rest, |(_, after)| after);
    format!("(the end of it)\n{rest}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_are_read_as_proc_writes_them() {
        let text = "processor\t: 0\nmodel name\t: Intel(R) Atom(TM) CPU N450   @ 1.66GHz\nMemTotal:        1014404 kB\n";
        assert_eq!(
            field(text, "model name"),
            "Intel(R) Atom(TM) CPU N450   @ 1.66GHz"
        );
        assert_eq!(field(text, "MemTotal"), "1014404 kB");
        assert_eq!(field(text, "flags"), "");
    }

    #[test]
    fn a_long_text_keeps_its_end_from_a_whole_line() {
        let short = "one\ntwo";
        assert_eq!(end_of(short), "one\ntwo\n");
        let long = format!("{}\nlast line\n", "x".repeat(MOST + 10));
        assert_eq!(end_of(&long), "(the end of it)\nlast line\n");
    }
}
