//! What each app may do: the answers to the questions it was asked about
//! once, kept.
//!
//! An app is known by its control group (init's `apart.rs`): `linux.slack`,
//! `home.game`, `saule.screenshot`. Only the window manager can ask for an
//! answer to be kept, and only root can read or write where it is, so no
//! app answers for itself or for another.
//!
//! The requests, tabs between the parts:
//!
//!   permission set APP\tWHAT\tyes|no   the answer given
//!   permission ask APP\tWHAT           none any more: it is asked again
//!   permission forget APP              all of an app's (one that is removed)
//!
//! `WHAT` is one of [`THINGS`], or [`PASSWORDS`]. How they stand, in
//! `permissions` (the session's to read) and kept in [`KEPT`], a line an
//! answer:
//!
//!   APP\tWHAT\tyes|no
//!
//! An app with no line for a thing was never asked about it. Started from
//! the stick, with no data disk, they last until the computer is off.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::files;

const KEPT: &str = "/data/account/permissions";

/// What an app may be allowed: the microphone, pictures of the screen, the
/// camera, and to control the computer (a game controller that works as its
/// keyboard and mouse, as Steam's).
const THINGS: [&str; 4] = ["microphone", "screen", "camera", "control"];

/// Passwords from before each was kept for one app alone. Which of them an
/// app has is kept beside them (`../../wayland/src/old_secrets.rs`): here is
/// only that it was refused one, until it may ask again. Never a yes, which
/// is for one password and no leave for others.
const PASSWORDS: &str = "passwords";

/// More answers than this are no person's.
const MOST: usize = 4000;
const LONGEST: usize = 200;

type Answers = BTreeMap<(String, String), bool>;

struct Permissions {
    file: PathBuf,
    answers: Answers,
}

static HELD: Mutex<Option<Permissions>> = Mutex::new(None);

pub fn start() {
    with(|_| false);
}

/// Act on a request: what follows `permission`.
pub fn ask(rest: &str) {
    if !with(|held| held.act(rest)) {
        eprintln!("saule-system: unknown permission request `{rest}`");
    }
}

/// App `entry` was removed (its desktop entry's name): one installed later
/// under the same name is asked about again.
pub fn removed(entry: &str) {
    let plain = |c: char| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' };
    let name: String = entry.chars().take(160).map(plain).collect();
    if !name.is_empty() {
        with(|held| held.act(&format!("forget linux.{name}")));
    }
}

/// Run `f` on the answers, and say how they stand after.
fn with(f: impl FnOnce(&mut Permissions) -> bool) -> bool {
    let mut held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
    let held = held.get_or_insert_with(|| Permissions::read(Path::new(KEPT)));
    let done = f(held);
    files::say_to_session("permissions", &held.lines());
    done
}

/// Whether `app` is an app's id, as init makes them.
fn is_app(app: &str) -> bool {
    let name = ["linux.", "home.", "saule."].iter().find_map(|kind| app.strip_prefix(kind));
    app.len() <= LONGEST
        && name.is_some_and(|name| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)))
}

impl Permissions {
    fn read(file: &Path) -> Permissions {
        let text = fs::read_to_string(file).unwrap_or_default();
        Permissions { file: file.to_path_buf(), answers: text.lines().take(MOST).filter_map(answer).collect() }
    }

    fn act(&mut self, request: &str) -> bool {
        let (word, rest) = request.split_once(' ').unwrap_or((request, ""));
        let before = self.answers.clone();
        match word {
            "set" => {
                let Some((key, yes)) = answer(rest) else {
                    return false;
                };
                if self.answers.len() >= MOST && !self.answers.contains_key(&key) {
                    return false;
                }
                self.answers.insert(key, yes);
            }
            "ask" => {
                let Some((app, thing)) = rest.split_once('\t') else {
                    return false;
                };
                self.answers.remove(&(app.to_string(), thing.to_string()));
            }
            "forget" if is_app(rest) => self.answers.retain(|(app, _), _| app != rest),
            _ => return false,
        }
        if self.answers != before {
            if let Err(error) = self.keep() {
                eprintln!("saule-system: an app's permission is not kept: {error}");
            }
        }
        true
    }

    fn lines(&self) -> Vec<String> {
        let word = |yes: bool| if yes { "yes" } else { "no" };
        self.answers.iter().map(|((app, thing), yes)| format!("{app}\t{thing}\t{}", word(*yes))).collect()
    }

    /// Written beside and renamed over, and on the disk before that: what
    /// was refused is not allowed again by a power cut. Nowhere to keep them
    /// (the stick) is no fault.
    fn keep(&self) -> std::io::Result<()> {
        if !self.file.parent().is_some_and(Path::is_dir) {
            return Ok(());
        }
        let part = self.file.with_extension("part");
        let mut file = fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&part)?;
        for line in self.lines() {
            writeln!(file, "{line}")?;
        }
        file.sync_all()?;
        fs::rename(&part, &self.file)
    }
}

/// An answer's line read: none for one that is not whole.
fn answer(line: &str) -> Option<((String, String), bool)> {
    let fields: Vec<&str> = line.split('\t').collect();
    let [app, thing, said] = fields[..] else {
        return None;
    };
    let yes = match said {
        "yes" => true,
        "no" => false,
        _ => return None,
    };
    let known = THINGS.contains(&thing) || (thing == PASSWORDS && !yes);
    (is_app(app) && known).then(|| ((app.to_string(), thing.to_string()), yes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn kept(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("saule-permissions-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder.join("permissions")
    }

    #[test]
    fn an_answer_is_kept_changed_and_asked_again() {
        let file = kept("answer");
        let mut held = Permissions::read(&file);
        assert!(held.lines().is_empty());
        assert!(held.act("set linux.slack\tmicrophone\tyes"));
        assert!(held.act("set linux.slack\tcamera\tno"));
        assert!(held.act("set saule.screenshot\tscreen\tyes"));
        let all = ["linux.slack\tcamera\tno", "linux.slack\tmicrophone\tyes", "saule.screenshot\tscreen\tyes"];
        assert_eq!(held.lines(), all);
        // The next start of the computer.
        let mut held = Permissions::read(&file);
        assert_eq!(held.lines(), all);
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600, "root's alone");
        assert!(held.act("set linux.slack\tmicrophone\tno"));
        assert!(held.act("ask linux.slack\tcamera"));
        assert_eq!(Permissions::read(&file).lines(), ["linux.slack\tmicrophone\tno", "saule.screenshot\tscreen\tyes"]);
        // Removed, with a name another's begins with.
        assert!(held.act("set linux.slack-beta\tmicrophone\tyes"));
        assert!(held.act("forget linux.slack"));
        assert_eq!(Permissions::read(&file).lines(), ["linux.slack-beta\tmicrophone\tyes", "saule.screenshot\tscreen\tyes"]);
        let _ = fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn only_a_refusal_is_kept_of_old_passwords() {
        let file = kept("passwords");
        let mut held = Permissions::read(&file);
        assert!(!held.act("set linux.mail\tpasswords\tyes"));
        assert!(held.act("set linux.mail\tpasswords\tno"));
        assert!(held.act("set linux.git\tpasswords\tno"));
        assert!(held.act("ask linux.mail\tpasswords"));
        assert_eq!(Permissions::read(&file).lines(), ["linux.git\tpasswords\tno"]);
        // Removed and installed again, it may ask.
        assert!(held.act("forget linux.git"));
        assert!(Permissions::read(&file).lines().is_empty());
        let _ = fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn what_is_no_answer_is_not_kept() {
        let file = kept("other");
        let mut held = Permissions::read(&file);
        for request in [
            "", "set", "set linux.slack", "set linux.slack\tmicrophone", "set linux.slack\tmicrophone\tmaybe",
            "set linux.slack\tfiles\tyes", "set slack\tcamera\tyes", "set part.bus\tcamera\tyes", "set linux.\tcamera\tyes",
            "set linux.a b\tcamera\tyes", "set linux.a\tcamera\tyes\tx", "allow linux.a\tcamera\tyes", "forget", "forget x", "ask linux.a",
        ] {
            assert!(!held.act(request), "{request}");
        }
        assert!(held.lines().is_empty() && !file.exists());
        // A damaged file: what can be read of it.
        fs::write(&file, "linux.a\tcamera\tyes\nlinux.b\tcam\n\0\n").unwrap();
        assert_eq!(Permissions::read(&file).lines(), ["linux.a\tcamera\tyes"]);
        let _ = fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn with_no_data_disk_they_last_while_it_runs() {
        let mut held = Permissions::read(Path::new("/nowhere/at/all/permissions"));
        assert!(held.act("set linux.slack\tcamera\tyes"));
        assert_eq!(held.lines(), ["linux.slack\tcamera\tyes"]);
    }
}
