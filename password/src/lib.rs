//! How the password of the machine's person is kept.
//!
//! Not the password: a number worked out from it that the password can't
//! be worked back out of, and that takes long enough to work out that
//! trying every word in a dictionary against a stolen disk takes years
//! instead of seconds. That is PBKDF2 with HMAC-SHA-256 (RFC 8018), the
//! same construction Wi-Fi passwords and disk encryption use, with a salt
//! so that two people with one password don't have one number.
//!
//! What is kept is one line:
//!
//!   pbkdf2-sha256:ROUNDS:SALT:NUMBER      (the last two in hexadecimal)
//!
//! The rounds are in the line so they can be raised for new passwords
//! without old ones ceasing to be right.
//!
//! **The start menu's.** GRUB asks for the password too, before the menu's
//! entries can be changed, and knows PBKDF2 with SHA-512 alone. It can only
//! be worked out while the password is known: as it is set, or typed right.
//! [`for_menu`] makes it, a line that also names the line above it goes
//! with (by its salt), so that one left from another password is told
//! ([`menus`]).

use sha2::{Digest, Sha256, Sha512};

/// How many times the hash is turned for a new password: about a tenth of
/// a second on a laptop, and a second on a netbook's Atom.
pub const ROUNDS: u32 = 60_000;

const NAME: &str = "pbkdf2-sha256";
const SALT: usize = 16;
const BLOCK: usize = 64;
const OUT: usize = 32;

/// The line to keep for `password`, salted from the kernel's randomness.
pub fn keep(password: &str) -> std::io::Result<String> {
    use std::io::Read;
    let mut salt = [0u8; SALT];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut salt)?;
    Ok(keep_with(password, &salt, ROUNDS))
}

/// The line to keep for `password` with a given salt and rounds.
pub fn keep_with(password: &str, salt: &[u8], rounds: u32) -> String {
    let number = derive(password.as_bytes(), salt, rounds);
    format!("{NAME}:{rounds}:{}:{}", hex(salt), hex(&number))
}

/// Whether `password` is the one `kept` was made from. A line that isn't
/// one of these is no password's.
pub fn is(kept: &str, password: &str) -> bool {
    let mut fields = kept.trim().split(':');
    let (Some(name), Some(rounds), Some(salt), Some(number), None) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) else {
        return false;
    };
    let (Ok(rounds), Some(salt), Some(number)) =
        (rounds.parse::<u32>(), unhex(salt), unhex(number))
    else {
        return false;
    };
    if name != NAME || rounds == 0 || number.len() != OUT {
        return false;
    }
    let tried = derive(password.as_bytes(), &salt, rounds);
    // Every byte is looked at whichever differs first, so how long the
    // answer takes says nothing of how nearly right the password was.
    tried
        .iter()
        .zip(&number)
        .fold(0u8, |differing, (a, b)| differing | (a ^ b))
        == 0
}

/// What GRUB calls such a number in its configuration.
const GRUB_NAME: &str = "grub.pbkdf2.sha512";
const GRUB_OUT: usize = 64;

/// The line to keep for the start menu, for `password`, of which `kept` is
/// the line [`keep`] made.
pub fn for_menu(kept: &str, password: &str) -> std::io::Result<String> {
    use std::io::Read;
    let mut salt = [0u8; SALT];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut salt)?;
    Ok(for_menu_with(kept, password, &salt, ROUNDS))
}

fn for_menu_with(kept: &str, password: &str, salt: &[u8], rounds: u32) -> String {
    let number = derive_512(password.as_bytes(), salt, rounds);
    let capitals = |bytes: &[u8]| hex(bytes).to_uppercase();
    format!("{} {GRUB_NAME}.{rounds}.{}.{}", salt_of(kept), capitals(salt), capitals(&number))
}

/// The hash for GRUB out of `line`, if it is one that [`for_menu`] made for
/// `kept` and is whole.
pub fn menus<'a>(kept: &str, line: &'a str) -> Option<&'a str> {
    let (whose, hash) = line.trim().split_once(' ')?;
    if whose.is_empty() || whose != salt_of(kept) {
        return None;
    }
    let mut fields = hash.strip_prefix(GRUB_NAME)?.strip_prefix('.')?.split('.');
    let rounds: u32 = fields.next()?.parse().ok()?;
    let (salt, number) = (unhex(fields.next()?)?, unhex(fields.next()?)?);
    let whole = rounds > 0 && salt.len() == SALT && number.len() == GRUB_OUT && fields.next().is_none();
    whole.then_some(hash)
}

/// The longest code of digits that is said to be one.
const LONGEST_CODE: usize = 16;

/// The line to keep beside `kept` of how many digits `password` has, where
/// it has nothing but digits: a tablet's lock screen shows that many, and
/// tries the code with the last one. Never the digits themselves.
pub fn for_code(kept: &str, password: &str) -> Option<String> {
    let digits = password.chars().all(|c| c.is_ascii_digit());
    let fits = (1..=LONGEST_CODE).contains(&password.len());
    (digits && fits).then(|| format!("{} {}", salt_of(kept), password.len()))
}

/// How many digits the password has of which `kept` is the line, out of a
/// `line` that [`for_code`] made for that very one.
pub fn code(kept: &str, line: &str) -> Option<usize> {
    let (whose, length) = line.trim().split_once(' ')?;
    let length = length.parse().ok().filter(|n| (1..=LONGEST_CODE).contains(n))?;
    (!whose.is_empty() && whose == salt_of(kept)).then_some(length)
}

/// The salt in a line of [`keep`]'s: no two have the same.
fn salt_of(kept: &str) -> &str {
    kept.trim().split(':').nth(2).unwrap_or("")
}

/// PBKDF2 with HMAC-SHA-512, its first block.
fn derive_512(password: &[u8], salt: &[u8], rounds: u32) -> [u8; GRUB_OUT] {
    const BLOCK: usize = 128;
    let mut block = [0u8; BLOCK];
    if password.len() > BLOCK {
        block[..GRUB_OUT].copy_from_slice(&Sha512::digest(password));
    } else {
        block[..password.len()].copy_from_slice(password);
    }
    let mut inner = Sha512::new();
    inner.update(block.map(|b| b ^ 0x36));
    let mut outer = Sha512::new();
    outer.update(block.map(|b| b ^ 0x5c));
    let hmac = |message: &[u8]| -> [u8; GRUB_OUT] {
        let mut hash = inner.clone();
        hash.update(message);
        let within = hash.finalize();
        let mut hash = outer.clone();
        hash.update(within);
        hash.finalize().into()
    };
    let mut first = salt.to_vec();
    first.extend_from_slice(&1u32.to_be_bytes());
    let mut turn = hmac(&first);
    let mut out = turn;
    for _ in 1..rounds {
        turn = hmac(&turn);
        for (o, t) in out.iter_mut().zip(&turn) {
            *o ^= t;
        }
    }
    out
}

/// PBKDF2's first block: all this needs, a hash's length being the length
/// wanted.
fn derive(password: &[u8], salt: &[u8], rounds: u32) -> [u8; OUT] {
    let (inner, outer) = pads(password);

    let mut first = salt.to_vec();
    first.extend_from_slice(&1u32.to_be_bytes());
    let mut turn = hmac(&inner, &outer, &first);
    let mut out = turn;
    for _ in 1..rounds {
        turn = hmac(&inner, &outer, &turn);
        for (o, t) in out.iter_mut().zip(&turn) {
            *o ^= t;
        }
    }
    out
}

/// HMAC's two keyed starts, made once: every round begins from them.
fn pads(key: &[u8]) -> (Sha256, Sha256) {
    let mut block = [0u8; BLOCK];
    if key.len() > BLOCK {
        block[..OUT].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|b| b ^ 0x36));
    let mut outer = Sha256::new();
    outer.update(block.map(|b| b ^ 0x5c));
    (inner, outer)
}

fn hmac(inner: &Sha256, outer: &Sha256, message: &[u8]) -> [u8; OUT] {
    let mut hash = inner.clone();
    hash.update(message);
    let within = hash.finalize();
    let mut hash = outer.clone();
    hash.update(within);
    hash.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_s_length_goes_with_its_password_alone() {
        let kept = keep_with("204618", b"0123456789abcdef", 10);
        let line = for_code(&kept, "204618").unwrap();
        assert!(!line.contains("204618"));
        assert_eq!(code(&kept, &line), Some(6));
        let other = keep_with("204619", b"fedcba9876543210", 10);
        assert_eq!(code(&other, &line), None);
        for line in ["", "6", " 6", "x 6"] {
            assert_eq!(code(&kept, line), None);
        }
        for password in ["", "20a6", "20 6", "٣٤", "12345678901234567"] {
            assert_eq!(for_code(&kept, password), None, "{password}");
        }
    }

    /// RFC 7914 §11's test vectors for PBKDF2-HMAC-SHA-256, their first
    /// 32 bytes.
    #[test]
    fn it_is_the_pbkdf2_of_the_rfc() {
        assert_eq!(
            hex(&derive(b"passwd", b"salt", 1)),
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc"
        );
        assert_eq!(
            hex(&derive(b"Password", b"NaCl", 80000)),
            "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56"
        );
    }

    #[test]
    fn longer_passwords_and_salts_than_a_block_s_half() {
        // RFC 6070's longer case, as it is published for SHA-256; and a
        // password longer than a block, which HMAC hashes down first.
        let number = derive(
            b"passwordPASSWORDpassword",
            b"saltSALTsaltSALTsaltSALTsaltSALTsalt",
            4096,
        );
        assert_eq!(
            hex(&number),
            "348c89dbcbd32b2f32d814b8116e84cf2b17347ebc1800181c4e2a1fb8dd53e1"
        );
        let long = "x".repeat(100);
        assert!(is(&keep_with(&long, b"0123456789abcdef", 10), &long));
    }

    /// Against another program's: Python's hashlib.pbkdf2_hmac("sha512").
    #[test]
    fn the_start_menu_s_is_the_pbkdf2_with_sha_512() {
        assert_eq!(hex(&derive_512(b"passwd", b"salt", 1))[..32], *"c74319d99499fc3e9013acff597c23c5");
        assert_eq!(hex(&derive_512(&[b'x'; 200], b"saltsaltsaltsalt", 1000))[..32], *"3a9eb0868a6f453cc060cae2b49853ce");
    }

    #[test]
    fn the_start_menu_s_line_goes_with_one_password_s() {
        let kept = keep_with("first", b"0123456789abcdef", 10);
        let line = for_menu_with(&kept, "first", b"fedcba9876543210", 10);
        let hash = menus(&kept, &line).unwrap();
        assert!(hash.starts_with("grub.pbkdf2.sha512.10.66656463"));
        assert_eq!(hash.len(), "grub.pbkdf2.sha512.10.".len() + 32 + 1 + 128);
        // Another password since, or a line cut short or added to.
        assert_eq!(menus(&keep_with("next", b"another salt 16b", 10), &line), None);
        assert_eq!(menus(&kept, &line[..line.len() - 1]), None);
        assert_eq!(menus(&kept, &format!("{line}.00")), None);
        assert_eq!(menus(&kept, ""), None);
        assert_eq!(menus("", " grub"), None);
    }

    #[test]
    fn only_the_password_it_was_made_from_is_right() {
        let kept = keep_with("saulė 123", b"0123456789abcdef", 100);
        assert!(kept.starts_with("pbkdf2-sha256:100:30313233"));
        assert!(is(&kept, "saulė 123"));
        assert!(!is(&kept, "saule 123"));
        assert!(!is(&kept, ""));
    }

    #[test]
    fn the_same_password_is_kept_differently_each_time() {
        let (a, b) = (keep("one").unwrap(), keep("one").unwrap());
        assert_ne!(a, b);
        assert!(is(&a, "one") && is(&b, "one"));
    }

    #[test]
    fn a_line_that_is_not_one_of_these_is_nobody_s_password() {
        assert!(!is("", ""));
        assert!(!is("plain:1:00:00", ""));
        assert!(!is("pbkdf2-sha256:0:00:00", ""));
        assert!(!is("pbkdf2-sha256:10:zz:00", "x"));
        assert!(!is("pbkdf2-sha256:10:00:00:extra", "x"));
    }
}
