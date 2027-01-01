//! A `.deb`: an `ar` archive of `debian-binary`, `control.tar.*` (what the
//! package is, and its scripts) and `data.tar.*` (its files), each tar
//! packed with gzip, xz or zstd.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::after::Settings;
use crate::layout::Layout;

/// The members of the `ar` archive `file` holds: the name of each, where
/// it starts and how long it is. Only their headers are read: a package
/// is read from its file as it is unpacked, never held whole (a game's
/// data is hundreds of megabytes, more than a tablet's memory).
pub fn members<R: Read + Seek>(file: &mut R) -> io::Result<Vec<(String, u64, u64)>> {
    let end = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(0))?;
    let mut magic = [0u8; 8];
    if file.read_exact(&mut magic).is_err() || &magic != b"!<arch>\n" {
        return Err(bad("not a package"));
    }
    let mut at = 8u64;
    let mut out = Vec::new();
    while at + 60 <= end {
        file.seek(SeekFrom::Start(at))?;
        let mut head = [0u8; 60];
        file.read_exact(&mut head)?;
        let name = String::from_utf8_lossy(&head[..16]).trim().trim_end_matches('/').to_string();
        let size: u64 = String::from_utf8_lossy(&head[48..58])
            .trim()
            .parse()
            .map_err(|_| bad("a damaged package"))?;
        let start = at + 60;
        if start + size > end {
            return Err(bad("a package cut short"));
        }
        out.push((name, start, size));
        at = start + size + (size % 2);
    }
    Ok(out)
}

/// What unpacks a member as it is read, by the compression its name says.
/// Of an xz it holds what the package's maker had it look back on (256 MB
/// for Chrome's, 8 MB for most), never the whole of it unpacked.
fn reading(name: &str, packed: impl Read + 'static) -> io::Result<Box<dyn Read>> {
    if name.ends_with(".zst") {
        let reader = ruzstd::StreamingDecoder::new(packed).map_err(|e| bad(&e.to_string()))?;
        Ok(Box::new(reader))
    } else if name.ends_with(".xz") {
        Ok(Box::new(lzma_rust2::XzReader::new(io::BufReader::new(packed), true)))
    } else if name.ends_with(".gz") {
        Ok(Box::new(flate2::read::GzDecoder::new(packed)))
    } else if name.ends_with(".tar") {
        Ok(Box::new(packed))
    } else {
        Err(bad("a package packed in a way not known"))
    }
}

/// The member of the package file at `path` whose name starts `wanted`,
/// unpacked as it is read, given to `with`; the rest of it read through
/// after, so that it is known to have come whole.
fn with_member<T>(path: &Path, wanted: &str, with: impl FnOnce(&mut dyn Read) -> io::Result<T>) -> io::Result<T> {
    let mut file = fs::File::open(path)?;
    let (name, start, size) = members(&mut file)?
        .into_iter()
        .find(|(name, _, _)| name.starts_with(wanted))
        .ok_or_else(|| bad("a package without its files"))?;
    file.seek(SeekFrom::Start(start))?;
    let mut reader = reading(&name, file.take(size))?;
    let got = with(&mut reader)?;
    io::copy(&mut reader, &mut io::sink())?;
    Ok(got)
}

/// The control tar of the package file at `path` (what it is, and its
/// scripts: small), unpacked.
pub fn control_of(path: &Path) -> io::Result<Vec<u8>> {
    with_member(path, "control.tar", |reader| {
        let mut out = Vec::new();
        reader.read_to_end(&mut out)?;
        Ok(out)
    })
}

/// The control tar in the start of a package's file, unpacked; or how many
/// bytes of the file it takes, where `head` is not enough.
pub fn control_in(head: &[u8]) -> io::Result<Result<Vec<u8>, u64>> {
    let mut at = 8;
    if !head.starts_with(b"!<arch>\n") {
        return Err(bad("not a package"));
    }
    // The first member, or the second, after `debian-binary`.
    for _ in 0..3 {
        let Some(line) = head.get(at..at + 60) else {
            return Ok(Err(at as u64 + 60));
        };
        let name = String::from_utf8_lossy(&line[..16]).trim().trim_end_matches('/').to_string();
        let size: usize = String::from_utf8_lossy(&line[48..58]).trim().parse().map_err(|_| bad("a damaged package"))?;
        if size > MOST_CONTROL {
            break;
        }
        let end = at + 60 + size;
        if name.starts_with("control.tar") {
            return match head.get(at + 60..end) {
                Some(packed) => unpacked(&name, packed).map(Ok),
                None => Ok(Err(end as u64)),
            };
        }
        at = end + size % 2;
    }
    Err(bad("a package that does not say what it is"))
}

/// No package's control tar is near as large.
const MOST_CONTROL: usize = 16 << 20;

/// The files of the package file at `path` put in their places, read
/// from it as they are unpacked.
pub fn unpack_file(path: &Path, layout: &Layout, settings: &mut Settings) -> io::Result<Vec<PathBuf>> {
    with_member(path, "data.tar", |reader| unpack(reader, layout, settings))
}

/// What `look` tells of each file: its place (`/usr/…`), where it points if
/// it is a link, its size, and its bytes to be read.
pub type Each<'a> = dyn FnMut(&Path, Option<PathBuf>, u64, &mut dyn Read) -> io::Result<()> + 'a;

/// The files of the package file at `path`, told one after another as they
/// are unpacked, and put nowhere.
pub fn look(path: &Path, each: &mut Each) -> io::Result<()> {
    with_member(path, "data.tar", |reader| {
        for entry in tar::Archive::new(reader).entries()? {
            let mut entry = entry?;
            let inside = entry.path()?.into_owned();
            let at = Path::new("/").join(inside.strip_prefix(".").unwrap_or(&inside));
            let kind = entry.header().entry_type();
            if kind.is_symlink() {
                let to = entry.link_name()?.map(|to| to.into_owned());
                each(&at, Some(to.unwrap_or_default()), 0, &mut io::empty())?;
            } else if kind.is_file() {
                let size = entry.size();
                each(&at, None, size, &mut entry)?;
            }
        }
        Ok(())
    })
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

/// A member unpacked, by the compression its name says.
pub fn unpacked(name: &str, packed: &[u8]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    if name.ends_with(".zst") {
        let mut reader = ruzstd::StreamingDecoder::new(packed).map_err(|e| bad(&e.to_string()))?;
        reader.read_to_end(&mut out)?;
    } else if name.ends_with(".xz") {
        lzma_rust2::XzReader::new(packed, true).read_to_end(&mut out)?;
    } else if name.ends_with(".gz") {
        flate2::read::GzDecoder::new(packed).read_to_end(&mut out)?;
    } else if name.ends_with(".tar") {
        out.extend_from_slice(packed);
    } else {
        return Err(bad("a package packed in a way not known"));
    }
    Ok(out)
}

/// The file called `wanted` (`postinst`, `control`) in a control tar.
pub fn control_file(control: &[u8], wanted: &str) -> Option<String> {
    let mut archive = tar::Archive::new(control);
    for entry in archive.entries().ok()? {
        let mut entry = entry.ok()?;
        let path = entry.path().ok()?.to_string_lossy().into_owned();
        if path.trim_start_matches("./") == wanted {
            let mut text = String::new();
            entry.read_to_string(&mut text).ok()?;
            return Some(text);
        }
    }
    None
}

/// The files of a data tar, put in their places: what was made, files
/// and links (not folders), to be taken away again. A file in /etc the
/// person changed is left (`Settings`); elsewhere it is replaced.
pub fn unpack(data: &mut dyn Read, layout: &Layout, settings: &mut Settings) -> io::Result<Vec<PathBuf>> {
    let mut made = Vec::new();
    let mut archive = tar::Archive::new(data);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let inside = entry.path()?.into_owned();
        let Some(at) = layout.place(&inside) else {
            continue;
        };
        let kind = entry.header().entry_type();
        let mode = entry.header().mode().unwrap_or(0o644);
        if kind.is_dir() {
            fs::create_dir_all(&at)?;
            let _ = fs::set_permissions(&at, fs::Permissions::from_mode(mode & 0o7777));
            continue;
        }
        if let Some(parent) = at.parent() {
            fs::create_dir_all(parent)?;
        }
        let in_etc = at.starts_with(&layout.etc);
        if in_etc && !settings.may_put(&at) {
            continue;
        }
        // A folder is not replaced by a file or a link (`/bin -> usr/bin`,
        // where /bin is laid out as /usr/bin already).
        if fs::symlink_metadata(&at).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let _ = fs::remove_file(&at);
        if kind.is_symlink() {
            let target = entry.link_name()?.ok_or_else(|| bad("a link to nothing"))?.into_owned();
            symlink(&target, &at)?;
        } else if kind.is_hard_link() {
            let target = entry.link_name()?.ok_or_else(|| bad("a link to nothing"))?.into_owned();
            let Some(original) = layout.place(&target) else {
                continue;
            };
            if fs::hard_link(&original, &at).is_err() {
                fs::copy(&original, &at)?;
            }
        } else if kind.is_file() {
            let mut out = fs::File::create(&at)?;
            io::copy(&mut entry, &mut out)?;
            drop(out);
            fs::set_permissions(&at, fs::Permissions::from_mode(mode & 0o7777))?;
            if in_etc {
                settings.put(&at);
            }
        } else {
            continue;
        }
        made.push(at);
    }
    Ok(made)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_archive_s_members_are_found() {
        let mut ar = b"!<arch>\n".to_vec();
        for (name, body) in [("debian-binary", b"2.0\n".as_slice()), ("x.tar", b"abc".as_slice())] {
            ar.extend(format!("{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", name, 0, 0, 0, 100644, body.len()).bytes());
            ar.extend_from_slice(body);
            if body.len() % 2 == 1 {
                ar.push(b'\n');
            }
        }
        let found = members(&mut io::Cursor::new(&ar)).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].0, "x.tar");
        let (start, size) = (found[1].1 as usize, found[1].2 as usize);
        assert_eq!(&ar[start..start + size], b"abc");
    }

    #[test]
    fn an_xz_is_unpacked_and_one_cut_short_or_damaged_is_not() {
        let packed: Vec<u8> = vec![
            0xfd, 0x37, 0x7a, 0x58, 0x5a, 0x00, 0x00, 0x04, 0xe6, 0xd6, 0xb4, 0x46, 0x04, 0xc0,
            0x1b, 0x17, 0x21, 0x01, 0x16, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0xef, 0x92, 0xa2, 0x34, 0x01, 0x00, 0x16, 0x74, 0x68, 0x65, 0x20, 0x66, 0x69, 0x6c,
            0x65, 0x73, 0x20, 0x6f, 0x66, 0x20, 0x61, 0x20, 0x70, 0x61, 0x63, 0x6b, 0x61, 0x67,
            0x65, 0x0a, 0x00, 0x00, 0x22, 0xd5, 0xab, 0x4f, 0x82, 0x94, 0xc6, 0xbe, 0x00, 0x01,
            0x37, 0x17, 0xd8, 0x90, 0x52, 0x33, 0x1f, 0xb6, 0xf3, 0x7d, 0x01, 0x00, 0x00, 0x00,
            0x00, 0x04, 0x59, 0x5a
        ];
        assert_eq!(unpacked("control.tar.xz", &packed).unwrap(), b"the files of a package\n");
        assert!(unpacked("control.tar.xz", &packed[..packed.len() - 30]).is_err());
        let mut damaged = packed.clone();
        damaged[30] ^= 1;
        assert!(unpacked("control.tar.xz", &damaged).is_err());
    }
}
