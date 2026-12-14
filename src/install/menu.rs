//! Inline choices. Only the short option rows are redrawn, never paths or questions.
use super::{Tone, style};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

// Only one prompt is active. The handler never touches the terminal itself.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Relaxed);
}

struct Terminal {
    original: libc::termios,
    handlers: Vec<(libc::c_int, libc::sigaction)>,
}

impl Terminal {
    fn enter() -> io::Result<Self> {
        let mut original = std::mem::MaybeUninit::uninit();
        // SAFETY: tcgetattr initializes the whole value on success.
        let original = unsafe {
            if libc::tcgetattr(libc::STDIN_FILENO, original.as_mut_ptr()) != 0 {
                return Err(io::Error::last_os_error());
            }
            original.assume_init()
        };
        let mut terminal = Self {
            original,
            handlers: Vec::new(),
        };
        // Supervisors can signal the process directly even when ISIG is off.
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
            // SAFETY: the handler only sets an atomic flag. Save each disposition
            // before switching modes so Drop can restore it even on partial failure.
            unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                let mut previous = std::mem::zeroed();
                action.sa_sigaction = interrupt as extern "C" fn(libc::c_int) as usize;
                libc::sigemptyset(&mut action.sa_mask);
                if libc::sigaction(signal, &action, &mut previous) != 0 {
                    return Err(io::Error::last_os_error());
                }
                terminal.handlers.push((signal, previous));
            }
        }
        let mut keys = original;
        // Read Ctrl+C as a key so we restore the terminal before exiting.
        keys.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
        keys.c_cc[libc::VMIN] = 1;
        keys.c_cc[libc::VTIME] = 0;
        // SAFETY: keys came from tcgetattr on this descriptor.
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &keys) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(terminal)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // SAFETY: the saved settings belong to stdin.
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.original);
            for (signal, previous) in &self.handlers {
                libc::sigaction(*signal, previous, std::ptr::null_mut());
            }
        }
    }
}

// A short poll bounds the wait if a signal arrives just before poll starts.
// Inside an escape sequence a timeout means the user pressed Esc alone.
fn key(input: &mut std::fs::File, continuation: bool) -> io::Result<Option<u8>> {
    let mut fd = libc::pollfd {
        fd: input.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    while !INTERRUPTED.load(Ordering::Relaxed) {
        // SAFETY: poll has one writable descriptor for the duration of this call.
        match unsafe { libc::poll(&mut fd, 1, 100) } {
            -1 => {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
            0 if continuation => break,
            0 => continue,
            _ => {
                let mut byte = [0];
                input.read_exact(&mut byte)?;
                return Ok(Some(byte[0]));
            }
        }
    }
    Ok(None)
}

fn select(question: &str, labels: &[(&str, impl Copy)]) -> io::Result<Option<usize>> {
    let mut input = std::fs::File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut out = io::stderr().lock();
    let _terminal = Terminal::enter()?;
    writeln!(out, "\n  {}", style(Tone::Bold, question))?;
    let mut selected = 0;
    loop {
        for (i, (label, _)) in labels.iter().enumerate() {
            if i == selected {
                writeln!(out, "  {}", style(Tone::Accent, format_args!("❯ {label}")))?;
            } else {
                writeln!(out, "    {label}")?;
            }
        }
        write!(out, "  {}", style(Tone::Dim, "↑↓  Enter ✓  Esc cancel"))?;
        out.flush()?;
        let pressed = key(&mut input, false)?;
        write!(out, "\x1b[{}A\r\x1b[J", labels.len())?;
        let Some(pressed) = pressed else {
            return Ok(None);
        };
        match pressed {
            b'\n' | b'\r' => {
                writeln!(out, "  {}\n", style(Tone::Accent, labels[selected].0))?;
                return Ok(Some(selected));
            }
            3 | 4 => return Ok(None),
            27 => match key(&mut input, true)? {
                Some(b'[' | b'O') => match key(&mut input, true)? {
                    Some(b'A') => selected = (selected + labels.len() - 1) % labels.len(),
                    Some(b'B') => selected = (selected + 1) % labels.len(),
                    None | Some(3 | 4 | 27) => return Ok(None),
                    _ => {}
                },
                _ => return Ok(None),
            },
            letter => {
                if let Some(i) = labels
                    .iter()
                    .position(|(label, _)| label.as_bytes()[0].eq_ignore_ascii_case(&letter))
                {
                    selected = i;
                }
            }
        }
    }
}

// @mara implements REQ-SETUP-MENU
pub(super) fn choose<T: Copy>(question: &str, choices: &[(&str, T)]) -> Result<T, ExitCode> {
    let answer = select(question, choices);
    match answer {
        Ok(Some(index)) if !INTERRUPTED.load(Ordering::Relaxed) => Ok(choices[index].1),
        Ok(_) => {
            err!("berth: cancelled, no changes made");
            Err(ExitCode::from(130))
        }
        Err(e) => {
            err!("berth: cannot read setup choice: {e}; no changes made");
            Err(ExitCode::FAILURE)
        }
    }
}
