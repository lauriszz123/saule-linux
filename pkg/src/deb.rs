//! A `.deb`: an `ar` archive of `debian-binary`, `control.tar.*` (what the
//! package is, and its scripts) and `data.tar.*` (its files), each tar
//! packed with gzip, xz or zstd.

use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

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
/// xz's is a thread of its own, writing into a pipe this reads (lzma-rs
/// writes what it unpacks rather than being read from); what it found
/// wrong is had from `finished` with the thread.
type Unpacking = (Box<dyn Read>, Option<JoinHandle<io::Result<()>>>);

fn reading(name: &str, packed: impl Read + Send + 'static) -> io::Result<Unpacking> {
    if name.ends_with(".zst") {
        let reader = ruzstd::StreamingDecoder::new(packed).map_err(|e| bad(&e.to_string()))?;
        Ok((Box::new(reader), None))
    } else if name.ends_with(".xz") {
        let (reader, mut writer) = io::pipe()?;
        let thread = std::thread::spawn(move || {
            let mut input = io::BufReader::new(packed);
            lzma_rs::xz_decompress(&mut input, &mut writer).map_err(|e| bad(&format!("{e:?}")))
        });
        Ok((Box::new(reader), Some(thread)))
    } else if name.ends_with(".gz") {
        Ok((Box::new(flate2::read::GzDecoder::new(packed)), None))
    } else if name.ends_with(".tar") {
        Ok((Box::new(packed), None))
    } else {
        Err(bad("a package packed in a way not known"))
    }
}

/// The member's unpacking thread ended, and what it said.
fn finished(thread: Option<JoinHandle<io::Result<()>>>) -> io::Result<()> {
    match thread {
        None => Ok(()),
        Some(thread) => thread.join().unwrap_or_else(|_| Err(bad("a package that could not be unpacked"))),
    }
}

/// The member of the package file at `path` whose name starts `wanted`,
/// unpacked as it is read, given to `with`; the rest of it read through
/// after, so that its unpacking ends as it should.
fn with_member<T>(path: &Path, wanted: &str, with: impl FnOnce(&mut dyn Read) -> io::Result<T>) -> io::Result<T> {
    let mut file = fs::File::open(path)?;
    let (name, start, size) = members(&mut file)?
        .into_iter()
        .find(|(name, _, _)| name.starts_with(wanted))
        .ok_or_else(|| bad("a package without its files"))?;
    file.seek(SeekFrom::Start(start))?;
    let (mut reader, thread) = reading(&name, file.take(size))?;
    let got = with(&mut reader);
    let drained = got.is_ok().then(|| io::copy(&mut reader, &mut io::sink()));
    drop(reader);
    let unpacked = finished(thread);
    let got = got?;
    if let Some(drained) = drained {
        drained?;
    }
    unpacked?;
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

/// The files of the package file at `path` put in their places, read
/// from it as they are unpacked.
pub fn unpack_file(path: &Path, layout: &Layout) -> io::Result<Vec<PathBuf>> {
    with_member(path, "data.tar", |reader| unpack(reader, layout))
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
        let mut input = io::BufReader::new(packed);
        lzma_rs::xz_decompress(&mut input, &mut out).map_err(|e| bad(&format!("{e:?}")))?;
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
/// and links (not folders), to be taken away again. A file already at a
/// place in /etc is the person's and is left; elsewhere it is replaced.
pub fn unpack(data: &mut dyn Read, layout: &Layout) -> io::Result<Vec<PathBuf>> {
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
        if in_etc && fs::symlink_metadata(&at).is_ok() {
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
        } else {
            continue;
        }
        made.push(at);
    }
    Ok(made)
}

/// The links an install script makes with `update-alternatives --install
/// LINK NAME PATH PRIORITY [--slave LINK NAME PATH]…`: (link, path) each,
/// the first a script names for a link being the one kept.
pub fn alternatives(script: &str) -> Vec<(String, String)> {
    let joined = script.replace("\\\n", " ");
    let mut out = Vec::new();
    for line in joined.lines() {
        let words: Vec<String> = line
            .split_whitespace()
            .map(|w| w.trim_matches(|c| c == '"' || c == '\'').to_string())
            .collect();
        let Some(start) = words.iter().position(|w| w == "--install") else {
            continue;
        };
        if !words.iter().any(|w| w.ends_with("update-alternatives")) {
            continue;
        }
        let mut i = start;
        while i + 3 < words.len() {
            let flag = &words[i];
            if flag == "--install" || flag == "--slave" {
                let (link, path) = (&words[i + 1], &words[i + 3]);
                if link.starts_with('/') && path.starts_with('/') && !link.contains('$') && !path.contains('$') {
                    out.push((link.clone(), path.clone()));
                }
                i += if flag == "--install" { 5 } else { 4 };
            } else {
                i += 1;
            }
        }
    }
    out
}

/// A link at `link` (a path as the running system sees it) to `path`,
/// where nothing is yet.
pub fn alternative(layout: &Layout, link: &str, path: &str) -> Option<PathBuf> {
    let at = layout.place(Path::new(link))?;
    if fs::symlink_metadata(&at).is_ok() {
        return None;
    }
    let _ = fs::create_dir_all(at.parent()?);
    symlink(path, &at).ok()?;
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternatives_are_read_from_a_script() {
        let script = "#!/bin/sh\nset -e\nupdate-alternatives --install /usr/bin/cc cc /usr/bin/gcc 20 \\\n  --slave /usr/share/man/man1/cc.1.gz cc.1.gz /usr/share/man/man1/gcc.1.gz\nupdate-alternatives --install \"$X\" y z 1\n";
        assert_eq!(
            alternatives(script),
            [
                ("/usr/bin/cc".to_string(), "/usr/bin/gcc".to_string()),
                ("/usr/share/man/man1/cc.1.gz".to_string(), "/usr/share/man/man1/gcc.1.gz".to_string())
            ]
        );
    }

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
}
