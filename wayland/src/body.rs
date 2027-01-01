//! What a D-Bus message carries, written: the other way of `media.rs`'s
//! `Reader`, for the services the bridge has on the apps' session bus.

use crate::media::{pad, put_str};

/// A message's body as it is written, and the types of what is in it.
#[derive(Debug, Default, PartialEq)]
pub struct Body {
    pub signature: String,
    pub bytes: Vec<u8>,
}

impl Body {
    /// One more value of type `kind`, written by `write`.
    pub fn with(mut self, kind: &str, write: impl FnOnce(&mut Vec<u8>)) -> Body {
        self.signature.push_str(kind);
        write(&mut self.bytes);
        self
    }

    pub fn string(self, text: &str) -> Body {
        self.with("s", |out| put_str(out, text))
    }

    pub fn path(self, path: &str) -> Body {
        self.with("o", |out| put_str(out, path))
    }

    pub fn paths<'a>(self, paths: impl IntoIterator<Item = &'a str>) -> Body {
        self.with("ao", |out| strings(out, paths))
    }

    pub fn strings<'a>(self, texts: impl IntoIterator<Item = &'a str>) -> Body {
        self.with("as", |out| strings(out, texts))
    }

    pub fn number(self, n: u32) -> Body {
        self.with("u", |out| number(out, n))
    }
}

pub fn number(out: &mut Vec<u8>, n: u32) {
    pad(out, 4);
    out.extend_from_slice(&n.to_le_bytes());
}

/// A time, in seconds.
pub fn long(out: &mut Vec<u8>, n: u64) {
    pad(out, 8);
    out.extend_from_slice(&n.to_le_bytes());
}

/// An array whose things start at multiples of `align`: how long it is is
/// known once they are written.
pub fn array(out: &mut Vec<u8>, align: usize, write: impl FnOnce(&mut Vec<u8>)) {
    number(out, 0);
    let length = out.len() - 4;
    pad(out, align);
    let start = out.len();
    write(out);
    let long = (out.len() - start) as u32;
    out[length..length + 4].copy_from_slice(&long.to_le_bytes());
}

pub fn strings<'a>(out: &mut Vec<u8>, texts: impl IntoIterator<Item = &'a str>) {
    array(out, 4, |out| texts.into_iter().for_each(|text| put_str(out, text)));
}

pub fn bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    array(out, 1, |out| out.extend_from_slice(bytes));
}

/// `a{ss}`.
pub fn pairs<'a>(out: &mut Vec<u8>, pairs: impl IntoIterator<Item = &'a (String, String)>) {
    array(out, 8, |out| {
        for (name, value) in pairs {
            pad(out, 8);
            put_str(out, name);
            put_str(out, value);
        }
    });
}

/// A value of type `kind` with its type said (`v`).
pub fn variant(out: &mut Vec<u8>, kind: &str, write: impl FnOnce(&mut Vec<u8>)) {
    out.push(kind.len() as u8);
    out.extend_from_slice(kind.as_bytes());
    out.push(0);
    write(out);
}
