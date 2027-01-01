//! One file, whose contents are [`Held`]: mounted over an ordinary file by
//! way of FUSE, which the kernel has, and served by a thread of this
//! program. No library: a single file that is there already, opened, read
//! and written, needs a handful of the protocol's requests.

use std::ffi::CString;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::held::Held;

// The requests that are answered (<linux/fuse.h>).
const FORGET: u32 = 2;
const GETATTR: u32 = 3;
const SETATTR: u32 = 4;
const OPEN: u32 = 14;
const READ: u32 = 15;
const WRITE: u32 = 16;
const RELEASE: u32 = 18;
const FSYNC: u32 = 20;
const FLUSH: u32 = 25;
const INIT: u32 = 26;
const ACCESS: u32 = 34;
const INTERRUPT: u32 = 36;
const DESTROY: u32 = 38;
const BATCH_FORGET: u32 = 42;

const IN_HEADER: usize = 40;
/// The longest write taken in one request, and the flags that ask for it.
const MAX_WRITE: usize = 1 << 20;
const BIG_WRITES: u32 = 1 << 5;
const MAX_PAGES: u32 = 1 << 22;

/// The file, for as long as this lives.
pub struct Served {
    at: PathBuf,
    held: Arc<Mutex<Held>>,
    server: Option<JoinHandle<()>>,
}

impl Served {
    /// `held` as the file `at`, which is made.
    pub fn new(held: Held, at: &Path) -> io::Result<Served> {
        if let Some(folder) = at.parent() {
            fs::create_dir_all(folder)?;
        }
        File::create(at)?;
        let device = File::options().read(true).write(true).open("/dev/fuse")?;
        let data = CString::new(format!(
            "fd={},rootmode=100600,user_id=0,group_id=0",
            device.as_raw_fd()
        ))?;
        let (name, kind) = (CString::new("saule-held")?, CString::new("fuse")?);
        let target = CString::new(at.as_os_str().as_encoded_bytes())?;
        // SAFETY: NUL-terminated strings that outlive the call.
        let result = unsafe {
            libc::mount(
                name.as_ptr(),
                target.as_ptr(),
                kind.as_ptr(),
                libc::MS_NOSUID | libc::MS_NODEV,
                data.as_ptr().cast(),
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        let held = Arc::new(Mutex::new(held));
        let serving = held.clone();
        let server = std::thread::spawn(move || serve(device, &serving));
        Ok(Served {
            at: at.to_path_buf(),
            held,
            server: Some(server),
        })
    }

    pub fn path(&self) -> &Path {
        &self.at
    }

    /// The file is over: what was written to it.
    pub fn end(mut self) -> io::Result<Held> {
        self.let_go();
        let held = std::mem::replace(
            &mut self.held,
            // Nothing is served any more: an empty one takes its place.
            Arc::new(Mutex::new(Held::new(File::open("/dev/null")?, 0, 0, Default::default(), 0))),
        );
        Arc::try_unwrap(held)
            .ok()
            .and_then(|held| held.into_inner().ok())
            .ok_or_else(|| io::Error::other("The file system could not be prepared."))
    }

    fn let_go(&mut self) {
        let Some(server) = self.server.take() else {
            return;
        };
        if let Ok(target) = CString::new(self.at.as_os_str().as_encoded_bytes()) {
            // SAFETY: a plain system call with a NUL-terminated path.
            unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) };
        }
        let _ = server.join();
        let _ = fs::remove_file(&self.at);
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.let_go();
    }
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_ne_bytes(bytes[at..at + 8].try_into().unwrap())
}

/// Answer the kernel until the file is unmounted.
fn serve(mut device: File, held: &Mutex<Held>) {
    let mut request = vec![0u8; MAX_WRITE + 4096];
    loop {
        let length = match device.read(&mut request) {
            Ok(length) => length,
            Err(error) if error.raw_os_error() == Some(libc::ENODEV) => return,
            Err(error) if matches!(error.raw_os_error(), Some(libc::EINTR | libc::EAGAIN | libc::ENOENT)) => continue,
            Err(_) => return,
        };
        if length < IN_HEADER {
            return;
        }
        let asked = &request[..length];
        let (opcode, unique) = (u32_at(asked, 4), u64_at(asked, 8));
        if matches!(opcode, FORGET | BATCH_FORGET | INTERRUPT) {
            continue;
        }
        let answer = match held.lock() {
            Ok(mut held) => answer(opcode, &asked[IN_HEADER..], &mut held),
            Err(_) => Err(libc::EIO),
        };
        let (error, body) = match answer {
            Ok(body) => (0, body),
            Err(error) => (-error, Vec::new()),
        };
        let mut whole = Vec::with_capacity(16 + body.len());
        whole.extend_from_slice(&(16 + body.len() as u32).to_ne_bytes());
        whole.extend_from_slice(&error.to_ne_bytes());
        whole.extend_from_slice(&unique.to_ne_bytes());
        whole.extend_from_slice(&body);
        let _ = device.write_all(&whole);
        if opcode == DESTROY {
            return;
        }
    }
}

fn answer(opcode: u32, body: &[u8], held: &mut Held) -> Result<Vec<u8>, i32> {
    match opcode {
        INIT => {
            let mut out = Vec::with_capacity(64);
            // The protocol's version this speaks: 7.31. The kernel's is
            // later, and keeps to what both know.
            out.extend_from_slice(&7u32.to_ne_bytes());
            out.extend_from_slice(&31u32.min(u32_at(body, 4)).to_ne_bytes());
            out.extend_from_slice(&u32_at(body, 8).to_ne_bytes());
            out.extend_from_slice(&((BIG_WRITES | MAX_PAGES) & u32_at(body, 12)).to_ne_bytes());
            out.extend_from_slice(&[0; 4]);
            out.extend_from_slice(&(MAX_WRITE as u32).to_ne_bytes());
            out.extend_from_slice(&1u32.to_ne_bytes());
            out.extend_from_slice(&((MAX_WRITE / 4096) as u16).to_ne_bytes());
            out.resize(64, 0);
            Ok(out)
        }
        // A tool that made the file system smaller cuts the file off after
        // it. The partition is as long as it was.
        GETATTR | SETATTR => {
            let mut out = vec![0u8; 104];
            // Good for as long as anyone asks: nothing else changes it.
            out[0..8].copy_from_slice(&3600u64.to_ne_bytes());
            let attributes = &mut out[16..];
            attributes[0..8].copy_from_slice(&1u64.to_ne_bytes());
            attributes[8..16].copy_from_slice(&held.length().to_ne_bytes());
            attributes[16..24].copy_from_slice(&(held.length() / 512).to_ne_bytes());
            attributes[60..64].copy_from_slice(&(libc::S_IFREG | 0o600).to_ne_bytes());
            attributes[64..68].copy_from_slice(&1u32.to_ne_bytes());
            attributes[80..84].copy_from_slice(&4096u32.to_ne_bytes());
            Ok(out)
        }
        OPEN => Ok(vec![0; 16]),
        READ => {
            let mut out = vec![0u8; u32_at(body, 16) as usize];
            let count = held.read(u64_at(body, 8), &mut out).map_err(|_| libc::EIO)?;
            out.truncate(count);
            Ok(out)
        }
        WRITE => {
            let size = u32_at(body, 16);
            let bytes = body.get(40..40 + size as usize).ok_or(libc::EINVAL)?;
            held.write(u64_at(body, 8), bytes).map_err(|_| libc::EIO)?;
            let mut out = size.to_ne_bytes().to_vec();
            out.extend_from_slice(&[0; 4]);
            Ok(out)
        }
        FSYNC | FLUSH if held.failed.is_some() => Err(libc::EIO),
        FSYNC | FLUSH | RELEASE | ACCESS | DESTROY => Ok(Vec::new()),
        _ => Err(libc::ENOSYS),
    }
}
