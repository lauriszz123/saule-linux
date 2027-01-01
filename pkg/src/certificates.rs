//! The certificates HTTPS is checked against, gathered where programs look
//! for them. Ubuntu's `ca-certificates` has a file for each authority, and
//! an install script, which pkg does not run, that puts them together;
//! without it curl, git, Python and the rest trust nobody.
//!
//! Java has a store of its own, which `ca-certificates-java` fills by
//! running a Java program. It is written here directly, in Java's own first
//! format (JKS, which every Java reads): no Java needs to run, or to be
//! installed in any order.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha1::{Digest, Sha1};

use crate::after::Touched;
use crate::layout::Layout;

/// Java's store is not a secret and neither is its password: this one is
/// the one every Java's own store has.
const PASSWORD: &str = "changeit";

/// Gather them again where the authorities changed, or where what is made
/// from them is missing.
pub fn gather(layout: &Layout, touched: &Touched) -> io::Result<()> {
    let authorities = layout.usr.join("share/ca-certificates");
    if !authorities.is_dir() {
        return Ok(());
    }
    let certs = layout.etc.join("ssl/certs");
    let (bundle, java) = (certs.join("ca-certificates.crt"), certs.join("java/cacerts"));
    let changed = touched.under(&authorities);
    let bundle_due = changed || !bundle.exists();
    let java_due = layout.usr.join("share/ca-certificates-java").is_dir() && (changed || !java.exists());
    if !bundle_due && !java_due {
        return Ok(());
    }
    let found = trusted(layout, &authorities);
    if found.is_empty() {
        return Ok(());
    }
    if bundle_due {
        let text: String = found.iter().flat_map(|(_, pem)| [pem.trim_end(), "\n"]).collect();
        write(&bundle, text.as_bytes())?;
        link_each(layout, &certs, &found);
    }
    if java_due {
        write(&java, &java_store(&found))?;
    }
    Ok(())
}

/// Each by itself too, for what looks for one by its name or, with the
/// links OpenSSL's own tool makes of them, by its number (Steam's runtime).
fn link_each(layout: &Layout, certs: &Path, found: &[(String, String)]) {
    for entry in fs::read_dir(certs).into_iter().flatten().flatten() {
        // Those of authorities that are no more.
        if fs::symlink_metadata(entry.path()).is_ok_and(|m| m.is_symlink()) {
            let _ = fs::remove_file(entry.path());
        }
    }
    for (name, _) in found {
        let file = name.rsplit('/').next().unwrap_or(name).trim_end_matches(".crt");
        let own = Path::new("/usr/share/ca-certificates").join(name);
        let local = Path::new("/usr/local/share/ca-certificates").join(name);
        let to = if layout.place(&own).is_some_and(|at| at.exists()) { own } else { local };
        let _ = std::os::unix::fs::symlink(to, certs.join(format!("{file}.pem")));
    }
    if layout.live {
        let quiet = std::process::Stdio::null;
        let _ = std::process::Command::new("openssl").arg("rehash").arg(certs).stdout(quiet()).stderr(quiet()).status();
    }
}

/// The authorities to trust, each the name of its file and what is in it:
/// the package's, but for those `/etc/ca-certificates.conf` turns off (a
/// line that starts with `!`), and what was added in `/usr/local`.
fn trusted(layout: &Layout, authorities: &Path) -> Vec<(String, String)> {
    let conf = fs::read_to_string(layout.etc.join("ca-certificates.conf")).unwrap_or_default();
    let off: Vec<&str> = conf.lines().filter_map(|line| line.trim().strip_prefix('!')).collect();
    let mut found = Vec::new();
    for (folder, own) in [(authorities.to_path_buf(), true), (layout.usr.join("local/share/ca-certificates"), false)] {
        let mut files = Vec::new();
        collect(&folder, &mut files);
        files.sort();
        for file in files {
            let name = file.strip_prefix(&folder).unwrap_or(&file).to_string_lossy().into_owned();
            if own && off.contains(&name.as_str()) {
                continue;
            }
            if let Ok(pem) = fs::read_to_string(&file) {
                found.push((name, pem));
            }
        }
    }
    found
}

fn collect(folder: &Path, into: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, into);
        } else if path.extension().is_some_and(|kind| kind == "crt") {
            into.push(path);
        }
    }
}

/// Put in its place whole: a program reading it meanwhile has the one
/// before.
fn write(at: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = at.parent() {
        fs::create_dir_all(folder)?;
    }
    let part = at.with_extension("new");
    fs::write(&part, bytes)?;
    fs::rename(&part, at)
}

/// A JKS store of certificates: a head, each with its name, and a digest of
/// it all with the password, by which Java tells that it is whole.
fn java_store(found: &[(String, String)]) -> Vec<u8> {
    let certificates: Vec<(String, Vec<u8>)> = found
        .iter()
        .flat_map(|(name, pem)| {
            let name = name.rsplit('/').next().unwrap_or(name).trim_end_matches(".crt").to_lowercase();
            ders(pem).into_iter().enumerate().map(move |(i, der)| {
                (if i == 0 { format!("debian:{name}.pem") } else { format!("debian:{name}.pem-{i}") }, der)
            })
        })
        .collect();
    let mut out = Vec::new();
    out.extend(0xFEED_FEED_u32.to_be_bytes());
    out.extend(2u32.to_be_bytes());
    out.extend((certificates.len() as u32).to_be_bytes());
    let text = |out: &mut Vec<u8>, text: &str| {
        // Java's own UTF: the same for all but NUL and what is beyond the
        // basic plane, which no name here has.
        out.extend((text.len() as u16).to_be_bytes());
        out.extend(text.as_bytes());
    };
    for (name, der) in &certificates {
        out.extend(2u32.to_be_bytes());
        text(&mut out, name);
        // When it was put in: not said, so that the same authorities make
        // the same file.
        out.extend(0u64.to_be_bytes());
        text(&mut out, "X.509");
        out.extend((der.len() as u32).to_be_bytes());
        out.extend(der);
    }
    let mut digest = Sha1::new();
    for unit in PASSWORD.encode_utf16() {
        digest.update(unit.to_be_bytes());
    }
    digest.update(b"Mighty Aphrodite");
    digest.update(&out);
    out.extend(digest.finalize());
    out
}

/// The certificates in a PEM file, as bytes.
fn ders(pem: &str) -> Vec<Vec<u8>> {
    pem.split("-----BEGIN CERTIFICATE-----")
        .skip(1)
        .filter_map(|rest| rest.split("-----END").next())
        .filter_map(base64)
        .collect()
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut held, mut bits) = (0u32, 0);
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=') {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        held = held << 6 | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((held >> bits) as u8);
            held &= (1 << bits) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "-----BEGIN CERTIFICATE-----\nAQID\nBAU=\n-----END CERTIFICATE-----\n";

    #[test]
    fn they_are_gathered_for_programs_and_for_java() {
        let root = std::env::temp_dir().join(format!("pkg-certificates-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let layout = Layout::into(&root);
        let folder = root.join("usr/share/ca-certificates/mozilla");
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(root.join("etc")).unwrap();
        fs::write(folder.join("One.crt"), ONE).unwrap();
        fs::write(folder.join("Off.crt"), ONE.replace("AQID", "AAAA")).unwrap();
        fs::write(root.join("etc/ca-certificates.conf"), "mozilla/One.crt\n!mozilla/Off.crt\n").unwrap();
        gather(&layout, &Touched::default()).unwrap();
        let (bundle, java) = (root.join("etc/ssl/certs/ca-certificates.crt"), root.join("etc/ssl/certs/java/cacerts"));
        assert_eq!(fs::read_to_string(&bundle).unwrap(), ONE);
        assert!(!java.exists(), "no Java is here");
        assert_eq!(fs::read_link(root.join("etc/ssl/certs/One.pem")).unwrap(), Path::new("/usr/share/ca-certificates/mozilla/One.crt"));

        // Java comes, and is given its own; its digest is right.
        fs::create_dir_all(root.join("usr/share/ca-certificates-java")).unwrap();
        gather(&layout, &Touched::default()).unwrap();
        let store = fs::read(&java).unwrap();
        assert_eq!(store[..12], [0xFE, 0xED, 0xFE, 0xED, 0, 0, 0, 2, 0, 0, 0, 1]);
        assert!(store.windows(5).any(|w| w == [1, 2, 3, 4, 5]));
        assert!(store.windows(14).any(|w| w == b"debian:one.pem"));

        // An authority goes with an update: gone from both.
        fs::write(folder.join("Two.crt"), ONE.replace("AQID", "BBBB")).unwrap();
        let mut touched = Touched::default();
        gather(&layout, &touched).unwrap();
        assert!(!fs::read_to_string(&bundle).unwrap().contains("BBBB"), "nothing said it changed");
        touched.add(&[folder.join("Two.crt")]);
        gather(&layout, &touched).unwrap();
        assert!(fs::read_to_string(&bundle).unwrap().contains("BBBB"));
        assert_eq!(fs::read(&java).unwrap()[11], 2);
        let _ = fs::remove_dir_all(&root);
    }
}
