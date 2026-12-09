//! Processes started from any of init's threads, while init's main loop
//! reaps every process that ends: init is PID 1, and the orphans are its
//! to reap.
//!
//! Two would race for a child. Rust's `Command::spawn`, when the child
//! fails before its program runs (a program that is not there, a step
//! before it that fails), waits for that child itself and panics when it
//! is already gone; init aborts on a panic, and init ending is a kernel
//! panic. `Command::status` and `output` wait for the child too, and lose
//! how it ended when the main loop got there first.
//!
//! So a process is started here, with a lock held while it starts
//! (`spawn`); and one its starter waits for is claimed (`status`,
//! `output`). The main loop (`reap_next`) looks at the next process to
//! end without taking it, then takes the lock: one whose start failed has
//! been reaped by its starter by then, and one claimed is left to the
//! thread waiting for it.

use std::io;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Held while a process starts; in it, the processes whose starters wait
/// for them.
static STARTING: Mutex<Vec<libc::pid_t>> = Mutex::new(Vec::new());

fn held() -> MutexGuard<'static, Vec<libc::pid_t>> {
    STARTING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Start `command`, its process the main loop's to reap.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    let _held = held();
    command.spawn()
}

/// A process its starter waits for, until it has.
struct Claim(libc::pid_t);

impl Drop for Claim {
    fn drop(&mut self) {
        held().retain(|pid| *pid != self.0);
    }
}

fn spawn_claimed(command: &mut Command) -> io::Result<(Child, Claim)> {
    let mut claimed = held();
    let child = command.spawn()?;
    let pid = child.id() as libc::pid_t;
    claimed.push(pid);
    Ok((child, Claim(pid)))
}

/// Run `command` to its end: how it ended.
pub fn status(command: &mut Command) -> io::Result<ExitStatus> {
    let (mut child, _claim) = spawn_claimed(command)?;
    child.wait()
}

/// Run `command` to its end, with what it printed: `Command::output`'s,
/// its standard output and error both read.
pub fn output(command: &mut Command) -> io::Result<Output> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let (child, _claim) = spawn_claimed(command)?;
    child.wait_with_output()
}

/// The next process to end, reaped: its pid, and its status as `waitpid`
/// gives it. An error as `waitid` gives one: interrupted by a signal, or
/// no process left to wait for.
pub fn reap_next() -> io::Result<(libc::pid_t, libc::c_int)> {
    loop {
        // SAFETY: `info` is a valid out-pointer; WNOWAIT leaves the
        // process as it is, to be reaped below.
        let pid = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            if libc::waitid(libc::P_ALL, 0, &mut info, libc::WEXITED | libc::WNOWAIT) < 0 {
                return Err(io::Error::last_os_error());
            }
            info.si_pid()
        };
        {
            let claimed = held();
            if !claimed.contains(&pid) {
                let mut status = 0;
                // SAFETY: `status` is a valid out-pointer.
                let reaped = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
                if reaped == pid {
                    return Ok((pid, status));
                }
                // Gone: reaped by the thread that started it, its start
                // having failed. The next.
                continue;
            }
        }
        // Its starter is waiting for it, and takes it at once.
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waited_for_process_says_how_it_ended() {
        let status = status(Command::new("/bin/sh").args(["-c", "exit 3"])).unwrap();
        assert_eq!(status.code(), Some(3));
    }

    #[test]
    fn a_program_that_is_not_there_is_an_error_not_a_panic() {
        let failed = spawn(&mut Command::new("/no/such/program"));
        assert!(failed.is_err());
    }

    #[test]
    fn output_is_read_whole() {
        let output = output(Command::new("/bin/sh").args(["-c", "echo hello"])).unwrap();
        assert_eq!(output.stdout, b"hello\n");
        assert!(output.status.success());
    }
}
