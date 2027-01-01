use super::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SECTORS: u64 = 40 * 1024 * MB;
const GB: u64 = 1024 * MB;

/// A disk image laid out by `sfdisk`, which many systems' own installers
/// use: what another system left. None where this machine has none.
fn laid_out(name: &str, script: &str) -> Option<(PathBuf, File)> {
    let path = std::env::temp_dir().join(format!("saule-table-{name}-{}", std::process::id()));
    let file = File::options().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
    file.set_len(SECTORS * SECTOR).unwrap();
    let mut sfdisk = Command::new("/usr/sbin/sfdisk")
        .args(["-q", "--no-reread"])
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .ok()?;
    sfdisk.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    assert!(sfdisk.wait().unwrap().success());
    Some((path, file))
}

fn sfdisk(path: &Path, option: &str) -> String {
    let output = Command::new("/usr/sbin/sfdisk").arg(option).arg(path).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap() + &String::from_utf8(output.stderr).unwrap()
}

/// A PC as Windows lays it out: the EFI system partition, its reserved
/// one, C: and the recovery behind it.
const WINDOWS: &str = "label: gpt
label-id: 11111111-2222-3333-4444-555555555555
start=2048, size=204800, type=U, uuid=AAAAAAAA-0000-0000-0000-000000000001, name=\"EFI system partition\"
size=32768, type=E3C9E316-0B5C-4DB8-817D-F92DF00215AE
size=62914560, type=EBD0A0A2-B9E5-4433-87C0-68B6B72699C7, name=\"Basic data partition\"
start=81788928, size=1048576, type=DE94BBA4-06D1-4D40-A16A-BFD50179D6AC, attrs=\"RequiredPartition GUID:63\"
";

fn unique() -> [[u8; 16]; 2] {
    [[1; 16], [2; 16]]
}

#[test]
fn beside_windows_its_partition_gets_shorter_and_the_rest_stay() {
    let Some((path, mut file)) = laid_out("gpt", WINDOWS) else { return };
    let told = sfdisk(&path, "--dump");
    let table = Table::read(&mut file, SECTORS).unwrap();
    assert!(table.is_gpt() && table.parts().len() == 4 && table.has_room_for_two());
    let windows = *table.part(3).unwrap();

    let shorter = 15 * GB;
    let start = windows.place.start + shorter;
    let next = table.part(4).unwrap().place.start;
    let room = Partition { start: start.div_ceil(MB) * MB, sectors: next / MB * MB - start.div_ceil(MB) * MB };
    let wanted = Wanted { shorter: Some((3, shorter)), room };
    let change = table.change(&wanted, unique()).unwrap();
    change.write(&mut file).unwrap();

    // Another tool finds both copies right, and everything else as it was.
    assert!(sfdisk(&path, "--verify").contains("No errors detected"));
    let now = sfdisk(&path, "--dump");
    for line in told.lines().filter(|line| !line.contains("size=    62914560")) {
        assert!(now.contains(line), "{line}\n{now}");
    }
    assert!(now.contains("Saule Linux system") && now.contains("Saule Linux data"));

    let read = Table::read(&mut file, SECTORS).unwrap();
    assert!(table.kept_in(&read, &[3]));
    assert_eq!(read.part(3).unwrap().place.sectors, shorter);
    assert_eq!((change.system.number, change.data.number), (5, 6));
    assert_eq!(read.part(5).unwrap().place, change.system.place);
    assert_eq!(change.data.end(), room.start + room.sectors);
    // `entries`, which updates find the system by, sees them too.
    let found = crate::gpt::entries(&mut file);
    assert_eq!(found[4].partition, change.system.place);

    // And taken away again, the rest is as it was but for C:'s length.
    read.without(&[5, 6]).unwrap().write(&mut file).unwrap();
    assert!(sfdisk(&path, "--verify").contains("No errors detected"));
    let left = Table::read(&mut file, SECTORS).unwrap();
    assert_eq!(left.parts().len(), 4);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn whenever_the_power_goes_a_gpt_is_the_old_one_or_the_new() {
    let Some((path, mut file)) = laid_out("cut", WINDOWS) else { return };
    let read_all = |file: &mut File, at: u64, sectors: u64| {
        let mut bytes = vec![0u8; (sectors * SECTOR) as usize];
        read_at(file, at, &mut bytes).unwrap();
        bytes
    };
    let (old_start, old_end) = (read_all(&mut file, 0, 34), read_all(&mut file, SECTORS - 33, 33));
    let table = Table::read(&mut file, SECTORS).unwrap();
    let gap = *table.gaps().last().unwrap();
    let whole = table.gaps().into_iter().max_by_key(|gap| gap.sectors).unwrap();
    assert!(whole.sectors >= gap.sectors);
    let change = table.change(&Wanted { shorter: None, room: whole }, unique()).unwrap();
    change.write(&mut file).unwrap();
    let (new_start, new_end) = (read_all(&mut file, 0, 34), read_all(&mut file, SECTORS - 33, 33));

    // Every sector may be the last that was written: the end's first,
    // then the entries at the start, then their header.
    let mut order: Vec<(u64, Vec<u8>)> = Vec::new();
    for i in 0..33u64 {
        order.push((SECTORS - 33 + i, new_end[i as usize * 512..][..512].to_vec()));
    }
    for i in (2..34u64).chain([1]) {
        order.push((i, new_start[i as usize * 512..][..512].to_vec()));
    }
    for cut in 0..=order.len() {
        let mut put = |at: u64, bytes: &[u8]| {
            file.seek(SeekFrom::Start(at * SECTOR)).unwrap();
            file.write_all(bytes).unwrap();
        };
        put(0, &old_start);
        put(SECTORS - 33, &old_end);
        for (at, sector) in &order[..cut] {
            put(*at, sector);
        }
        // As firmware and systems read it: the first copy, or the last
        // where the first's sums are wrong.
        let found = Gpt::read(&mut file, 1).or_else(|| Gpt::read(&mut file, SECTORS - 1));
        let parts = found.unwrap_or_else(|| panic!("cut after {cut}")).parts().unwrap();
        assert!(table.parts().iter().all(|part| parts.contains(part)), "cut after {cut}");
        assert!(parts.len() == 4 || parts.len() == 6, "cut after {cut}");
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn an_mbr_with_two_free_entries_takes_two_partitions() {
    let script = "label: dos\nlabel-id: 0x12345678\nstart=2048, size=204800, type=7, bootable\nsize=41943040, type=7\n";
    let Some((path, mut file)) = laid_out("mbr", script) else { return };
    // The boot code of the system there, which the table's writer leaves.
    file.seek(SeekFrom::Start(0)).unwrap();
    file.write_all(&[0xFA; 440]).unwrap();
    let table = Table::read(&mut file, SECTORS).unwrap();
    let gap = table.gaps().into_iter().max_by_key(|gap| gap.sectors).unwrap();
    let change = table.change(&Wanted { shorter: None, room: gap }, unique()).unwrap();
    change.write(&mut file).unwrap();
    assert_eq!((change.system.number, change.data.number), (3, 4));
    assert_eq!(change.system.place.start, gap.start + MB);
    let mut first = [0u8; 512];
    read_at(&mut file, 0, &mut first).unwrap();
    assert_eq!(first[..440], [0xFA; 440]);
    let dump = sfdisk(&path, "--dump");
    assert!(dump.contains("0x12345678") && dump.contains("type=7, bootable"), "{dump}");
    assert!(table.kept_in(&Table::read(&mut file, SECTORS).unwrap(), &[]));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn an_mbr_with_one_free_entry_takes_them_inside_an_extended_one() {
    let script = "label: dos\nstart=2048, size=204800, type=7, bootable\nsize=20971520, type=7\nsize=1048576, type=27\n";
    let Some((path, mut file)) = laid_out("inside", script) else { return };
    let table = Table::read(&mut file, SECTORS).unwrap();
    let gap = table.gaps().into_iter().max_by_key(|gap| gap.sectors).unwrap();
    let change = table.change(&Wanted { shorter: None, room: gap }, unique()).unwrap();
    change.write(&mut file).unwrap();
    assert_eq!((change.system.number, change.data.number), (5, 6));
    // Another tool reads the same two, in the same places.
    let dump = sfdisk(&path, "--dump");
    for part in [change.system, change.data] {
        let line = format!("start={:>12}, size={:>12}, type=83", part.place.start, part.place.sectors);
        assert!(dump.contains(&line), "{line}\n{dump}");
    }
    let read = Table::read(&mut file, SECTORS).unwrap();
    assert_eq!(read.part(5).unwrap().place, change.system.place);
    assert_eq!(read.part(6).unwrap().place, change.data.place);
    let found = crate::gpt::entries(&mut file);
    assert_eq!(found.iter().find(|e| e.number == 6).unwrap().partition, change.data.place);

    // Taken away, the extended partition goes with them.
    read.without(&[5, 6]).unwrap().write(&mut file).unwrap();
    assert_eq!(Table::read(&mut file, SECTORS).unwrap().parts(), table.parts());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_full_mbr_and_one_with_an_extended_partition_have_no_room() {
    let four = "label: dos\nstart=2048, size=204800, type=7\nsize=204800, type=7\nsize=204800, type=7\nsize=204800, type=7\n";
    let extended = "label: dos\nstart=2048, size=204800, type=83\nsize=4194304, type=5\nsize=204800, type=82\n";
    for (name, script) in [("four", four), ("extended", extended)] {
        let Some((path, mut file)) = laid_out(name, script) else { return };
        assert!(!Table::read(&mut file, SECTORS).unwrap().has_room_for_two(), "{name}");
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn a_damaged_or_double_table_is_not_touched() {
    let Some((path, mut file)) = laid_out("damaged", WINDOWS) else { return };
    file.seek(SeekFrom::Start(2 * SECTOR + 40)).unwrap();
    file.write_all(&[9]).unwrap();
    assert!(Table::read(&mut file, SECTORS).is_err());
    std::fs::remove_file(&path).unwrap();

    let Some((path, mut file)) = laid_out("double", WINDOWS) else { return };
    file.seek(SeekFrom::Start(462)).unwrap();
    file.write_all(&layout::entry(Partition { start: 2048, sectors: 204_800 }, 7, true)).unwrap();
    assert!(Table::read(&mut file, SECTORS).unwrap_err().to_string().contains("two partition tables"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_partition_is_never_made_longer_nor_a_room_taken_that_is_not_free() {
    let Some((path, mut file)) = laid_out("never", WINDOWS) else { return };
    let table = Table::read(&mut file, SECTORS).unwrap();
    let gap = table.gaps().into_iter().max_by_key(|gap| gap.sectors).unwrap();
    let longer = Wanted { shorter: Some((3, 40 * GB)), room: gap };
    assert!(table.change(&longer, unique()).is_err());
    let over = Partition { start: gap.start - MB, sectors: gap.sectors };
    assert!(table.change(&Wanted { shorter: None, room: over }, unique()).is_err());
    std::fs::remove_file(path).unwrap();
}
