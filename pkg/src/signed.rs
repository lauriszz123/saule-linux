//! Whether a list came from Ubuntu.
//!
//! The archive's lists of packages name each package's hash, and its
//! `InRelease` each list's: what is installed as root is what that one
//! file says. It is signed (OpenPGP, a text with its signature under it),
//! so that it needn't matter which server or whose cache it came by.
//! HTTPS says only which server answered.
//!
//! What is read here is as much of OpenPGP (RFC 9580) as Ubuntu uses: RSA
//! keys and signatures of version 4 over SHA-512 or SHA-256, checked by
//! `ring`, which HTTPS is checked by too. The keys are Ubuntu's own, from
//! its `ubuntu-keyring` package (`config/ubuntu-archive.gpg`).

use ring::signature::{RsaParameters, RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256, RSA_PKCS1_2048_8192_SHA512};

const UBUNTU: &[u8] = include_bytes!("../../config/ubuntu-archive.gpg");

const BEGIN: &str = "-----BEGIN PGP SIGNED MESSAGE-----";
const SIGNATURE: &str = "-----BEGIN PGP SIGNATURE-----";
const END: &str = "-----END PGP SIGNATURE-----";

/// The kinds of OpenPGP packet read here, and RSA among its algorithms.
const A_SIGNATURE: u8 = 2;
const A_KEY: u8 = 6;
const A_SUBKEY: u8 = 14;
const RSA: [u8; 2] = [1, 3];
/// A signature over a text, its lines ended the one way.
const OVER_TEXT: u8 = 1;

/// The text that Ubuntu signed in `message`; `None` where no key of
/// Ubuntu's made a signature of it that is right.
pub fn by_ubuntu(message: &str) -> Option<String> {
    by(message, UBUNTU)
}

fn by(message: &str, keyring: &[u8]) -> Option<String> {
    let (text, signature) = parts(message)?;
    let keys = keys(keyring);
    let right = packets(&signature)
        .into_iter()
        .filter(|(kind, _)| *kind == A_SIGNATURE)
        .any(|(_, body)| right(body, &text, &keys));
    // Only what was signed is given back: nothing that stood before it or
    // after can be taken for it.
    right.then_some(text)
}

/// The text of a signed message, as it was before it was made one, and the
/// bytes of its signature. The text's lines are ended by `\n`.
fn parts(message: &str) -> Option<(String, Vec<u8>)> {
    let mut lines = message.lines();
    if lines.next()?.trim_end() != BEGIN {
        return None;
    }
    // `Hash: SHA512`, to the empty line.
    for line in lines.by_ref() {
        if line.trim_end().is_empty() {
            break;
        }
        line.strip_prefix("Hash: ")?;
    }
    let mut text: Vec<&str> = Vec::new();
    loop {
        let line = lines.next()?;
        if line.trim_end() == SIGNATURE {
            break;
        }
        text.push(match line.strip_prefix("- ") {
            Some(rest) => rest,
            // Any other line that begins with a dash is none of a text's.
            None if line.starts_with('-') => return None,
            None => line,
        }
        // Spaces at a line's end are not signed, and so not kept.
        .trim_end_matches([' ', '\t']));
    }
    let mut packed = String::new();
    let mut inside = false;
    loop {
        let line = lines.next()?.trim();
        if line == END {
            break;
        }
        // Its own heading ends at an empty line; the last line, after a
        // `=`, is a sum of the rest, which the signature makes needless.
        if !inside {
            inside = line.is_empty();
        } else if !line.starts_with('=') {
            packed.push_str(line);
        }
    }
    Some((text.join("\n"), unpacked(&packed)?))
}

/// Base64.
fn unpacked(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut bits, mut held) = (0u32, 0u32);
    for c in text.trim_end_matches('=').bytes() {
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
    Some(out)
}

/// The packets in `bytes`, each by its kind; up to the first that is cut
/// short or of a length not told beforehand.
fn packets(mut bytes: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    while let Some((kind, body, rest)) = packet(bytes) {
        out.push((kind, body));
        bytes = rest;
    }
    out
}

fn packet(bytes: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&head, rest) = bytes.split_first()?;
    if head & 0x80 == 0 {
        return None;
    }
    let (kind, length, rest) = if head & 0x40 != 0 {
        let (length, rest) = new_length(rest)?;
        (head & 0x3f, length, rest)
    } else {
        let size = [1, 2, 4].get(usize::from(head & 3)).copied()?;
        (head >> 2 & 0x0f, number(rest.get(..size)?), rest.get(size..)?)
    };
    Some((kind, rest.get(..length)?, rest.get(length..)?))
}

/// A length as newer packets and a signature's own parts have it.
fn new_length(bytes: &[u8]) -> Option<(usize, &[u8])> {
    let first = usize::from(*bytes.first()?);
    match first {
        0..=191 => Some((first, &bytes[1..])),
        192..=223 => Some(((first - 192) * 256 + usize::from(*bytes.get(1)?) + 192, &bytes[2..])),
        255 => Some((number(bytes.get(1..5)?), &bytes[5..])),
        _ => None,
    }
}

fn number(bytes: &[u8]) -> usize {
    bytes.iter().fold(0, |sum, b| sum << 8 | usize::from(*b))
}

/// A number as OpenPGP writes it: how many bits, then its bytes.
fn integer(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let length = number(bytes.get(..2)?).div_ceil(8);
    let rest = &bytes[2..];
    let all = rest.get(..length)?;
    let zeros = all.iter().take_while(|b| **b == 0).count();
    Some((&all[zeros..], &rest[length..]))
}

/// The RSA keys of a keyring, each its two numbers.
fn keys(keyring: &[u8]) -> Vec<(&[u8], &[u8])> {
    packets(keyring)
        .into_iter()
        .filter(|(kind, _)| matches!(*kind, A_KEY | A_SUBKEY))
        .filter_map(|(_, body)| {
            // Version 4, when it was made, its algorithm.
            if *body.first()? != 4 || !RSA.contains(body.get(5)?) {
                return None;
            }
            let (n, rest) = integer(&body[6..])?;
            let (e, _) = integer(rest)?;
            Some((n, e))
        })
        .collect()
}

/// Whether the signature `body` is one of `text` by one of `keys`.
fn right(body: &[u8], text: &str, keys: &[(&[u8], &[u8])]) -> bool {
    signature(body).is_some_and(|(how, head, value)| {
        let mut signed = text.replace('\n', "\r\n").into_bytes();
        // What is signed is the text, the signature's own description of
        // itself, and how long that was.
        signed.extend_from_slice(head);
        signed.extend_from_slice(&[4, 0xff]);
        signed.extend_from_slice(&(head.len() as u32).to_be_bytes());
        keys.iter().any(|(n, e)| {
            // As long as the key's own number, which it may be short of.
            let mut whole = vec![0u8; n.len().saturating_sub(value.len())];
            whole.extend_from_slice(value);
            RsaPublicKeyComponents { n, e }.verify(how, &signed, &whole).is_ok()
        })
    })
}

/// How the signature in `body` was made, the part of it that is signed
/// too, and its number.
fn signature(body: &[u8]) -> Option<(&'static RsaParameters, &[u8], &[u8])> {
    let [4, OVER_TEXT, algorithm, hash, ..] = *body else {
        return None;
    };
    if !RSA.contains(&algorithm) {
        return None;
    }
    let how = match hash {
        8 => &RSA_PKCS1_2048_8192_SHA256,
        10 => &RSA_PKCS1_2048_8192_SHA512,
        _ => return None,
    };
    let signed = 6 + number(body.get(4..6)?);
    let head = body.get(..signed)?;
    let rest = body.get(signed..)?;
    let unsigned = 2 + number(rest.get(..2)?);
    // Two bytes of the hash, to tell a wrong one early.
    let (value, _) = integer(rest.get(unsigned + 2..)?)?;
    Some((how, head, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELEASE: &str = include_str!("signed/release.asc");
    const ONE: &[u8] = include_bytes!("signed/one.gpg");
    const OTHER: &[u8] = include_bytes!("signed/other.gpg");

    #[test]
    fn a_text_is_taken_with_its_maker_s_signature() {
        let text = by(RELEASE, ONE).unwrap();
        assert!(text.starts_with("Suite: resolute\nSHA256:\n 00ff 12 main/"));
        assert!(text.contains("\n- a line that begins with a dash\n\nlast"));
    }

    #[test]
    fn a_text_changed_or_signed_by_another_is_not() {
        assert_eq!(by(&RELEASE.replace("00ff", "00fe"), ONE), None);
        assert_eq!(by(RELEASE, OTHER), None);
        assert_eq!(by_ubuntu(RELEASE), None);
        assert_eq!(by("Suite: resolute\nSHA256:\n", ONE), None);
        // The text alone, and the whole cut short.
        let at = RELEASE.find(SIGNATURE).unwrap();
        assert_eq!(by(&RELEASE[..at], ONE), None);
        assert_eq!(by(&RELEASE[..RELEASE.len() - 200], ONE), None);
    }

    #[test]
    fn what_stands_around_a_signed_text_is_not_taken_for_it() {
        let before = format!("SHA256:\n 00aa 1 main/binary-amd64/Packages.gz\n{RELEASE}");
        assert_eq!(by(&before, ONE), None);
        let after = format!("{RELEASE}\nSHA256:\n 00aa 1 x\n");
        assert!(!by(&after, ONE).unwrap().contains("00aa"));
        let heading = RELEASE.replacen("Hash: SHA512\n", "Hash: SHA512\nSuite: x\n", 1);
        assert_eq!(by(&heading, ONE), None);
    }

    #[test]
    fn ubuntu_s_own_keys_are_read() {
        let keys = keys(UBUNTU);
        assert_eq!(keys.len(), 3);
        assert!(keys.iter().all(|(n, e)| n.len() == 512 && *e == [1, 0, 1]));
    }

    /// `SAULE_INRELEASE=FILE`: one fetched from the archive.
    #[test]
    #[ignore = "needs a file from the archive"]
    fn a_real_one_is_ubuntu_s() {
        for path in std::env::var("SAULE_INRELEASE").unwrap().split(':') {
            let message = std::fs::read_to_string(path).unwrap();
            assert!(by_ubuntu(&message).unwrap().contains("Suite: resolute"), "{path}");
            assert_eq!(by_ubuntu(&message.replacen("main/", "mian/", 1)), None);
        }
    }
}
