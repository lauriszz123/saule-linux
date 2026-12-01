//! Fetching from Ubuntu's archive, over HTTPS (whose certificates are
//! checked against the roots built in), and checking what came.

use std::io::{self, Read};

use sha2::{Digest, Sha256};

pub const ARCHIVE: &str = "https://archive.ubuntu.com/ubuntu";

pub fn get(url: &str) -> io::Result<Vec<u8>> {
    let response = ureq::get(url)
        .call()
        .map_err(|e| io::Error::other(format!("{url}: {e}")))?;
    let mut out = Vec::new();
    response.into_reader().read_to_end(&mut out)?;
    Ok(out)
}

pub fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}
