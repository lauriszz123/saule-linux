//! Files given to a Flathub app that may not read where they are.
//!
//! Such an app sees only the folders it was allowed. A file let go on it,
//! or pasted, came as a path it could not open, and nothing happened.
//! Flatpak's document portal is there for that: a file put in it has a path
//! the app can read, for that app alone. What the app may read already
//! keeps its own path (`AS_NEEDED`).
//!
//! An app may ask what is carried over it before it is let go. It hears the
//! paths then, as any app does, and may open them only once they are let go
//! (`Given::let_go`): a file carried across a window on its way elsewhere
//! stays closed to it.
//!
//! What goes straight from one Wayland app to another does not come by
//! here: there the app it comes from does the same itself.

use std::fs::File;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::body::{array, number, strings, Body};
use crate::media::{Bus, Value};

const PORTAL: &str = "org.freedesktop.portal.Documents";
const PATH: &str = "/org/freedesktop/portal/documents";

/// Where an app in Flatpak's sandbox has its documents.
const SEEN_AT: &str = "/run/flatpak/doc";

/// `AddFull`'s flags: one the portal has already is that one again; only
/// what the app may not read; folders.
const REUSE: u32 = 1;
const AS_NEEDED: u32 = 4;
const FOLDERS: u32 = 8;

/// How many files go in one message: each is an open descriptor.
const AT_ONCE: usize = 16;

const MAY: [&str; 2] = ["read", "write"];

/// The files of one drag, or one copy, and what was put in the portal.
#[derive(Default)]
pub struct Given {
    let_go: bool,
    documents: Vec<(String, String)>,
}

/// It, shared with the thread that asks the portal.
pub type Share = Arc<Mutex<Given>>;

impl Given {
    /// What is pasted: the app may open it at once.
    pub fn pasted() -> Share {
        Arc::new(Mutex::new(Given { let_go: true, documents: Vec::new() }))
    }
}

/// It is let go of: the app that was told of it may open it, before it
/// hears so.
pub fn let_go(share: &Share) {
    let Ok(mut given) = share.lock() else {
        return;
    };
    given.let_go = true;
    if given.documents.is_empty() {
        return;
    }
    let Ok(mut bus) = Bus::with_files() else {
        return;
    };
    for (app, document) in std::mem::take(&mut given.documents) {
        let with = Body::default().string(&document).string(&app).strings(MAY);
        let _ = bus.call_with(PORTAL, PATH, PORTAL, "GrantPermissions", &with, &[]);
    }
}

/// `paths` as `app` may open them, written to `to` as `written` has them: in
/// a thread, as the portal may only be starting.
pub fn give(share: &Share, app: String, paths: Vec<String>, written: fn(&[String]) -> String, to: OwnedFd) {
    let share = share.clone();
    crate::clipboard::given(to, move |to| {
        use std::io::Write;
        let paths = seen_by(&share, &app, paths);
        to.write_all(written(&paths).as_bytes())
    });
}

/// `paths` where `app` sees them: as they are, where the portal is not there.
fn seen_by(share: &Share, app: &str, paths: Vec<String>) -> Vec<String> {
    let Ok(mut given) = share.lock() else {
        return paths;
    };
    let added = Bus::with_files().and_then(|mut bus| add(&mut bus, app, &paths, given.let_go));
    match added {
        Ok(documents) => {
            let seen = paths.iter().zip(&documents).map(|(path, document)| seen_at(path, document)).collect();
            if !given.let_go {
                let new = documents.into_iter().filter(|document| !document.is_empty());
                given.documents.extend(new.map(|document| (app.to_string(), document)));
            }
            seen
        }
        Err(e) => {
            eprintln!("saule-wayland: {app} is given files as they are: {e}");
            paths
        }
    }
}

/// Where a file is for an app, by its number in the portal: "" where the app
/// reads it as it is.
fn seen_at(path: &str, document: &str) -> String {
    match Path::new(path).file_name().filter(|_| !document.is_empty()) {
        Some(name) => format!("{SEEN_AT}/{document}/{}", name.to_string_lossy()),
        None => path.to_string(),
    }
}

/// The numbers the portal gives `paths`, "" for one it does not take in.
fn add(bus: &mut Bus, app: &str, paths: &[String], open: bool) -> Result<Vec<String>, String> {
    let mut documents = vec![String::new(); paths.len()];
    let look = |path: &String| File::options().read(true).custom_flags(libc::O_PATH).open(path).ok();
    let files: Vec<(usize, File)> = paths.iter().enumerate().filter_map(|(i, path)| Some((i, look(path)?))).collect();
    let (folders, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|(i, _)| Path::new(&paths[*i]).is_dir());
    for (some, kind) in [(files, 0), (folders, FOLDERS)] {
        for part in some.chunks(AT_ONCE) {
            let descriptors: Vec<i32> = part.iter().map(|(_, file)| file.as_raw_fd()).collect();
            let may: &[&str] = if open { &MAY } else { &[] };
            let with = Body::default()
                .with("ah", |out| array(out, 4, |out| (0..part.len()).for_each(|i| number(out, i as u32))))
                .number(REUSE | AS_NEEDED | kind)
                .string(app)
                .with("as", |out| strings(out, may.iter().copied()));
            let answer = bus.call_with(PORTAL, PATH, PORTAL, "AddFull", &with, &descriptors)?;
            let Some(Value::List(numbers)) = answer.first() else {
                return Err("an answer not understood".into());
            };
            for ((i, _), number) in part.iter().zip(numbers) {
                documents[*i] = number.str().unwrap_or("").to_string();
            }
        }
    }
    Ok(documents)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_is_seen_by_its_number_and_name() {
        assert_eq!(seen_at("/home/ada/A b.txt", "1f2e"), "/run/flatpak/doc/1f2e/A b.txt");
        assert_eq!(seen_at("/home/ada/Music/", "3c"), "/run/flatpak/doc/3c/Music");
        assert_eq!(seen_at("/home/ada/A b.txt", ""), "/home/ada/A b.txt");
    }
}
