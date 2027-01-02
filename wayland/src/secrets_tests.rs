//! `secrets.rs`: what libsecret and Chromium ask, one after the other.

use super::*;

pub fn text(s: &str) -> Value {
    Value::Str(s.into())
}

pub fn pairs_of(pairs: &[(&str, &str)]) -> Value {
    Value::Dict(pairs.iter().map(|(name, value)| (text(name), text(value))).collect())
}

pub fn secret(of: &str) -> Value {
    let bytes = of.bytes().map(|b| Value::Int(b.into())).collect();
    Value::List(vec![text(SESSION), Value::List(vec![]), Value::List(bytes), text("text/plain")])
}

fn item(label: &str, attributes: &[(&str, &str)]) -> Value {
    Value::Dict(vec![
        (text("org.freedesktop.Secret.Item.Label"), text(label)),
        (text("org.freedesktop.Secret.Item.Attributes"), pairs_of(attributes)),
    ])
}

fn ring(name: &str) -> (PathBuf, Keyring) {
    let folder = std::env::temp_dir().join(format!("saule-secrets-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let file = folder.join("keyrings/saule.keys");
    (folder, Keyring::new(Place::File(file)))
}

const APP: &str = "linux.claude";
pub const SERVICE: &str = "org.freedesktop.Secret.Service";
pub const COLLECTION: &str = "org.freedesktop.Secret.Collection";
pub const ITEM: &str = "org.freedesktop.Secret.Item";

#[test]
fn a_password_is_kept_found_and_there_after_a_restart() {
    use std::os::unix::fs::PermissionsExt;
    let (folder, mut ring) = ring("kept");
    // A locked session is asked for first, and refused as libsecret and
    // Chromium expect: they then ask for a plain one.
    let way = |way: &str| [text(way), text("")];
    assert_eq!(ring.called(APP, ROOT, SERVICE, "OpenSession", &way("dh-ietf1024-sha256-aes128-cbc-pkcs7"), 1), Err(NOT_SUPPORTED));
    let opened = ring.called(APP, ROOT, SERVICE, "OpenSession", &way("plain"), 1).unwrap();
    assert_eq!(opened.signature, "vo");
    assert!(!folder.exists(), "nothing is written before something is kept");

    let app = [("application", "claude"), ("xdg:schema", "chrome_libsecret_os_crypt_password_v2")];
    let made = ring.called(APP, "/org/freedesktop/secrets/aliases/default", COLLECTION, "CreateItem", &[item("Claude\tkey", &app), secret("one"), Value::Bool(true)], 5).unwrap();
    assert_eq!(made, Body::default().path(&format!("{LOGIN}/1")).path(NONE));
    // Kept again: the same item, with the new secret.
    ring.called(APP, LOGIN, COLLECTION, "CreateItem", &[item("Claude\tkey", &app), secret("two\n"), Value::Bool(true)], 6).unwrap();
    ring.called(APP, LOGIN, COLLECTION, "CreateItem", &[item("Other", &[("application", "slack")]), secret("x"), Value::Bool(true)], 7).unwrap();

    let file = folder.join("keyrings/saule.keys");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let mut ring = Keyring::new(Place::File(file));
    let found = ring.called(APP, ROOT, SERVICE, "SearchItems", &[pairs_of(&[("application", "claude")])], 8).unwrap();
    let path = format!("{LOGIN}/1");
    assert_eq!(found, Body::default().paths([path.as_str()]).paths([]));
    let kept = &ring.items()[0];
    assert_eq!((kept.label.as_str(), kept.secret.as_slice(), kept.created, kept.changed), ("Claude\tkey", &b"two\n"[..], 5, 6));
    let given = ring.called(APP, &path, ITEM, "GetSecret", &[text(SESSION)], 8).unwrap();
    assert_eq!(given.signature, "(oayays)");
    assert!(given.bytes.windows(4).any(|w| w == b"two\n"));

    ring.called(APP, &path, ITEM, "Delete", &[], 9).unwrap();
    assert_eq!(ring.called(APP, &path, ITEM, "GetSecret", &[text(SESSION)], 9), Err(GONE));
    assert_eq!(std::fs::read_to_string(folder.join("keyrings/saule.keys")).unwrap().lines().count(), 1);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn what_is_for_the_session_is_not_written() {
    let (folder, mut ring) = ring("passing");
    let made = ring.called(APP, PASSING, COLLECTION, "CreateItem", &[item("x", &[]), secret("y"), Value::Bool(false)], 1).unwrap();
    assert_eq!(made, Body::default().path(&format!("{PASSING}/1")).path(NONE));
    assert!(!folder.exists());
    assert_eq!(ring.found(APP, &[], Some(false)), Vec::<String>::new());
    assert_eq!(ring.found(APP, &[], None).len(), 1);
}

#[test]
fn it_says_it_is_open() {
    let (_, mut ring) = ring("open");
    let locked = ring.called(APP, LOGIN, PROPERTIES, "Get", &[text(COLLECTION), text("Locked")], 1).unwrap();
    assert_eq!((locked.signature.as_str(), &locked.bytes[..]), ("v", &[1, b'b', 0, 0, 0, 0, 0, 0][..]));
    assert_eq!(ring.called(APP, ROOT, SERVICE, "ReadAlias", &[text("default")], 1).unwrap(), Body::default().path(LOGIN));
    let all = ring.called(APP, LOGIN, PROPERTIES, "GetAll", &[text(COLLECTION)], 1).unwrap();
    assert_eq!(all.signature, "a{sv}");
    let objects = Value::List(vec![text(LOGIN)]);
    assert_eq!(ring.called(APP, ROOT, SERVICE, "Unlock", &[objects], 1).unwrap(), Body::default().paths([LOGIN]).path(NONE));
    // One that is not there, or another app's, is not said to be open.
    let other = Value::List(vec![text("/org/freedesktop/secrets/collection/login/9")]);
    assert_eq!(ring.called(APP, ROOT, SERVICE, "Unlock", &[other], 1).unwrap(), Body::default().paths([]).path(NONE));
    assert_eq!(ring.called(APP, "/org/freedesktop/secrets/collection/login/9", ITEM, "Delete", &[], 1), Err(GONE));
}

/// What an item's secret is, asked as `who`.
fn secret_for(ring: &mut Keyring, who: &str, attributes: &[(&str, &str)]) -> Option<Vec<u8>> {
    let wanted: Vec<(String, String)> = attributes.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
    ring.open().unwrap();
    let path = ring.found(who, &wanted, None).pop()?;
    Some(ring.items().iter().find(|item| item.path() == path)?.secret.clone())
}

#[test]
fn an_app_has_its_own_items_and_is_told_of_no_other() {
    let (folder, mut ring) = ring("apart");
    let same = [("service", "mail")];
    for (who, word) in [("linux.a", "of a"), ("linux.b", "of b"), ("home.a", "of the other a")] {
        ring.called(who, LOGIN, COLLECTION, "CreateItem", &[item("Mail", &same), secret(word), Value::Bool(true)], 1).unwrap();
    }
    // Kept by each, none in another's place; and after a restart.
    let mut ring = Keyring::new(Place::File(folder.join("keyrings/saule.keys")));
    assert_eq!(secret_for(&mut ring, "linux.a", &same).unwrap(), b"of a");
    assert_eq!(secret_for(&mut ring, "linux.b", &same).unwrap(), b"of b");
    assert_eq!(secret_for(&mut ring, "home.a", &same).unwrap(), b"of the other a");
    assert_eq!(secret_for(&mut ring, "linux.c", &same), None);
    // By its path, which can be guessed.
    let first = format!("{LOGIN}/1");
    for (iface, member, body) in [
        (ITEM, "GetSecret", vec![text(SESSION)]),
        (ITEM, "Delete", vec![]),
        (ITEM, "SetSecret", vec![secret("x")]),
        (PROPERTIES, "GetAll", vec![text(ITEM)]),
    ] {
        assert_eq!(ring.called("linux.b", &first, iface, member, &body, 2), Err(GONE), "{member}");
    }
    let none = ring.called("linux.b", ROOT, SERVICE, "GetSecrets", &[Value::List(vec![text(&first)]), text(SESSION)], 2).unwrap();
    assert!(!none.bytes.windows(4).any(|w| w == b"of a"));
    let listed = ring.called("linux.c", LOGIN, PROPERTIES, "GetAll", &[text(COLLECTION)], 2).unwrap();
    assert!(!listed.bytes.windows(7).any(|w| w == b"login/1"));
    assert_eq!(secret_for(&mut ring, "linux.a", &same).unwrap(), b"of a");
    let _ = std::fs::remove_dir_all(&folder);
}

const OLD: &str = "1\t5\t6\ttext/plain\tSlack key\t6f6e65\tapplication\tSlack\n\
    2\t5\t6\ttext/plain\tForm\t74776f\txdg:schema\torg.gnome.Epiphany.FormPassword\n\
    3\t5\t6\ttext/plain\tgit\t7468726565\tserver\texample.org\n\
    a damaged line\n";

fn moved(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let folder = std::env::temp_dir().join(format!("saule-secrets-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let (old, new) = (folder.join("old"), folder.join("new"));
    std::fs::write(&old, OLD).unwrap();
    (folder, old, new)
}

fn both(old: &Path, new: &Path) -> Keyring {
    Keyring::new(Place::Both(new.to_path_buf(), old.to_path_buf()))
}

#[test]
fn the_old_file_is_taken_in_and_loses_nothing() {
    let (folder, old, new) = moved("moved");
    let mut ring = both(&old, &new);
    ring.open().unwrap();
    assert!(!old.exists(), "said to be taken");
    assert_eq!(ring.items().len(), 3);
    assert!(ring.items().iter().all(|item| item.owner == UNKNOWN_OWNER));
    let text = std::fs::read_to_string(&new).unwrap();
    assert!(text.starts_with("#2\n") && text.contains("\na damaged line\n"), "{text}");
    // Nobody's until it is known whose.
    assert_eq!(secret_for(&mut ring, "linux.com.slack.Slack", &[("application", "Slack")]), None);
    // Taken in again, as after a power cut: nothing twice.
    std::fs::write(&old, OLD).unwrap();
    both(&old, &new).open().unwrap();
    assert_eq!(std::fs::read_to_string(&new).unwrap(), text);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn what_an_older_version_saved_is_added_and_asked_about() {
    let (folder, old, new) = moved("later");
    let all = vec!["com.slack.Slack".to_string()];
    let slack = [("application", "Slack")];
    let mut ring = both(&old, &new);
    ring.open().unwrap();
    ring.claim("linux.com.slack.Slack", &all);
    ring.called("linux.a", LOGIN, COLLECTION, "CreateItem", &[item("New", &[("of", "a")]), secret("new"), Value::Bool(true)], 8).unwrap();
    // The older version has them all without their apps, as `older.rs`
    // writes them. There one is changed, one deleted, and one is new, with a
    // number that is taken here.
    std::fs::write(
        &old,
        "1\t5\t9\ttext/plain\tSlack key\t63\tapplication\tSlack\n\
         3\t5\t6\ttext/plain\tgit\t7468726565\tserver\texample.org\n\
         4\t9\t9\ttext/plain\tOther\t64\tof\tb\n",
    )
    .unwrap();
    let mut ring = both(&old, &new);
    ring.open().unwrap();
    ring.claim("linux.com.slack.Slack", &all);
    let of = |ring: &mut Keyring, owner: &str| ring.items().iter().filter(|item| item.owner == owner).count();
    assert_eq!((ring.items().len(), of(&mut ring, LATER)), (6, 2));
    // An app may have put it there: it is no app's without a question.
    assert_eq!(secret_for(&mut ring, "linux.com.slack.Slack", &slack).unwrap(), b"one");
    assert_eq!(secret_for(&mut ring, "linux.a", &[("of", "a")]).unwrap(), b"new");
    let numbers: std::collections::BTreeSet<u64> = ring.items().iter().map(|item| item.number).collect();
    assert_eq!(numbers.len(), 6);
    // Allowed, the one saved last is found first.
    assert_eq!(ring.old_ones("linux.com.slack.Slack", &[("application".into(), "Slack".into())]).len(), 1);
    assert_eq!(ring.to_ask_for_test(), ["linux.com.slack.Slack"]);
    ring.answered("linux.com.slack.Slack", "yes");
    let found = ring.found("linux.com.slack.Slack", &[], None);
    assert_eq!(found.len(), 2);
    let first = ring.items().iter().find(|item| item.path() == found[0]).unwrap();
    assert_eq!(first.secret, b"c");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn nothing_is_lost_where_it_cannot_be_kept() {
    let (folder, old, _) = moved("failed");
    // A folder in the new file's place.
    let new = folder.join("taken");
    std::fs::create_dir_all(new.join("x")).unwrap();
    let mut ring = both(&old, &new);
    assert!(ring.open().is_err());
    assert_eq!(ring.called(APP, ROOT, SERVICE, "SearchItems", &[pairs_of(&[])], 1), Err(FAILED));
    assert_eq!(std::fs::read_to_string(&old).unwrap(), OLD);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn an_old_item_is_its_app_s_where_that_is_certain() {
    let (folder, old, new) = moved("claimed");
    let mut ring = both(&old, &new);
    ring.open().unwrap();
    let ids = |all: &[&str]| all.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    let all = ids(&["com.slack.Slack", "org.gnome.Epiphany", "git"]);
    for who in ["home.com.slack.Slack", "saule.slack", "linux.git", "linux.org.gnome.Epiphany", "linux.com.slack.Slack"] {
        ring.claim(who, &all);
    }
    let mut ring = both(&old, &new);
    assert_eq!(secret_for(&mut ring, "linux.com.slack.Slack", &[]).unwrap(), b"one");
    assert_eq!(secret_for(&mut ring, "linux.org.gnome.Epiphany", &[]).unwrap(), b"two");
    assert_eq!(secret_for(&mut ring, "linux.git", &[]), None);
    assert_eq!(ring.items().iter().filter(|item| item.owner == UNKNOWN_OWNER).count(), 1);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_name_two_apps_have_is_neither_s() {
    let of = |name: &str, value: &str| vec![(name.to_string(), value.to_string())];
    let ids = |all: &[&str]| all.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    let two = ids(&["com.slack.Slack", "slack"]);
    assert!(!surely(&of("application", "Slack"), "linux.slack", &two));
    assert!(surely(&of("application", "Slack"), "linux.slack", &ids(&["slack"])));
    assert!(surely(&of("application", "chrome"), "linux.google-chrome", &ids(&["google-chrome"])));
    assert!(!surely(&of("application", "chrome"), "linux.chrome", &ids(&["chrome"])), "another that took the name");
    assert!(!surely(&of("application", ""), "linux.slack", &ids(&["slack"])));
    assert!(!surely(&of("xdg:schema", "org.gnome.EpiphanyX"), "linux.org.gnome.Epiphany", &ids(&["org.gnome.Epiphany"])));
    assert!(!surely(&of("xdg:schema", "slack.x"), "linux.slack", &ids(&["slack"])));
}
