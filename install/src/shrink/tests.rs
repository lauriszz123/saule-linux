//! Real file systems in image files, made smaller, with the power cut
//! wherever it can be. They need root for the mount (`unshare -Urm` gives
//! as much of it as FUSE asks) and the tools, so they are run by
//! `scripts/test-shrink.sh`; without either they are skipped by name.

use super::*;
use std::collections::BTreeMap;
use std::os::unix::fs::FileExt;

/// Where the partition is on the test's disk: not at its start.
const START: u64 = 2048;
const SIZE: u64 = 1536 << 20;

fn place() -> Partition {
    Partition { start: START, sectors: SIZE / SECTOR }
}

struct Disk {
    folder: PathBuf,
    file: File,
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// Numbers that look like anything, the same every time.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn bytes(&mut self, length: usize) -> Vec<u8> {
        (0..length.div_ceil(8)).flat_map(|_| self.next().to_le_bytes()).take(length).collect()
    }
}

fn run(command: &mut Command) -> String {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {}", said(&output));
    said(&output)
}

/// A file system made apart, full of files and emptied of every other one,
/// so what is left lies all over it; then put into the partition.
fn disk(name: &str, make: impl Fn(&Path)) -> Disk {
    let base = std::env::var_os("SAULE_TEST_SPACE").map_or_else(std::env::temp_dir, PathBuf::from);
    let folder = base.join(format!("saule-shrink-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    let alone = folder.join("alone");
    File::create(&alone).unwrap().set_len(SIZE).unwrap();
    make(&alone);
    let path = folder.join("disk");
    let file = File::options().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
    file.set_len(START * SECTOR + SIZE + (1 << 20)).unwrap();
    copy_sparse(&File::open(&alone).unwrap(), 0, &file, START * SECTOR, SIZE);
    // What is behind the partition is nobody's to write.
    file.write_all_at(&[0xA5; 4096], START * SECTOR + SIZE).unwrap();
    fs::remove_file(alone).unwrap();
    Disk { folder, file }
}

fn copy_sparse(from: &File, from_at: u64, to: &File, to_at: u64, length: u64) {
    let mut piece = vec![0u8; 1 << 20];
    for at in (0..length).step_by(1 << 20) {
        from.read_exact_at(&mut piece, from_at + at).unwrap();
        if piece.iter().any(|&b| b != 0) {
            to.write_all_at(&piece, to_at + at).unwrap();
        }
    }
}

type Files = BTreeMap<String, u32>;

fn ntfs_files(device: &Path) -> Files {
    let listed = tool("ntfsls").arg("-f").arg(device).output().unwrap();
    assert!(listed.status.success(), "{}", said(&listed));
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter(|name| name.starts_with("file"))
        .map(|name| {
            let output = tool("ntfscat").arg("-f").arg(device).arg(name).output().unwrap();
            assert!(output.status.success(), "{name}: {}", said(&output));
            (name.to_string(), crate::gpt::crc32(&output.stdout))
        })
        .collect()
}

fn ext4_files(device: &Path) -> Files {
    let listed = tool("debugfs").args(["-R", "ls -p /"]).arg(device).output().unwrap();
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|line| line.split('/').nth(5).filter(|name| name.starts_with("file")))
        .map(|name| {
            let output = tool("debugfs").arg("-R").arg(format!("cat /{name}")).arg(device).output().unwrap();
            (name.to_string(), crate::gpt::crc32(&output.stdout))
        })
        .collect()
}

/// The files of the partition as it is on the disk.
fn files(disk: &Disk, read: fn(&Path) -> Files) -> Files {
    let served = serve(&disk.file, place(), Free::default(), 0, "files").unwrap();
    read(served.path())
}

/// The partition with everything that is written to it kept apart, to be
/// checked with tools that would change it.
fn served_apart(disk: &Disk) -> Served {
    serve(&disk.file, place(), Free::none(SIZE / BLOCK), 1 << 30, "apart").unwrap()
}

/// SAFETY of the tests, not of the code: they run only where asked to.
fn asked() -> bool {
    // SAFETY: a plain system call.
    std::env::var_os("SAULE_TEST_SHRINK").is_some() && unsafe { libc::geteuid() } == 0
}

const FILES: usize = 60;

fn make_ntfs(at: &Path) {
    run(tool("mkntfs").args(["-Q", "-F", "-L", "Windows"]).arg(at));
    let mut noise = Noise(88);
    let source = at.with_file_name("source");
    // The middle of the disk is where Windows' lists are; the files are
    // put all over by filling it up and taking the large ones out.
    fs::write(&source, vec![1u8; 300 << 20]).unwrap();
    for i in 0..3 {
        run(tool("ntfscp").arg(at).arg(&source).arg(format!("big{i}")));
    }
    for i in 0..FILES {
        let length = (noise.next() % (3 << 20)) as usize + 100;
        fs::write(&source, noise.bytes(length)).unwrap();
        run(tool("ntfscp").arg(at).arg(&source).arg(format!("file{i}")));
    }
    // An emptied file's place is free: what is after it has to move. The
    // first file made is number 64.
    for i in 0..3 {
        run(tool("ntfstruncate").arg(at).arg((64 + i).to_string()).arg("0"));
    }
}

fn make_ext4(at: &Path) {
    make_ext4_of(at, "32768");
}

/// Of groups of 16 MB, as many as a disk of a hundred gigabytes has of the
/// usual ones: the list of them gets shorter by a whole block, which the
/// file system then has for something else.
fn make_ext4_of_many_groups(at: &Path) {
    make_ext4_of(at, "4096");
}

fn make_ext4_of(at: &Path, group: &str) {
    run(tool("mke2fs").args(["-q", "-F", "-t", "ext4", "-L", "linux", "-g", group]).arg(at));
    let mut noise = Noise(99);
    let source = at.with_file_name("source");
    fs::write(&source, vec![1u8; 300 << 20]).unwrap();
    let write = |name: &str| {
        run(tool("debugfs").args(["-w", "-R"]).arg(format!("write {} {name}", source.display())).arg(at));
    };
    (0..4).for_each(|i| write(&format!("big{i}")));
    for i in 0..FILES {
        let length = (noise.next() % (3 << 20)) as usize + 100;
        fs::write(&source, noise.bytes(length)).unwrap();
        write(&format!("file{i}"));
    }
    for i in 0..4 {
        run(tool("debugfs").args(["-w", "-R", &format!("rm big{i}")]).arg(at));
    }
    // debugfs leaves it as clean as a system's shutting down does.
    let checked = tool("e2fsck").args(["-f", "-y"]).arg(at).output().unwrap();
    assert!(checked.status.code().unwrap() < 4);
}

/// What a cut leaves of `stages`: all of those before `stage`, and of that
/// one some blocks and not others, one of them half written.
fn cut(disk: &Disk, held: &mut Held, stages: &[Stage], stage: usize, noise: &mut Noise, torn: bool) {
    write(&disk.file, place(), held, &stages[..stage]).unwrap();
    let Some(cut) = stages.get(stage) else { return };
    let writes: Vec<(u64, Vec<u8>)> = match cut {
        Stage::Write(writes) => writes.clone(),
        Stage::Put(blocks) => blocks.iter().filter_map(|&b| Some((b * BLOCK, held.bytes(b)?))).collect(),
    };
    for (at, bytes) in writes {
        let whole = noise.next() % 2 == 0;
        for (i, sector) in bytes.chunks(SECTOR as usize).enumerate() {
            if whole || (torn && noise.next() % 2 == 0) {
                disk.file.write_all_at(sector, START * SECTOR + at + i as u64 * SECTOR).unwrap();
            }
        }
    }
}

/// The blocks a cut may touch, as they are, to be put back for the next.
fn before(disk: &Disk, held: &Held, stages: &[Stage]) -> Vec<(u64, Vec<u8>)> {
    let mut places: Vec<(u64, usize)> = held.held().iter().map(|b| (b * BLOCK, BLOCK as usize)).collect();
    for stage in stages {
        if let Stage::Write(writes) = stage {
            places.extend(writes.iter().map(|(at, bytes)| (*at, bytes.len())));
        }
    }
    let read = |(at, length)| {
        let mut bytes = vec![0u8; length];
        disk.file.read_exact_at(&mut bytes, START * SECTOR + at).unwrap();
        (at, bytes)
    };
    places.into_iter().map(read).collect()
}

fn put_back(disk: &Disk, was: &[(u64, Vec<u8>)]) {
    for (at, bytes) in was {
        disk.file.write_all_at(bytes, START * SECTOR + at).unwrap();
    }
}

fn nothing_behind_was_touched(disk: &Disk) {
    let mut behind = [0u8; 4096];
    disk.file.read_exact_at(&mut behind, START * SECTOR + SIZE).unwrap();
    assert!(behind.iter().all(|&b| b == 0xA5));
}

/// The second copy of the list's first records made the same as the first,
/// as Windows' check does. Windows starts from the first alone; the tools
/// here refuse a disk where they differ. What it was, to be put back.
fn copy_again(disk: &Disk) -> (u64, Vec<u8>) {
    let start = START * SECTOR;
    let mut first = [0u8; 512];
    disk.file.read_exact_at(&mut first, start).unwrap();
    let cluster = u64::from(first[13]) * 512;
    let at = |i: usize| u64::from_le_bytes(first[i..i + 8].try_into().unwrap()) * cluster;
    let (mut records, mut was) = (vec![0u8; 4096], vec![0u8; 4096]);
    disk.file.read_exact_at(&mut was, start + at(56)).unwrap();
    disk.file.read_exact_at(&mut records, start + at(48)).unwrap();
    disk.file.write_all_at(&records, start + at(56)).unwrap();
    (at(56), was)
}

const NEW_SIZE: u64 = 400 << 20;

#[test]
fn windows_disk_gets_smaller_and_keeps_every_file() {
    if !asked() {
        return;
    }
    let disk = disk("ntfs", make_ntfs);
    let told = files(&disk, ntfs_files);
    assert_eq!(told.len(), FILES);
    let least = least(&disk.file, place()).unwrap();
    assert!(least.kind == Kind::Ntfs && least.bytes < NEW_SIZE, "{least:?}");

    let Prepared { mut held, .. } = prepare(&disk.file, place(), NEW_SIZE, &mut |_| ()).unwrap();
    println!("ntfs: {} blocks held, {} MB moved", held.held().len(), held.passed >> 20);
    assert!(held.passed > 10 << 20);
    // The power goes while files are copied: nothing has changed.
    assert_eq!(files(&disk, ntfs_files), told);

    let stages = ntfs::stages(&disk.file, place(), &held).unwrap();
    let was = before(&disk, &held, &stages);
    let mut noise = Noise(7);
    for round in 0..20 {
        let stage = round % 4;
        // Of whole blocks: every file is there, before anything mends it.
        // (The last two stages are three blocks that go by each other.)
        if stage < 2 {
            cut(&disk, &mut held, &stages, stage, &mut noise, false);
            let copy = copy_again(&disk);
            assert_eq!(files(&disk, ntfs_files), told, "round {round}");
            put_back(&disk, &[copy]);
        }
        put_back(&disk, &was);

        // Of sectors: once the stick is started again all of it is done.
        let _redo = redo::keep(&disk.file, place(), &held, NEW_SIZE).unwrap().expect("room to keep it");
        cut(&disk, &mut held, &stages, stage, &mut noise, true);
        assert!(redo::finish(&disk.file, place()).unwrap(), "round {round}");
        assert!(held.is_put().unwrap(), "round {round}");
        assert_eq!(files(&disk, ntfs_files), told, "round {round}");
        assert!(!redo::finish(&disk.file, place()).unwrap());
        put_back(&disk, &was);
    }

    // Windows was started in between and wrote something: left alone.
    let kept = redo::keep(&disk.file, place(), &held, NEW_SIZE).unwrap().unwrap();
    let changed = START * SECTOR + held.held()[1] * BLOCK + 100;
    disk.file.write_all_at(b"written by Windows", changed).unwrap();
    assert!(!redo::finish(&disk.file, place()).unwrap());
    put_back(&disk, &was);
    kept.done(&disk.file, place()).unwrap();

    // And with no power cut.
    drop(held);
    shrink(&disk.file, place(), NEW_SIZE, &mut |_| ()).unwrap();
    assert_eq!(files(&disk, ntfs_files), told);
    let mut first = [0u8; 512];
    disk.file.read_exact_at(&mut first, START * SECTOR).unwrap();
    let sectors = u64::from_le_bytes(first[40..48].try_into().unwrap());
    assert!(sectors * SECTOR <= NEW_SIZE);
    nothing_behind_was_touched(&disk);
}

#[test]
fn linux_disk_gets_smaller_and_keeps_every_file() {
    if asked() {
        linux_disk("ext4", make_ext4);
    }
}

#[test]
fn linux_disk_of_many_groups_gets_smaller_and_keeps_every_file() {
    if asked() {
        linux_disk("ext4-groups", make_ext4_of_many_groups);
    }
}

fn linux_disk(name: &str, make: fn(&Path)) {
    let disk = disk(name, make);
    let told = files(&disk, ext4_files);
    assert_eq!(told.len(), FILES);
    let least = least(&disk.file, place()).unwrap();
    assert!(least.kind == Kind::Ext4 && least.bytes < NEW_SIZE, "{least:?}");

    let Prepared { mut held, journal, .. } = prepare(&disk.file, place(), NEW_SIZE, &mut |_| ()).unwrap();
    println!("ext4: {} blocks held, {} MB moved", held.held().len(), held.passed >> 20);
    assert_eq!(files(&disk, ext4_files), told);

    let stages = ext4::stages(&disk.file, place(), &held, &journal).unwrap();
    let was = before(&disk, &held, &stages);
    let mut noise = Noise(5);
    for round in 0..50 {
        let stage = round % 10;
        // The journal's and the superblock's first sectors are written by
        // themselves; a cut within them is before or after.
        let torn = matches!(stage, 0 | 3 | 4 | 6 | 9);
        cut(&disk, &mut held, &stages, stage, &mut noise, torn);
        // What every Linux does as it starts.
        let apart = served_apart(&disk);
        let mended = tool("e2fsck").arg("-p").arg(apart.path()).output().unwrap();
        assert!(mended.status.code().unwrap() <= 1, "stage {stage}: {}", said(&mended));
        assert!(!said(&mended).contains("backup"), "stage {stage}: {}", said(&mended));
        let checked = tool("e2fsck").args(["-f", "-n"]).arg(apart.path()).output().unwrap();
        assert_eq!(checked.status.code(), Some(0), "stage {stage}: {}", said(&checked));
        assert_eq!(ext4_files(apart.path()), told, "stage {stage}");
        drop(apart);
        put_back(&disk, &was);
    }

    drop(held);
    shrink(&disk.file, place(), NEW_SIZE, &mut |_| ()).unwrap();
    assert_eq!(files(&disk, ext4_files), told);
    nothing_behind_was_touched(&disk);
}

#[test]
fn a_system_that_is_not_shut_down_is_left_alone() {
    if !asked() {
        return;
    }
    // Windows that sleeps, as Fast Startup has it at every Shut Down.
    let disk_of = |name: &str, make: fn(&Path)| disk(name, make);
    let sleeping = disk_of("asleep", |at| {
        run(tool("mkntfs").args(["-Q", "-F"]).arg(at));
        let source = at.with_file_name("source");
        let mut memory = b"hibr".to_vec();
        memory.resize(1 << 20, 3);
        fs::write(&source, memory).unwrap();
        run(tool("ntfscp").arg(at).arg(&source).arg("hiberfil.sys"));
    });
    let error = least(&sleeping.file, place()).unwrap_err().to_string();
    assert!(error.contains("not fully shut down"), "{error}");

    // One that has to be checked.
    let marked = disk_of("marked", |at| {
        run(tool("mkntfs").args(["-Q", "-F"]).arg(at));
    });
    let nothing = Held::new(marked.file.try_clone().unwrap(), 0, 0, Free::default(), 0);
    for stage in ntfs::stages(&marked.file, place(), &nothing).unwrap() {
        if let Stage::Write(writes) = stage {
            for (at, bytes) in writes {
                marked.file.write_all_at(&bytes, START * SECTOR + at).unwrap();
            }
        }
    }
    let error = least(&marked.file, place()).unwrap_err().to_string();
    assert!(error.contains("needs to check its disk"), "{error}");

    // BitLocker, and a Linux whose journal was not finished.
    marked.file.write_all_at(b"-FVE-FS-", START * SECTOR + 3).unwrap();
    assert!(least(&marked.file, place()).unwrap_err().to_string().contains("BitLocker"));
    let running = disk_of("running", |at| {
        run(tool("mke2fs").args(["-q", "-F", "-t", "ext4"]).arg(at));
        run(tool("debugfs").args(["-w", "-R", "feature needs_recovery"]).arg(at));
    });
    assert!(least(&running.file, place()).unwrap_err().to_string().contains("shut down properly"));
}
