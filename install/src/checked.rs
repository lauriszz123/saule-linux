//! A signed file read again after its signature was checked.
//!
//! An update lies where it was downloaded or plugged in: in the person's
//! home, or on a drive, where any app can write. Checking all of it and
//! then reading it again for what it brings would let an app change it in
//! between, and have root install a kernel nobody signed. So as the file
//! is checked, the sum of each piece of it is kept ([`Sums`]), and what is
//! read afterwards is read a piece at a time and only given out if it is
//! still the piece that was checked ([`Checked`]).

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

use sha2::{Digest, Sha512};

/// The length of a piece: what is in memory at once.
pub const PIECE: usize = 1 << 20;

/// The sum of each piece of a file, in order, the last one shorter.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Sums {
    pieces: Vec<[u8; 64]>,
    length: u64,
}

impl Sums {
    /// The next piece, as it was checked: `PIECE` bytes, but for the last.
    pub fn add(&mut self, piece: &[u8]) {
        self.pieces.push(Sha512::digest(piece).into());
        self.length += piece.len() as u64;
    }

    pub fn length(&self) -> u64 {
        self.length
    }

    /// `file`, to be read only as it was when these were made.
    pub fn over<'a>(&'a self, file: &'a mut File) -> Checked<'a> {
        Checked { sums: self, file, at: 0, piece: Vec::new(), number: None }
    }
}

pub struct Checked<'a> {
    sums: &'a Sums,
    file: &'a mut File,
    at: u64,
    /// The piece last read, and which it is.
    piece: Vec<u8>,
    number: Option<usize>,
}

impl Checked<'_> {
    fn load(&mut self, number: usize) -> io::Result<()> {
        if self.number == Some(number) {
            return Ok(());
        }
        let changed = || io::Error::other("The file was changed while it was being installed.");
        let start = (number * PIECE) as u64;
        let length = (self.sums.length - start).min(PIECE as u64) as usize;
        self.number = None;
        self.piece.resize(length, 0);
        self.file.seek(SeekFrom::Start(start))?;
        self.file.read_exact(&mut self.piece).map_err(|error| match error.kind() {
            io::ErrorKind::UnexpectedEof => changed(),
            _ => error,
        })?;
        if <[u8; 64]>::from(Sha512::digest(&self.piece)) != self.sums.pieces[number] {
            return Err(changed());
        }
        self.number = Some(number);
        Ok(())
    }
}

impl Read for Checked<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.sums.length || buffer.is_empty() {
            return Ok(0);
        }
        let (number, within) = ((self.at / PIECE as u64) as usize, (self.at % PIECE as u64) as usize);
        self.load(number)?;
        let given = (self.piece.len() - within).min(buffer.len());
        buffer[..given].copy_from_slice(&self.piece[within..within + given]);
        self.at += given as u64;
        Ok(given)
    }
}

impl Seek for Checked<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
            SeekFrom::End(by) => self.sums.length.checked_add_signed(by),
        };
        self.at = to.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn what_was_checked_is_what_is_read() {
        let path = std::env::temp_dir().join(format!("saule-checked-{}", std::process::id()));
        let whole: Vec<u8> = (0..PIECE * 2 + 1000).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &whole).unwrap();
        let mut sums = Sums::default();
        whole.chunks(PIECE).for_each(|piece| sums.add(piece));

        let mut file = File::open(&path).unwrap();
        let mut again = Vec::new();
        sums.over(&mut file).read_to_end(&mut again).unwrap();
        assert!(again == whole);
        let mut checked = sums.over(&mut file);
        checked.seek(SeekFrom::Start(PIECE as u64 - 2)).unwrap();
        let mut few = [0u8; 4];
        checked.read_exact(&mut few).unwrap();
        assert_eq!(few, whole[PIECE - 2..PIECE + 2]);
        assert_eq!(checked.seek(SeekFrom::Current(-1)).unwrap(), PIECE as u64 + 1);

        // A byte of the second piece is changed: the first is still read.
        let mut out = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        out.seek(SeekFrom::Start(PIECE as u64 + 5)).unwrap();
        out.write_all(&[0xff]).unwrap();
        let mut checked = sums.over(&mut file);
        let mut piece = vec![0u8; PIECE];
        checked.read_exact(&mut piece).unwrap();
        assert!(checked.read_exact(&mut few).is_err());
        // And what was added at its end is not read, nor is less taken for all.
        out.set_len(100).unwrap();
        assert!(sums.over(&mut file).read_exact(&mut few).is_err());
        let _ = std::fs::remove_file(&path);
    }
}
