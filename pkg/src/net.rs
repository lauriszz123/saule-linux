//! Fetching from Ubuntu's archive, over HTTPS (whose certificates are
//! checked against the roots built in), and checking what came.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use sha2::{Digest, Sha256};

pub const ARCHIVE: &str = "https://archive.ubuntu.com/ubuntu";

/// How many times a file is asked for, where the connection is lost.
const TRIES: u32 = 4;

/// What asks, one for the whole run: a server's connection is kept and
/// used for the next file, hundreds of them for a large app. Given up on where no connection is made in 20 s, or nothing
/// comes for a minute (a stalled connection), so an app waiting on `pkg
/// get` hears of it; never on a large download that is still coming.
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(60))
            .user_agent("Saule-Linux")
            .build()
    })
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

/// The first `bytes` of `url`, or all of it where it is shorter.
pub fn start_of(url: &str, bytes: u64) -> io::Result<Vec<u8>> {
    let mut tries = 1;
    loop {
        let got = agent().get(url).set("Range", &format!("bytes=0-{}", bytes - 1)).call();
        let refused = matches!(&got, Err(ureq::Error::Status(code, _)) if *code < 500 && *code != 429);
        let read = got.map_err(|e| io::Error::other(format!("{url}: {e}"))).and_then(|response| {
            let mut out = Vec::new();
            // A server that knows no ranges sends the whole.
            response.into_reader().take(bytes).read_to_end(&mut out)?;
            Ok(out)
        });
        if read.is_ok() || refused || tries == TRIES {
            return read;
        }
        std::thread::sleep(Duration::from_secs(u64::from(tries)));
        tries += 1;
    }
}

/// `url` written to the file `to` as it comes, never held whole (a game's
/// data is more than a tablet's memory): its SHA-256, worked out on the
/// way. Written beside it first, and put in its place only when whole.
/// Where the connection is refused, lost or stalls, it is asked for again:
/// one of a large app's hundreds of files must not stop all of them.
pub fn get_to(url: &str, to: &Path, on: &mut dyn FnMut(u64, u64)) -> io::Result<String> {
    let mut tries = 1;
    loop {
        match try_to(url, to, on) {
            Err(Failed::Lost(_)) if tries < TRIES => {
                std::thread::sleep(Duration::from_secs(u64::from(tries)));
                tries += 1;
            }
            Err(Failed::Lost(e) | Failed::Refused(e)) => return Err(e),
            Ok(hash) => return Ok(hash),
        }
    }
}

/// Why a file did not come.
enum Failed {
    /// The connection, or the server for the moment: worth asking again.
    Lost(io::Error),
    /// There is no such file, or it can't be written here.
    Refused(io::Error),
}

fn try_to(url: &str, to: &Path, on: &mut dyn FnMut(u64, u64)) -> Result<String, Failed> {
    let response = agent().get(url).call().map_err(|e| {
        let said = io::Error::other(format!("{url}: {e}"));
        match e {
            ureq::Error::Status(code, _) if code < 500 && code != 429 => Failed::Refused(said),
            _ => Failed::Lost(said),
        }
    })?;
    let total: u64 = response.header("Content-Length").and_then(|n| n.parse().ok()).unwrap_or(0);
    let mut reader = response.into_reader();
    let part = to.with_file_name(format!("{}.part", to.file_name().unwrap_or_default().to_string_lossy()));
    let done = write_all(&mut reader, &part, total, on);
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    let hash = done?;
    fs::rename(&part, to).map_err(Failed::Refused)?;
    Ok(hash)
}

/// What `reader` gives, `total` bytes where that is known, into `part`: its
/// SHA-256.
fn write_all(reader: &mut dyn Read, part: &Path, total: u64, on: &mut dyn FnMut(u64, u64)) -> Result<String, Failed> {
    let mut out = io::BufWriter::new(fs::File::create(part).map_err(Failed::Refused)?);
    let mut hash = Sha256::new();
    let mut piece = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = reader.read(&mut piece).map_err(Failed::Lost)?;
        if n == 0 {
            break;
        }
        hash.update(&piece[..n]);
        out.write_all(&piece[..n]).map_err(Failed::Refused)?;
        done += n as u64;
        on(done, total);
    }
    if done < total {
        return Err(Failed::Lost(io::Error::other(format!("only {done} of {total} bytes came"))));
    }
    out.flush().map_err(Failed::Refused)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// A server whose connections each do the next of `acts`: what it
    /// answers with, "" hanging up at once. Its address, and how many
    /// connections there were.
    fn server(acts: Vec<&'static str>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("http://{}/file", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let seen = count.clone();
        std::thread::spawn(move || {
            for act in acts {
                let (mut stream, _) = listener.accept().unwrap();
                seen.fetch_add(1, Ordering::SeqCst);
                if !act.is_empty() {
                    let _ = stream.read(&mut [0u8; 2048]);
                    let _ = stream.write_all(act.as_bytes());
                }
            }
        });
        (at, count)
    }

    fn file(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("pkg-net-{}-{name}", std::process::id()))
    }

    #[test]
    fn a_file_is_asked_for_again_where_the_connection_is_lost() {
        let whole = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello";
        let half = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhe";
        let (url, count) = server(vec!["", half, whole]);
        let to = file("again");
        let hash = get_to(&url, &to, &mut |_, _| {}).unwrap();
        assert_eq!(hash, sha256(b"hello"));
        assert_eq!(fs::read(&to).unwrap(), b"hello");
        assert_eq!(count.load(Ordering::SeqCst), 3);
        let _ = fs::remove_file(to);
    }

    #[test]
    fn a_file_s_start_is_had_from_a_server_that_sends_all_of_it() {
        let whole = "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello";
        let (url, _) = server(vec!["", whole]);
        assert_eq!(start_of(&url, 2).unwrap(), b"he");
    }

    #[test]
    fn a_file_that_is_not_there_is_asked_for_once() {
        let none = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let (url, count) = server(vec![none, none]);
        let to = file("none");
        assert!(get_to(&url, &to, &mut |_, _| {}).is_err());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(!to.exists());
    }
}
