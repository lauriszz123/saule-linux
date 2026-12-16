//! Fetching from Ubuntu's archive, over HTTPS (whose certificates are
//! checked against the roots built in), and checking what came.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

pub const ARCHIVE: &str = "https://archive.ubuntu.com/ubuntu";

/// What asks: given up on where no connection is made in 20 s, or nothing
/// comes for a minute (a stalled connection), so an app waiting on `pkg
/// get` hears of it; never on a large download that is still coming.
fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(20))
        .timeout_read(std::time::Duration::from_secs(60))
        .user_agent("Saule-Linux")
        .build()
}

pub fn get(url: &str) -> io::Result<Vec<u8>> {
    let response = agent()
        .get(url)
        .call()
        .map_err(|e| io::Error::other(format!("{url}: {e}")))?;
    let mut out = Vec::new();
    response.into_reader().read_to_end(&mut out)?;
    Ok(out)
}

/// `url` written to the file `to` as it comes, never held whole (a game's
/// data is more than a tablet's memory): its SHA-256, worked out on the
/// way. Written beside it first, and put in its place only when whole.
pub fn get_to(url: &str, to: &Path, on: &mut dyn FnMut(u64, u64)) -> io::Result<String> {
    let response = agent()
        .get(url)
        .call()
        .map_err(|e| io::Error::other(format!("{url}: {e}")))?;
    let total: u64 = response.header("Content-Length").and_then(|n| n.parse().ok()).unwrap_or(0);
    let mut reader = response.into_reader();
    let part = to.with_file_name(format!("{}.part", to.file_name().unwrap_or_default().to_string_lossy()));
    let mut out = io::BufWriter::new(fs::File::create(&part)?);
    let mut hash = Sha256::new();
    let mut piece = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = match reader.read(&mut piece) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                drop(out);
                let _ = fs::remove_file(&part);
                return Err(e);
            }
        };
        hash.update(&piece[..n]);
        out.write_all(&piece[..n])?;
        done += n as u64;
        on(done, total);
    }
    out.flush()?;
    drop(out);
    fs::rename(&part, to)?;
    Ok(hex(&hash.finalize()))
}

/// The SHA-256 of the file at `path`, read a piece at a time.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut piece = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut piece)?;
        if n == 0 {
            break;
        }
        hash.update(&piece[..n]);
    }
    Ok(hex(&hash.finalize()))
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
