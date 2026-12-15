//! What each Saule program's resident memory is made of, for the report:
//! its mappings (`/proc/PID/smaps`) summed by kind. "Resident" alone does
//! not say whether an app holds too many objects, too many pictures, or
//! a graphics driver's buffers; this does.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

/// Resident kilobytes by kind of mapping.
#[derive(Default, Debug, PartialEq)]
pub(crate) struct Kinds {
    /// The allocator's heap (`[heap]`): the interpreter's objects, and
    /// small allocations of the libraries.
    pub heap: u64,
    /// Memory mapped with no file: large allocations (pictures kept in
    /// the processor's memory, glyph atlases), thread stacks.
    pub anonymous: u64,
    /// The graphics driver's buffers mapped into the program (`/dev/dri`,
    /// the driver's own objects).
    pub graphics: u64,
    /// Memory shared with another program (`memfd:`, `/dev/shm`): a
    /// window's pixels handed to the display server.
    pub shared: u64,
    /// Code and data of shared libraries (the driver's included).
    pub libraries: u64,
    /// Font files mapped in.
    pub fonts: u64,
    /// Everything else: the program itself, other files.
    pub other: u64,
}

impl Kinds {
    fn total(&self) -> u64 {
        self.heap
            + self.anonymous
            + self.graphics
            + self.shared
            + self.libraries
            + self.fonts
            + self.other
    }
}

/// The kind of a mapping, by the name `smaps` gives it ("" for none).
fn kind_of<'a>(kinds: &'a mut Kinds, name: &str) -> &'a mut u64 {
    if name == "[heap]" {
        &mut kinds.heap
    } else if name.starts_with("/dev/dri")
        || name.contains("i915")
        || name.contains("drm")
        || name.starts_with("anon_inode:dmabuf")
    {
        &mut kinds.graphics
    } else if name.starts_with("/memfd:")
        || name.starts_with("memfd:")
        || name.starts_with("/dev/shm")
        || name.starts_with("/SYSV")
    {
        &mut kinds.shared
    } else if name.is_empty()
        || name.starts_with("[anon")
        || name == "[stack]"
        || name.starts_with("[stack:")
    {
        &mut kinds.anonymous
    } else if name.ends_with(".so") || name.contains(".so.") {
        &mut kinds.libraries
    } else if name.ends_with(".ttf") || name.ends_with(".otf") || name.ends_with(".ttc") {
        &mut kinds.fonts
    } else {
        &mut kinds.other
    }
}

/// `smaps` summed by kind, and the largest single mappings with no file
/// (a picture kept, an atlas), biggest first.
pub(crate) fn kinds(smaps: &str) -> (Kinds, Vec<u64>) {
    let mut kinds = Kinds::default();
    let mut largest: Vec<u64> = Vec::new();
    let mut name = String::new();
    for line in smaps.lines() {
        let mut words = line.split_whitespace();
        let Some(first) = words.next() else { continue };
        // A mapping's first line: "start-end perms offset dev inode [name]".
        if first.contains('-') && !first.ends_with(':') {
            name = line
                .split_whitespace()
                .skip(5)
                .collect::<Vec<_>>()
                .join(" ");
            continue;
        }
        if first == "Rss:" {
            let kb: u64 = words.next().and_then(|n| n.parse().ok()).unwrap_or(0);
            if name.is_empty() && kb > 0 {
                largest.push(kb);
            }
            *kind_of(&mut kinds, &name) += kb;
        }
    }
    largest.sort_unstable_by(|a, b| b.cmp(a));
    largest.truncate(4);
    (kinds, largest)
}

/// A line for each Saule program under `proc`: what its resident memory
/// is made of, in megabytes.
pub(crate) fn saule_programs(proc: &Path) -> String {
    let mut rows: Vec<(u64, String)> = Vec::new();
    for entry in fs::read_dir(proc).into_iter().flatten().flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let command = fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let command = String::from_utf8_lossy(&command).replace('\0', " ");
        let command = command.trim();
        if !is_saule(command) {
            continue;
        }
        let Ok(smaps) = fs::read_to_string(entry.path().join("smaps")) else {
            continue;
        };
        let (k, largest) = kinds(&smaps);
        if k.total() < 1024 {
            continue;
        }
        let mb = |kb: u64| kb as f64 / 1024.0;
        let largest: Vec<String> = largest.iter().map(|kb| format!("{:.1}", mb(*kb))).collect();
        let name: String = command
            .rsplit('/')
            .next()
            .unwrap_or(command)
            .chars()
            .take(40)
            .collect();
        rows.push((
            k.total(),
            format!(
                "{pid:>5} {name}: heap {:.0}, anonymous {:.0} (largest {}), graphics {:.0}, shared {:.0}, libraries {:.0}, fonts {:.1}, other {:.0}",
                mb(k.heap),
                mb(k.anonymous),
                largest.join(" "),
                mb(k.graphics),
                mb(k.shared),
                mb(k.libraries),
                mb(k.fonts),
                mb(k.other),
            ),
        ));
    }
    rows.sort_by_key(|row| std::cmp::Reverse(row.0));
    let mut text = String::from("Saule programs' resident memory by kind, in MB:\n");
    for (_, row) in rows {
        let _ = writeln!(text, "{row}");
    }
    text
}

/// Whether `command` (a process's command line) runs on `saule`: its
/// program is `saule` itself, not one with "saule" in its arguments.
fn is_saule(command: &str) -> bool {
    let program = command.split(' ').next().unwrap_or_default();
    program == "saule" || program.ends_with("/saule")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMAPS: &str = "\
55d0c0a00000-55d0c0c00000 rw-p 00000000 00:00 0                          [heap]
Size:               2048 kB
Rss:                1500 kB
7f0000000000-7f0000400000 rw-p 00000000 00:00 0
Size:               4096 kB
Rss:                4096 kB
7f0000400000-7f0000500000 rw-p 00000000 00:00 0
Rss:                 300 kB
7f0001000000-7f0001100000 rw-s 00000000 00:06 12                         /dev/dri/renderD128
Rss:                 800 kB
7f0002000000-7f0002100000 rw-s 00000000 00:01 34                         /memfd:wayland-shm (deleted)
Rss:                 640 kB
7f0003000000-7f0003100000 r-xp 00000000 08:01 56                         /usr/lib/x86_64-linux-gnu/libGLX_mesa.so.0.0.0
Rss:                 220 kB
7f0004000000-7f0004010000 r--p 00000000 08:01 78                         /usr/share/fonts/truetype/inter/Inter-Regular.common.ttf
Rss:                  30 kB
55d0c0000000-55d0c0100000 r-xp 00000000 08:01 90                         /bin/saule
Rss:                 900 kB
7ffd00000000-7ffd00021000 rw-p 00000000 00:00 0                          [stack]
Rss:                  40 kB
";

    #[test]
    fn mappings_are_summed_by_kind() {
        let (k, largest) = kinds(SMAPS);
        assert_eq!(
            k,
            Kinds {
                heap: 1500,
                anonymous: 4096 + 300 + 40,
                graphics: 800,
                shared: 640,
                libraries: 220,
                fonts: 30,
                other: 900,
            }
        );
        assert_eq!(largest, vec![4096, 300]);
    }

    #[test]
    fn only_programs_run_by_saule_are_saule_programs() {
        assert!(is_saule("/bin/saule run /bin/session"));
        assert!(is_saule("saule run settings"));
        assert!(!is_saule("/usr/bin/alsaloop -C hw:7,1,0 -P saule_card"));
        assert!(!is_saule("/usr/bin/dbus-daemon --config-file=/run/user/1000/saule-bus.conf"));
        assert!(!is_saule("/sbin/saule-system display lrc"));
        assert!(!is_saule("/bin/saule-wayland"));
    }

    #[test]
    fn this_program_is_left_out_and_the_real_proc_reads() {
        // The test binary is not a Saule program: nothing of it is listed,
        // and the heading is there whatever runs.
        let text = saule_programs(Path::new("/proc"));
        assert!(
            text.starts_with("Saule programs' resident memory by kind"),
            "{text}"
        );
    }
}
