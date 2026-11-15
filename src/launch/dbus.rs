//! The two calls `berth` makes to the systemd user manager, spoken on the manager's private
//! socket (`$XDG_RUNTIME_DIR/systemd/private`, the socket `systemctl --user` and `systemd-run
//! --user --scope` use). It needs no bus daemon and no `Hello`, and the manager sends its signals
//! (here `JobRemoved`) to every private connection without a subscription.
//!
//! The wire format is written by hand instead of through a D-Bus library or a `busctl` process:
//! one helper process per command costs about a millisecond, and the subset needed here is small
//! (little-endian messages; basic types, arrays, structs and variants).

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

const DESTINATION: &str = "org.freedesktop.systemd1";
const OBJECT: &str = "/org/freedesktop/systemd1";
const MANAGER: &str = "org.freedesktop.systemd1.Manager";

const METHOD_CALL: u8 = 1;
const METHOD_RETURN: u8 = 2;
const ERROR: u8 = 3;
const SIGNAL: u8 = 4;

/// The value of a unit property in an `a(sv)` array.
pub enum Value<'a> {
    Str(&'a str),
    U64(u64),
    U32s(&'a [u32]),
}

pub struct Bus {
    stream: UnixStream,
    /// Everything on this connection must finish by then; a stuck manager must not stall berth.
    deadline: Instant,
    serial: u32,
    inbox: Vec<u8>,
    /// `(job path, result)` of the `JobRemoved` signals seen so far.
    removed_jobs: Vec<(String, String)>,
}

impl Bus {
    pub fn connect(socket: &Path, timeout: Duration) -> Result<Bus, String> {
        let stream = UnixStream::connect(socket)
            .map_err(|e| format!("cannot connect to {}: {e}", socket.display()))?;
        let mut bus = Bus {
            stream,
            deadline: Instant::now() + timeout,
            serial: 0,
            inbox: Vec::new(),
            removed_jobs: Vec::new(),
        };
        bus.authenticate()?;
        Ok(bus)
    }

    /// Starts a transient unit and returns the object path of its start job.
    pub fn start_transient_unit(
        &mut self,
        name: &str,
        properties: &[(&str, Value)],
    ) -> Result<String, String> {
        let mut body = Writer::default();
        body.str(name);
        body.str("fail");
        body.properties(properties);
        body.array(8, |_| {});
        let reply = self.call("StartTransientUnit", "ssa(sv)a(sa(sv))", &body.buf)?;
        Reader::new(&reply.body).str()
    }

    /// Waits until the job has finished and returns its result (`done` on success).
    pub fn wait_for_job(&mut self, job: &str) -> Result<String, String> {
        loop {
            if let Some(i) = self.removed_jobs.iter().position(|(j, _)| j == job) {
                return Ok(self.removed_jobs.swap_remove(i).1);
            }
            let message = self.receive()?;
            self.note(&message);
        }
    }

    /// Sets properties of a unit until the user manager restarts (`systemctl set-property
    /// --runtime`).
    pub fn set_unit_properties(
        &mut self,
        name: &str,
        properties: &[(&str, Value)],
    ) -> Result<(), String> {
        let mut body = Writer::default();
        body.str(name);
        body.u32(1);
        body.properties(properties);
        self.call("SetUnitProperties", "sba(sv)", &body.buf)
            .map(drop)
    }

    fn authenticate(&mut self) -> Result<(), String> {
        let uid = unsafe { libc::geteuid() }.to_string();
        let hex: String = uid.bytes().map(|b| format!("{b:02x}")).collect();
        self.send(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes())?;
        let line = loop {
            if let Some(end) = self.inbox.windows(2).position(|w| w == b"\r\n") {
                let line = String::from_utf8_lossy(&self.inbox[..end]).into_owned();
                self.inbox.drain(..end + 2);
                break line;
            }
            self.fill()?;
        };
        if !line.starts_with("OK ") {
            return Err(format!("systemd refused the connection: {line}"));
        }
        self.send(b"BEGIN\r\n")
    }

    fn call(&mut self, member: &str, signature: &str, body: &[u8]) -> Result<Message, String> {
        self.serial += 1;
        let serial = self.serial;
        self.send(&method_call(serial, member, signature, body))?;
        loop {
            let message = self.receive()?;
            match (message.reply_serial == Some(serial), message.kind) {
                (true, METHOD_RETURN) => return Ok(message),
                (true, ERROR) => return Err(message.error_text(member)),
                _ => self.note(&message),
            }
        }
    }

    fn note(&mut self, message: &Message) {
        if message.kind != SIGNAL
            || message.member.as_deref() != Some("JobRemoved")
            || message.signature != "uoss"
        {
            return;
        }
        let mut r = Reader::new(&message.body);
        let parsed = (|| Ok::<_, String>((r.u32()?, r.str()?, r.str()?, r.str()?)))();
        if let Ok((_, job, _, result)) = parsed {
            self.removed_jobs.push((job, result));
        }
    }

    fn receive(&mut self) -> Result<Message, String> {
        loop {
            if let Some(len) = message_length(&self.inbox)?
                && self.inbox.len() >= len
            {
                let message = parse(&self.inbox[..len])?;
                self.inbox.drain(..len);
                return Ok(message);
            }
            self.fill()?;
        }
    }

    fn remaining(&self) -> Result<Duration, String> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("systemd did not answer in time".into());
        }
        Ok(left)
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), String> {
        let left = self.remaining()?;
        self.stream
            .set_write_timeout(Some(left))
            .and_then(|()| self.stream.write_all(bytes))
            .map_err(|e| format!("cannot write to systemd: {e}"))
    }

    fn fill(&mut self) -> Result<(), String> {
        let mut chunk = [0u8; 16384];
        loop {
            let left = self.remaining()?;
            self.stream
                .set_read_timeout(Some(left))
                .map_err(|e| format!("cannot read from systemd: {e}"))?;
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err("systemd closed the connection".into()),
                Ok(n) => {
                    self.inbox.extend_from_slice(&chunk[..n]);
                    return Ok(());
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Err("systemd did not answer in time".into());
                }
                Err(e) => return Err(format!("cannot read from systemd: {e}")),
            }
        }
    }
}

struct Message {
    kind: u8,
    reply_serial: Option<u32>,
    member: Option<String>,
    error_name: Option<String>,
    signature: String,
    body: Vec<u8>,
}

impl Message {
    fn error_text(&self, member: &str) -> String {
        let name = self.error_name.as_deref().unwrap_or("unknown error");
        let text = if self.signature.starts_with('s') {
            Reader::new(&self.body).str().ok()
        } else {
            None
        };
        match text {
            Some(text) => format!("{member} refused: {text} ({name})"),
            None => format!("{member} refused: {name}"),
        }
    }
}

fn method_call(serial: u32, member: &str, signature: &str, body: &[u8]) -> Vec<u8> {
    let mut w = Writer::default();
    w.buf.extend_from_slice(&[b'l', METHOD_CALL, 0, 1]);
    w.u32(body.len() as u32);
    w.u32(serial);
    let fields = [
        (1, "o", OBJECT),
        (2, "s", MANAGER),
        (3, "s", member),
        (6, "s", DESTINATION),
        (8, "g", signature),
    ];
    w.array(8, |w| {
        for (code, kind, value) in fields {
            w.pad(8);
            w.buf.push(code);
            w.sig(kind);
            if kind == "g" {
                w.sig(value);
            } else {
                w.str(value);
            }
        }
    });
    w.pad(8);
    w.buf.extend_from_slice(body);
    w.buf
}

/// Length of the first message in `buf`, once its fixed header has arrived.
fn message_length(buf: &[u8]) -> Result<Option<usize>, String> {
    if buf.len() < 16 {
        return Ok(None);
    }
    if buf[0] != b'l' {
        return Err("systemd sent a big-endian message, which berth cannot read".into());
    }
    let body = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
    let fields = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) as usize;
    let len = (16 + fields).next_multiple_of(8) + body;
    // The specification's limit; anything larger is a broken stream, not a message.
    if len > 1 << 27 {
        return Err("systemd sent an oversized message".into());
    }
    Ok(Some(len))
}

fn parse(buf: &[u8]) -> Result<Message, String> {
    let fields_end = 16 + u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]) as usize;
    let mut message = Message {
        kind: buf[1],
        reply_serial: None,
        member: None,
        error_name: None,
        signature: String::new(),
        body: Vec::new(),
    };
    let mut r = Reader { buf, pos: 16 };
    while r.pos < fields_end {
        r.align(8)?;
        let code = r.u8()?;
        let kind = r.sig()?;
        match (code, kind.as_str()) {
            (3, "s") => message.member = Some(r.str()?),
            (4, "s") => message.error_name = Some(r.str()?),
            (5, "u") => message.reply_serial = Some(r.u32()?),
            (8, "g") => message.signature = r.sig()?,
            (_, kind) => r.skip(kind)?,
        }
    }
    let body_start = fields_end.next_multiple_of(8);
    message.body = buf
        .get(body_start..)
        .ok_or("systemd sent a truncated message")?
        .to_vec();
    Ok(message)
}

#[derive(Default)]
struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn pad(&mut self, align: usize) {
        self.buf.resize(self.buf.len().next_multiple_of(align), 0);
    }

    fn u32(&mut self, v: u32) {
        self.pad(4);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.pad(8);
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
    }

    fn sig(&mut self, s: &str) {
        self.buf.push(s.len() as u8);
        self.buf.extend_from_slice(s.as_bytes());
        self.buf.push(0);
    }

    /// An array: its byte length, padding to the element alignment (present even when the
    /// array is empty, and not counted in the length), then the elements.
    fn array(&mut self, align: usize, elements: impl FnOnce(&mut Writer)) {
        self.u32(0);
        let at = self.buf.len() - 4;
        self.pad(align);
        let start = self.buf.len();
        elements(self);
        let len = (self.buf.len() - start) as u32;
        self.buf[at..at + 4].copy_from_slice(&len.to_le_bytes());
    }

    fn properties(&mut self, properties: &[(&str, Value)]) {
        self.array(8, |w| {
            for (name, value) in properties {
                w.pad(8);
                w.str(name);
                match value {
                    Value::Str(s) => {
                        w.sig("s");
                        w.str(s);
                    }
                    Value::U64(v) => {
                        w.sig("t");
                        w.u64(*v);
                    }
                    Value::U32s(vs) => {
                        w.sig("au");
                        w.array(4, |w| vs.iter().for_each(|v| w.u32(*v)));
                    }
                }
            }
        });
    }
}

/// Reads values; alignment is relative to the start of `buf`, which is the start of a message
/// or of its body (always 8-aligned within the message).
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    fn align(&mut self, align: usize) -> Result<(), String> {
        self.pos = self.pos.next_multiple_of(align);
        if self.pos > self.buf.len() {
            return Err("systemd sent a truncated message".into());
        }
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let bytes = self
            .buf
            .get(self.pos..self.pos + n)
            .ok_or("systemd sent a truncated message")?;
        self.pos += n;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, String> {
        self.align(4)?;
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn text(&mut self, len: usize) -> Result<String, String> {
        let bytes = self.take(len + 1)?;
        Ok(String::from_utf8_lossy(&bytes[..len]).into_owned())
    }

    fn str(&mut self) -> Result<String, String> {
        let len = self.u32()? as usize;
        self.text(len)
    }

    fn sig(&mut self) -> Result<String, String> {
        let len = self.u8()? as usize;
        self.text(len)
    }

    /// Skips a header field of a type this module does not use.
    fn skip(&mut self, kind: &str) -> Result<(), String> {
        match kind {
            "y" => self.take(1).map(drop),
            "n" | "q" => self.align(2).and_then(|()| self.take(2).map(drop)),
            "b" | "i" | "u" | "h" => self.u32().map(drop),
            "x" | "t" | "d" => self.align(8).and_then(|()| self.take(8).map(drop)),
            "s" | "o" => self.str().map(drop),
            "g" => self.sig().map(drop),
            _ => Err(format!("systemd sent a header field of type {kind}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_call_parses_back() {
        let mut body = Writer::default();
        body.str("x.scope");
        body.properties(&[("PIDs", Value::U32s(&[7])), ("CPUWeight", Value::U64(5))]);
        let bytes = method_call(3, "StartTransientUnit", "sa(sv)", &body.buf);
        assert_eq!(message_length(&bytes), Ok(Some(bytes.len())));
        let message = parse(&bytes).unwrap();
        assert_eq!(message.kind, METHOD_CALL);
        assert_eq!(message.member.as_deref(), Some("StartTransientUnit"));
        assert_eq!(message.signature, "sa(sv)");
        assert_eq!(message.body, body.buf);
        let mut r = Reader::new(&message.body);
        assert_eq!(r.str().unwrap(), "x.scope");
        // Array length: two 8-aligned (sv) entries, without the padding before the first.
        assert_eq!(r.u32().unwrap() as usize, body.buf.len() - 16);
    }

    #[test]
    fn empty_array_keeps_its_padding() {
        let mut w = Writer::default();
        w.array(8, |_| {});
        assert_eq!(w.buf, [0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn partial_header_waits_for_more() {
        assert_eq!(message_length(b"l\x02\x01\x01"), Ok(None));
        assert!(message_length(b"B\x02\x01\x01\0\0\0\0\0\0\0\0\0\0\0\0").is_err());
    }
}
