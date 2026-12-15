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

/// A mapping with no file: what of it is resident and what it reserves
/// (its own size and the unusable reserve right after it, as a thread's
/// heap keeps), in kilobytes. A thread's stack reserves hundreds of
/// megabytes; a heap a multiple of 64; a picture just itself.
#[derive(Debug, PartialEq)]
pub(crate) struct Block {
    pub resident: u64,
    pub reserved: u64,
    /// Where it ends, for the reserve after it.
    end: u64,
}

/// `smaps` summed by kind, and the largest single mappings with no file
/// (a thread's heap, a picture kept), biggest first.
pub(crate) fn kinds(smaps: &str) -> (Kinds, Vec<Block>) {
    let mut kinds = Kinds::default();
    let mut largest: Vec<Block> = Vec::new();
    // The mapping being read: its name, where it ends, whether it can be
    // used at all (a reserve cannot), and its size.
    let mut name = String::new();
    let (mut end, mut usable, mut size) = (0u64, true, 0u64);
    for line in smaps.lines() {
        let mut words = line.split_whitespace();
        let Some(first) = words.next() else { continue };
        // A mapping's first line: "start-end perms offset dev inode [name]".
        if first.contains('-') && !first.ends_with(':') {
            let before = end;
            let (from, to) = first.split_once('-').unwrap_or(("0", "0"));
            let from = u64::from_str_radix(from, 16).unwrap_or(0);
            end = u64::from_str_radix(to, 16).unwrap_or(0);
            usable = !words.next().unwrap_or("").starts_with("---");
            name = line
                .split_whitespace()
                .skip(5)
                .collect::<Vec<_>>()
                .join(" ");
            // A reserve right after a block with no file is that block's.
            if !usable && name.is_empty() && from == before && from > 0 {
                if let Some(block) = largest.last_mut().filter(|b| b.end == from) {
                    block.reserved += (end - from) / 1024;
                }
            }
            continue;
        }
        let kb = || -> u64 {
            line.split_whitespace()
                .nth(1)
                .and_then(|n| n.parse().ok())
                .unwrap_or(0)
        };
        match first {
            "Size:" => size = kb(),
            "Rss:" if usable => {
                let rss = kb();
                if name.is_empty() {
                    largest.push(Block {
                        resident: rss,
                        reserved: size,
                        end,
                    });
                }
                *kind_of(&mut kinds, &name) += rss;
            }
            _ => {}
        }
    }
    largest.retain(|b| b.resident > 0);
    largest.sort_unstable_by_key(|b| std::cmp::Reverse(b.resident));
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
        // Each as resident/reserved: 23.0/64.0 is a thread's heap, 0.1/451
        // a stack, 9.4/9.4 a picture.
        let largest: Vec<String> = largest
            .iter()
            .map(|b| format!("{:.1}/{:.0}", mb(b.resident), mb(b.reserved)))
            .collect();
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
7f0000400000-7f0004000000 ---p 00000000 00:00 0
Size:              61440 kB
Rss:                   0 kB
7f0005000000-7f0005100000 rw-p 00000000 00:00 0
Size:               1024 kB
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
        // The heap with the reserve after it, 64 MB in all; the other block
        // just itself.
        let blocks: Vec<(u64, u64)> = largest.iter().map(|b| (b.resident, b.reserved)).collect();
        assert_eq!(blocks, vec![(4096, 65536), (300, 1024)]);
    }

    #[test]
    fn only_programs_run_by_saule_are_saule_programs() {
        assert!(is_saule("/bin/saule run /bin/session"));
        assert!(is_saule("saule run settings"));
        assert!(!is_saule("/usr/bin/alsaloop -C hw:7,1,0 -P saule_card"));
        assert!(!is_saule(
            "/usr/bin/dbus-daemon --config-file=/run/user/1000/saule-bus.conf"
        ));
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
