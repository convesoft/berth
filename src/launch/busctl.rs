//! Calls to the systemd user manager through `busctl` on the user bus, one process per call.
//!
//! `busctl` gets no stdin and no stdout (`--quiet` drops the reply, which berth does not need:
//! the proof that a scope started is `/proc/self/cgroup`), so nothing it prints can end up in
//! the command's output. Its stderr is read for the one line berth prints when a call fails.
//! The deadline is berth's own: `busctl --timeout` covers the method call, but not a bus that
//! accepts the connection and never finishes authentication.

use std::io::{ErrorKind, Read};
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Calls a method of `org.freedesktop.systemd1.Manager` with arguments in `busctl` syntax.
pub fn call(method: &str, signature: &str, args: &[&str], timeout: Duration) -> Result<(), String> {
    let timeout_arg = format!("--timeout={}", timeout.as_secs().max(1));
    #[rustfmt::skip]
    let call = [
        "--user", "--quiet", &timeout_arg, "--",
        "call", "org.freedesktop.systemd1", "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager", method, signature,
    ];
    let mut child = Command::new("busctl")
        .args(call)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start busctl: {e}"))?;
    let errors = match read_stderr(&mut child, timeout) {
        Ok(errors) => errors,
        Err(why) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(why);
        }
    };
    let status = child
        .wait()
        .map_err(|e| format!("cannot wait for busctl: {e}"))?;
    if status.success() {
        return Ok(());
    }
    let text = errors
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("; ");
    Err(match text.strip_prefix("Call failed: ") {
        Some(reason) => format!("{method} refused: {reason}"),
        None if text.is_empty() => format!("busctl {method} failed ({status})"),
        None => format!("busctl: {text}"),
    })
}

/// Everything `busctl` writes to stderr, up to its exit (the end of the pipe).
fn read_stderr(child: &mut Child, timeout: Duration) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    let Some(mut pipe) = child.stderr.take() else {
        return Ok(String::new());
    };
    let mut text = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!(
                "systemd did not answer within {} s",
                timeout.as_secs()
            ));
        }
        let mut poll = libc::pollfd {
            fd: pipe.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let millis = i32::try_from(left.as_millis() + 1).unwrap_or(i32::MAX);
        match unsafe { libc::poll(&mut poll, 1, millis) } {
            // A timeout ends at the deadline check above.
            0 => continue,
            n if n < 0 => {
                let e = std::io::Error::last_os_error();
                if e.kind() == ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("cannot wait for busctl: {e}"));
            }
            _ => {}
        }
        match pipe.read(&mut buf) {
            Ok(0) => return Ok(String::from_utf8_lossy(&text).into_owned()),
            Ok(n) => text.extend_from_slice(&buf[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("cannot read from busctl: {e}")),
        }
    }
}
