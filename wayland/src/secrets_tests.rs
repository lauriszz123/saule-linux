//! `secrets.rs`: what libsecret and Chromium ask, one after the other.

use super::*;

fn text(s: &str) -> Value {
    Value::Str(s.into())
}

fn pairs_of(pairs: &[(&str, &str)]) -> Value {
    Value::Dict(pairs.iter().map(|(name, value)| (text(name), text(value))).collect())
}

fn secret(of: &str) -> Value {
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
    (folder, Keyring::new(file))
}

const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";

#[test]
fn a_password_is_kept_found_and_there_after_a_restart() {
    use std::os::unix::fs::PermissionsExt;
    let (folder, mut ring) = ring("kept");
    // A locked session is asked for first, and refused as libsecret and
    // Chromium expect: they then ask for a plain one.
    let way = |way: &str| [text(way), text("")];
    assert_eq!(ring.called(ROOT, SERVICE, "OpenSession", &way("dh-ietf1024-sha256-aes128-cbc-pkcs7"), 1), Err(NOT_SUPPORTED));
    let opened = ring.called(ROOT, SERVICE, "OpenSession", &way("plain"), 1).unwrap();
    assert_eq!(opened.signature, "vo");
    assert!(!folder.exists(), "nothing is written before something is kept");

    let app = [("application", "claude"), ("xdg:schema", "chrome_libsecret_os_crypt_password_v2")];
    let made = ring.called("/org/freedesktop/secrets/aliases/default", COLLECTION, "CreateItem", &[item("Claude\tkey", &app), secret("one"), Value::Bool(true)], 5).unwrap();
    assert_eq!(made, Body::default().path(&format!("{LOGIN}/1")).path(NONE));
    // Kept again: the same item, with the new secret.
    ring.called(LOGIN, COLLECTION, "CreateItem", &[item("Claude\tkey", &app), secret("two\n"), Value::Bool(true)], 6).unwrap();
    ring.called(LOGIN, COLLECTION, "CreateItem", &[item("Other", &[("application", "slack")]), secret("x"), Value::Bool(true)], 7).unwrap();

    let file = folder.join("keyrings/saule.keys");
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    let mut ring = Keyring::new(file);
    let found = ring.called(ROOT, SERVICE, "SearchItems", &[pairs_of(&[("application", "claude")])], 8).unwrap();
    let path = format!("{LOGIN}/1");
    assert_eq!(found, Body::default().paths([path.as_str()]).paths([]));
    let kept = &ring.items()[0];
    assert_eq!((kept.label.as_str(), kept.secret.as_slice(), kept.created, kept.changed), ("Claude\tkey", &b"two\n"[..], 5, 6));
    let given = ring.called(&path, ITEM, "GetSecret", &[text(SESSION)], 8).unwrap();
    assert_eq!(given.signature, "(oayays)");
    assert!(given.bytes.windows(4).any(|w| w == b"two\n"));

    ring.called(&path, ITEM, "Delete", &[], 9).unwrap();
    assert_eq!(ring.called(&path, ITEM, "GetSecret", &[text(SESSION)], 9), Err(GONE));
    assert_eq!(std::fs::read_to_string(folder.join("keyrings/saule.keys")).unwrap().lines().count(), 1);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn what_is_for_the_session_is_not_written() {
    let (folder, mut ring) = ring("passing");
    let made = ring.called(PASSING, COLLECTION, "CreateItem", &[item("x", &[]), secret("y"), Value::Bool(false)], 1).unwrap();
    assert_eq!(made, Body::default().path(&format!("{PASSING}/1")).path(NONE));
    assert!(!folder.exists());
    assert_eq!(ring.found(&[], Some(false)), Vec::<String>::new());
    assert_eq!(ring.found(&[], None).len(), 1);
}

#[test]
fn it_says_it_is_open() {
    let (_, mut ring) = ring("open");
    let locked = ring.called(LOGIN, PROPERTIES, "Get", &[text(COLLECTION), text("Locked")], 1).unwrap();
    assert_eq!((locked.signature.as_str(), &locked.bytes[..]), ("v", &[1, b'b', 0, 0, 0, 0, 0, 0][..]));
    assert_eq!(ring.called(ROOT, SERVICE, "ReadAlias", &[text("default")], 1).unwrap(), Body::default().path(LOGIN));
    let all = ring.called(LOGIN, PROPERTIES, "GetAll", &[text(COLLECTION)], 1).unwrap();
    assert_eq!(all.signature, "a{sv}");
    let objects = Value::List(vec![text(LOGIN)]);
    assert_eq!(ring.called(ROOT, SERVICE, "Unlock", &[objects], 1).unwrap(), Body::default().paths([LOGIN]).path(NONE));
    assert_eq!(ring.called("/org/freedesktop/secrets/collection/login/9", ITEM, "Delete", &[], 1), Err(GONE));
}
