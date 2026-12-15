//! Presentation for Berth's own commands. Hooks and launched programs bypass it.
use std::io::{self, IsTerminal};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Terminal,
    Plain,
    Json,
}

// @mara implements REQ-CLI-OUTPUT
impl Format {
    pub fn auto() -> Self {
        if io::stdout().is_terminal()
            && std::env::var_os("TERM").as_deref() != Some("dumb".as_ref())
        {
            Self::Terminal
        } else {
            Self::Plain
        }
    }

    pub fn flag(arg: &str) -> Option<Self> {
        match arg {
            "--plain" => Some(Self::Plain),
            "--json" => Some(Self::Json),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Tone {
    Bold,
    Dim,
    Good,
    Warn,
    Bad,
    Accent,
}

pub fn clean(text: impl std::fmt::Display) -> String {
    let mut out = String::new();
    for c in text.to_string().chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

pub fn style(tone: Tone, text: impl std::fmt::Display) -> String {
    let text = clean(text);
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return text;
    }
    let code = match tone {
        Tone::Bold => 1,
        Tone::Dim => 2,
        Tone::Good => 32,
        Tone::Warn => 33,
        Tone::Bad => 31,
        Tone::Accent => 34,
    };
    format!("\x1b[{code}m{text}\x1b[0m")
}

// @mara implements REQ-CLI-OUTPUT
pub fn print_help(text: &str, terminal: bool) {
    use io::Write;
    let mut out = io::stdout().lock();
    for line in text.lines() {
        let _ = if terminal && line.starts_with(char::is_alphabetic) && !line.ends_with('.') {
            writeln!(out, "{}", style(Tone::Bold, line))
        } else {
            writeln!(out, "{line}")
        };
    }
}
