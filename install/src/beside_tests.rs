use super::*;
use std::path::PathBuf;

const SECTORS: u64 = 120 * 1024 * MB;

fn part(start: u64, sectors: u64) -> Part {
    Part {
        number: 3,
        place: Partition { start, sectors },
        kind: Kind::Gpt(WINDOWS_DATA),
        active: false,
    }
}

#[test]
fn what_one_gives_and_the_free_space_behind_it_are_one_room() {
    // 100 GB with 30 in it, and 10 GB free behind.
    let windows = part(MB, 100 * 1024 * MB);
    let gap = Partition { start: windows.end(), sectors: 10 * 1024 * MB };
    let room = beside_part(&windows, 30 * GB, &[gap]);
    // It keeps the 30, a tenth more, and 6 to go on with.
    assert_eq!(room.most, 110 * GB - 39 * GB);
    assert_eq!(room.usual, 35 * GB);
    assert_eq!(room.shared, 110 * GB);
    assert_eq!(room.least, LEAST);

    // Less than what is free: its partition stays as it is.
    let wanted = room.wanted(9 * GB).unwrap();
    assert_eq!(wanted.shorter, None);
    assert_eq!(wanted.room.start + wanted.room.sectors, gap.start + gap.sectors);
    // More: what is missing is its.
    let wanted = room.wanted(40 * GB).unwrap();
    assert_eq!(wanted.shorter, Some((3, 70 * 1024 * MB)));
    assert!(room.wanted(room.most + 1).is_err() && room.wanted(LEAST - 1).is_err());
}

#[test]
fn a_full_one_gives_nothing() {
    let room = beside_part(&part(MB, 40 * 1024 * MB), 36 * GB, &[]);
    assert!(room.most < LEAST);
}

struct Image(PathBuf);

impl Drop for Image {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn image(name: &str) -> (Image, File) {
    let path = std::env::temp_dir().join(format!("saule-beside-{name}-{}", std::process::id()));
    let file = File::options().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
    file.set_len(SECTORS * SECTOR).unwrap();
    (Image(path), file)
}

/// An MBR with one partition of 20 GB, some system's code, and free space.
fn with_a_system(file: &File) -> [u8; 512] {
    let mut first = [0x33u8; 512];
    first[446..510].fill(0);
    let place = Partition { start: MB, sectors: 20 * 1024 * MB };
    first[446..462].copy_from_slice(&crate::layout::entry(place, 7, true));
    first[510..].copy_from_slice(&[0x55, 0xAA]);
    file.write_all_at(&first, 0).unwrap();
    first
}

#[test]
fn free_space_is_used_and_given_back_with_the_code_that_was_there() {
    let (_image, mut file) = image("mbr");
    let first = with_a_system(&file);
    let gap_before = vec![0x77u8; 30 * 512];
    file.write_all_at(&gap_before, 512).unwrap();

    let room = room(&mut file, SECTORS, false).unwrap();
    assert_eq!((room.shared, room.most), (0, 100 * GB - (1 << 20) - (1 << 20) * ((SECTORS % MB != 0) as u64)));
    let ours = make(&mut file, SECTORS, false, room.usual, &mut |_| ()).unwrap();
    assert_eq!(shares(&mut file, SECTORS), Some(ours));
    // Asked again, it is the same partitions that are written.
    assert_eq!(make(&mut file, SECTORS, false, 1, &mut |_| ()).unwrap(), ours);

    let folder = std::env::temp_dir().join(format!("saule-beside-target-{}", std::process::id()));
    fs::create_dir_all(folder.join("grub")).unwrap();
    fs::write(folder.join("grub/grub.cfg"), "the system\n").unwrap();
    let mut boot = vec![0xEB; 512];
    boot[510..].copy_from_slice(&[0x55, 0xAA]);
    let grub = Grub { boot, core: vec![0x11; 90_000] };
    let names = vec!["Windows".to_string()];
    // Twice: an installation over it keeps the first system's code.
    for _ in 0..2 {
        start_by_bios(&mut file, &grub, &ours, &names, &folder).unwrap();
        assert_eq!(fs::read(folder.join(OLD_FIRST)).unwrap()[..446], first[..446]);
        let config = fs::read_to_string(folder.join("grub/grub.cfg")).unwrap();
        assert!(config.starts_with("the system\nset timeout_style=menu"));
        assert_eq!(config.matches("menuentry \"Windows\"").count(), 1);
    }
    let mut now = [0u8; 512];
    file.read_exact_at(&mut now, 0).unwrap();
    assert_eq!(now[0], 0xEB);
    // The disk's signature, the table and the mark of the one to start.
    assert_eq!(now[440..446], first[440..446]);
    assert!(Table::read(&mut file, SECTORS).unwrap().part(1).unwrap().active);
    // The gap, where another GRUB would be, and the mark, are untouched.
    let mut gap = vec![0u8; gap_before.len()];
    file.read_exact_at(&mut gap, 512).unwrap();
    assert_eq!(gap, gap_before);
    assert_eq!(shares(&mut file, SECTORS), Some(ours));

    give_back_first(&mut file, &ours).unwrap();
    unmake(&mut file, SECTORS).unwrap();
    file.read_exact_at(&mut now, 0).unwrap();
    assert_eq!(now, first);
    assert_eq!(shares(&mut file, SECTORS), None);
    fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_disk_started_the_other_way_is_refused_and_says_what_to_do() {
    let (_image, mut file) = image("other-way");
    with_a_system(&file);
    let error = room(&mut file, SECTORS, true).unwrap_err().to_string();
    assert!(error.contains("Legacy"), "{error}");
}

#[test]
fn the_others_are_started_by_their_own_files() {
    let esp = std::env::temp_dir().join(format!("saule-beside-esp-{}", std::process::id()));
    for file in ["EFI/Microsoft/Boot/BOOTMGFW.EFI", "EFI/ubuntu/shimx64.efi", "EFI/ubuntu/grubx64.efi", "EFI/BOOT/BOOTX64.EFI"] {
        fs::create_dir_all(esp.join(file).parent().unwrap()).unwrap();
        fs::write(esp.join(file), "x").unwrap();
    }
    let program = esp.join("EFI/BOOT/BOOTX64.EFI");
    into_folder(&esp, &program, 64, "1-2").unwrap();
    let names = ["Windows".to_string(), "Ubuntu".to_string()];
    assert_eq!(
        loaders(&esp, &names),
        vec![
            ("Windows".to_string(), "/EFI/Microsoft/Boot/BOOTMGFW.EFI".to_string()),
            ("Ubuntu".to_string(), "/EFI/ubuntu/shimx64.efi".to_string()),
        ]
    );
    let find = fs::read_to_string(esp.join("EFI/saule/grub.cfg")).unwrap();
    assert!(find.contains("--set=root 1-2"));
    assert_eq!(quoted("A \"$(x)\" name"), "A (x) name");
    fs::remove_dir_all(esp).unwrap();
}

/// Installed again, the system's partition has another number than the disk
/// showed when it was first read: it is asked of the partition itself.
#[test]
fn what_grub_looks_for_is_read_from_the_partition() {
    let path = std::env::temp_dir().join(format!("saule-ids-{}", std::process::id()));
    let mut bytes = vec![0u8; 4096];
    bytes[39..43].copy_from_slice(&0x294E_56B7u32.to_le_bytes());
    bytes[22] = 1;
    bytes[1024 + 0x68..1024 + 0x78].copy_from_slice(&[0xCE; 16]);
    std::fs::write(&path, &bytes).unwrap();
    let partition = std::fs::File::open(&path).unwrap();
    assert_eq!(fat_id(&partition).unwrap(), "294E-56B7");
    assert_eq!(ext_id(&partition).unwrap(), "cececece-cece-cece-cece-cececececece");
    std::fs::remove_file(path).unwrap();
}
