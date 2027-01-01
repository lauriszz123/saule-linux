//! The newest version, straight after installing: what the stick has is on
//! the disk and starts already, and where there is a network the version
//! released since takes its place, as an update of the installed system
//! would (`update.rs`: the same file, checked the same way), with the
//! graphics files of this computer's chips.
//!
//! None of it is needed: without a network, with a server that doesn't
//! answer, or told to stop (`SKIP`), the stick's version is what there is,
//! and Software Update offers the newer one later.
//!
//! Asked of the same place and by the same program (`pkg`) as Software
//! Update does (`../system/src/update.rs`).

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::{graphics, update};

const PKG: &str = "/bin/pkg";
const LATEST: &str = "https://api.github.com/repos/lauriszz123/saule-linux/releases/latest";
const FILES: &str = "https://github.com/lauriszz123/saule-linux/releases/download";
/// Another place to ask, for tests: the address of a `release.txt`, with
/// its files beside it.
const FEED: &str = "SAULE_UPDATE_FEED";
/// Made by the installer's window as somebody chooses not to wait.
pub const SKIP: &str = "/run/saule/install-skip";
/// How long a server may say nothing.
const PATIENCE: Duration = Duration::from_secs(45);

/// A release's note, as far as it is of use here.
#[derive(Debug, Default, PartialEq, Eq)]
struct Release {
    version: String,
    file: String,
    sha256: String,
    /// Name, file and SHA-256 of each graphics file.
    graphics: Vec<(String, String, String)>,
}

fn refuse<T>(why: &str) -> io::Result<T> {
    Err(io::Error::other(why))
}

/// A name out of a note: of a file to be asked for and written, so nothing
/// but these.
fn plain(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn parse(text: &str) -> Option<Release> {
    let mut lines = text.lines();
    if lines.next()?.trim() != "SAULE-RELEASE 1" {
        return None;
    }
    let mut release = Release::default();
    for line in lines {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        let value = value.trim();
        match key.trim() {
            "version" => release.version = value.to_string(),
            "file" => release.file = value.to_string(),
            "sha256" => release.sha256 = value.to_lowercase(),
            "graphics" => {
                let words: Vec<&str> = value.split_whitespace().collect();
                if let [name, file, _size, sum] = words.as_slice() {
                    if graphics::named(name) && plain(file) {
                        release.graphics.push((name.to_string(), file.to_string(), sum.to_lowercase()));
                    }
                }
            }
            "notes" => break,
            _ => {}
        }
    }
    let whole = plain(&release.version) && plain(&release.file) && release.sha256.len() == 64;
    whole.then_some(release)
}

/// The tag in GitHub's answer about the newest release: `v` and a version.
fn tag_in(json: &str) -> Option<String> {
    let rest = json.split_once("\"tag_name\"")?.1.trim_start().strip_prefix(':')?;
    let tag = rest.trim_start().strip_prefix('"')?.split('"').next()?;
    let version = tag.strip_prefix('v')?;
    (!version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.')).then(|| tag.to_string())
}

fn skipped() -> bool {
    Path::new(SKIP).exists()
}

/// `pkg get`: a small text.
fn get(url: &str) -> io::Result<String> {
    let mut child = Command::new(PKG)
        .args(["get", url])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut out = child.stdout.take().expect("piped");
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        let read = io::Read::read_to_string(&mut out, &mut text).map(|_| text);
        let _ = tell.send(read);
    });
    let began = Instant::now();
    let answer = loop {
        match told.recv_timeout(Duration::from_millis(250)) {
            Ok(answer) => break answer,
            Err(RecvTimeoutError::Timeout) if began.elapsed() < PATIENCE && !skipped() => {}
            Err(_) => {
                let _ = child.kill();
                break refuse("The update server did not answer.");
            }
        }
    };
    let went = child.wait()?.success();
    if !went {
        return refuse("The update server did not answer.");
    }
    answer
}

/// `pkg download` of `url` into `to`, whose SHA-256 has to be `sum`.
fn download(url: &str, to: &Path, sum: &str, step: &mut dyn FnMut(u64)) -> io::Result<()> {
    let mut child = Command::new(PKG)
        .arg("download")
        .arg(url)
        .arg(to)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let out = BufReader::new(child.stdout.take().expect("piped"));
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            if tell.send(line).is_err() {
                return;
            }
        }
    });
    let mut found = String::new();
    let (mut heard, mut reached) = (Instant::now(), 0);
    let stopped = loop {
        match told.recv_timeout(Duration::from_millis(250)) {
            Ok(line) => {
                if let Some(rest) = line.strip_prefix("progress ") {
                    let mut numbers = rest.split(' ').map(|n| n.parse::<u64>().unwrap_or(0));
                    let (done, total) = (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0));
                    if done > reached {
                        heard = Instant::now();
                        reached = done;
                    }
                    step(done * 100 / total.max(1));
                } else if let Some(rest) = line.strip_prefix("sha256 ") {
                    found = rest.trim().to_lowercase();
                }
            }
            Err(RecvTimeoutError::Disconnected) => break false,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if skipped() || heard.elapsed() > PATIENCE {
            let _ = child.kill();
            break true;
        }
    };
    let went = child.wait()?.success();
    if stopped || !went {
        return refuse("The newest version could not be downloaded.");
    }
    if found != sum {
        return refuse("The newest version did not download correctly.");
    }
    Ok(())
}

/// Put the newest version on the system partition mounted at `target`, and
/// what goes with it on the data partition at `data`, where it is newer
/// than `version`, which is there. The version there is after.
pub fn bring(target: &Path, data: &Path, version: &str) -> io::Result<String> {
    if skipped() {
        return Ok(version.to_string());
    }
    let feed = std::env::var(FEED).ok();
    let (note, beside) = match &feed {
        Some(feed) => {
            let beside = feed.rsplit_once('/').map_or("", |(folder, _)| folder);
            (get(feed)?, beside.to_string())
        }
        None => {
            let Some(tag) = tag_in(&get(LATEST)?) else {
                return refuse("The update server answered with something else.");
            };
            let beside = format!("{FILES}/{tag}");
            (get(&format!("{beside}/release.txt"))?, beside)
        }
    };
    let Some(release) = parse(&note) else {
        return refuse("The update server answered with something else.");
    };
    if !update::older(version, &release.version) {
        return Ok(version.to_string());
    }

    let system = data.join("system");
    let folder = system.join("var/cache/update");
    fs::create_dir_all(&folder)?;
    let file = folder.join(&release.file);
    let mut last = 0;
    let mut say = |at: u64| {
        if at > last {
            last = at;
            crate::target::say(&format!("copied {at}"));
        }
    };
    let brought = download(&format!("{beside}/{}", release.file), &file, &release.sha256, &mut say)
        .and_then(|()| update::apply_to(&file, target, version, &system.join("var/cache/pkg/incoming")));
    let _ = fs::remove_file(&file);
    let brought = brought?;

    // Its graphics files: without them it starts as well, and gets them
    // then (saule-system's graphics.rs).
    for name in graphics::wanted_on(target, &system, &brought) {
        let Some((_, file, sum)) = release.graphics.iter().find(|(each, _, _)| *each == name) else {
            continue;
        };
        let at = folder.join(file);
        let done = download(&format!("{beside}/{file}"), &at, sum, &mut |_| ())
            .and_then(|()| graphics::apply_to(&at, target, &system.join(graphics::KEPT)));
        let _ = fs::remove_file(&at);
        if let Err(error) = done {
            crate::target::say(&format!("graphics {name}: {error}"));
        }
    }
    File::open(&folder)?.sync_all()?;
    Ok(brought)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: &str = "SAULE-RELEASE 1\nversion 2027.1.2\nfile saule-linux-2027.1.2.update\nsize 5\nsha256 41DD7CF61FBC293DBC19E3D2522F3715D4AFB673A101974C1784DCCF027AE655\ngraphics amd a.graphics 46 2CAB\ngraphics ../x b 1 2\nnotes\nversion 9\n";

    #[test]
    fn a_note_is_read_and_one_that_names_other_places_is_not() {
        let release = parse(NOTE).unwrap();
        assert_eq!(release.version, "2027.1.2");
        assert_eq!(release.graphics, vec![("amd".into(), "a.graphics".into(), "2cab".into())]);
        assert_eq!(parse(&NOTE.replace("file saule", "file ../saule")), None);
        assert_eq!(parse("<html>"), None);
    }

    #[test]
    fn a_tag_is_a_version() {
        assert_eq!(tag_in(r#"{"tag_name": "v2027.1.2","x":1}"#).as_deref(), Some("v2027.1.2"));
        assert_eq!(tag_in(r#"{"tag_name":"v1/../2"}"#), None);
        assert_eq!(tag_in(r#"{"message":"rate limit"}"#), None);
    }
}
