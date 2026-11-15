//! Asks Codex itself which key and hash its trust entry for a hook needs: `codex app-server`
//! with `CODEX_HOME` set, spoken to in JSON-RPC lines on its stdio (`initialize`, `initialized`,
//! `hooks/list`). The server reads `hooks.json` and `config.toml` again for every `hooks/list`.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const START_TIMEOUT: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// One hook as `hooks/list` reports it.
#[derive(Debug, Clone)]
pub struct Hook {
    pub key: String,
    pub event: String,
    pub command: String,
    pub hash: String,
    pub trust: String,
    pub enabled: bool,
    pub source: String,
    pub source_path: String,
}

pub struct AppServer {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
    /// The last line the server wrote on stderr, to explain why it stopped.
    last_error: Arc<Mutex<String>>,
}

impl AppServer {
    /// Starts `codex app-server` for `codex_home` in `cwd` and initializes the session.
    pub fn start(codex_home: &Path, cwd: &Path) -> Result<AppServer, String> {
        let mut child = Command::new("codex")
            .arg("app-server")
            .env("CODEX_HOME", codex_home)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => "codex is not installed (not found on PATH)".into(),
                _ => format!("cannot start `codex app-server`: {e}"),
            })?;
        let stdin = child.stdin.take();
        let (tx, lines) = mpsc::channel();
        if let Some(stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        let last_error = Arc::new(Mutex::new(String::new()));
        if let Some(stderr) = child.stderr.take() {
            let last = Arc::clone(&last_error);
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    let Ok(line) = line else { break };
                    if !line.trim().is_empty()
                        && let Ok(mut last) = last.lock()
                    {
                        *last = line;
                    }
                }
            });
        }
        let mut server = AppServer {
            child,
            stdin,
            lines,
            next_id: 1,
            last_error,
        };
        let client = json!({"clientInfo": {
            "name": "berth", "title": "berth", "version": env!("CARGO_PKG_VERSION")}});
        server.request("initialize", client, START_TIMEOUT)?;
        server.send(&json!({"jsonrpc": "2.0", "method": "initialized"}))?;
        Ok(server)
    }

    /// The hooks Codex sees for a session in `cwd`, with their trust status.
    pub fn hooks(&mut self, cwd: &Path) -> Result<Vec<Hook>, String> {
        let params = json!({"cwds": [cwd.to_string_lossy()]});
        let result = self.request("hooks/list", params, REQUEST_TIMEOUT)?;
        let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let mut hooks = Vec::new();
        for entry in result
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let errors: Vec<String> = entry
                .get("errors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|e| text(e, "message"))
                .collect();
            if !errors.is_empty() {
                return Err(format!("Codex reports: {}", errors.join("; ")));
            }
            for h in entry
                .get("hooks")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                hooks.push(Hook {
                    key: text(h, "key"),
                    event: text(h, "eventName"),
                    command: text(h, "command"),
                    hash: text(h, "currentHash"),
                    trust: text(h, "trustStatus"),
                    enabled: h.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                    source: text(h, "source"),
                    source_path: text(h, "sourcePath"),
                });
            }
        }
        Ok(hooks)
    }

    fn send(&mut self, message: &Value) -> Result<(), String> {
        let stdin = self.stdin.as_mut().ok_or("codex app-server is closed")?;
        writeln!(stdin, "{message}")
            .and_then(|()| stdin.flush())
            .map_err(|e| format!("codex app-server stopped reading: {e}"))
    }

    fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = match self.lines.recv_timeout(left) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "codex app-server did not answer `{method}` within {} seconds",
                        timeout.as_secs()
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let _ = self.child.wait();
                    let last = self
                        .last_error
                        .lock()
                        .map(|l| l.clone())
                        .unwrap_or_default();
                    let why = if last.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", last.trim())
                    };
                    return Err(format!(
                        "codex app-server exited before answering `{method}`{why}"
                    ));
                }
            };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            // Notifications and the server's own requests carry a method.
            if message.get("method").is_some() || message.get("id") != Some(&json!(id)) {
                continue;
            }
            if let Some(error) = message.get("error") {
                let text = error
                    .get("message")
                    .and_then(Value::as_str)
                    .map_or_else(|| error.to_string(), str::to_string);
                return Err(format!("codex app-server refused `{method}`: {text}"));
            }
            return message
                .get("result")
                .cloned()
                .ok_or_else(|| format!("codex app-server answered `{method}` without a result"));
        }
    }
}

impl Drop for AppServer {
    /// Closing stdin ends the server; it is killed (by its own PID) if it does not exit soon.
    fn drop(&mut self) {
        drop(self.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) | Err(_) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
