//! The edits `install` and `uninstall` make to the harnesses' files, as functions from the old
//! text to the new one, so that the plan can show each change before anything is written.
//!
//! The JSON hook files are parsed and written back in their own indentation with the key order
//! kept, so a file in the form the harness writes (two spaces, trailing newline) changes only in
//! the `PreToolUse` array, or, in Antigravity's `hooks.json`, in berth's own named hook. Codex's
//! `config.toml` is edited as text, line by line, because it is a hand-edited file whose comments
//! and layout must stay; every such edit is checked by parsing the result, which must equal the
//! old file plus exactly the intended change.

use serde::Serialize;
use serde_json::{Value, json};

/// Seconds a harness waits for `berth hook`, which answers in well under a millisecond.
pub const HOOK_TIMEOUT_SECS: u64 = 10;

/// Where a handler sits in the `PreToolUse` array: (group, handler). Codex keys its trust
/// entries by this position.
pub type Position = (usize, usize);

/// True when `command` runs `berth hook <harness>`, whatever the path to `berth`.
pub fn is_berth_hook(command: &str, harness: &str) -> bool {
    let Some((rest, last)) = command.trim().rsplit_once(char::is_whitespace) else {
        return false;
    };
    let Some((program, word)) = rest.trim_end().rsplit_once(char::is_whitespace) else {
        return false;
    };
    if last != harness || word != "hook" {
        return false;
    }
    let program = program.trim();
    let program = ['\'', '"']
        .iter()
        .find_map(|q| program.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(program);
    std::path::Path::new(program)
        .file_name()
        .is_some_and(|name| name == "berth")
}

/// Adds berth's handler to the `PreToolUse` hooks of a Claude Code `settings.json` or a Codex
/// `hooks.json` (`None`: the file does not exist yet), or points the berth handlers that are
/// already there at `command`. A file that needs no change comes back byte for byte.
pub fn add_hook(old: Option<&str>, harness: &str, command: &str) -> Result<String, String> {
    let (mut doc, style) = match old {
        Some(text) => (parse(text)?, Style::of(text)),
        None => (json!({}), Style::default()),
    };
    let before = doc.clone();
    let root = doc
        .as_object_mut()
        .ok_or("the top level is not a JSON object")?;
    let hooks = root
        .entry("hooks")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or("`hooks` is not a JSON object")?;
    let groups = hooks
        .entry("PreToolUse")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or("`hooks.PreToolUse` is not a JSON array")?;
    let mut found = false;
    for group in groups.iter_mut() {
        let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            continue;
        };
        for handler in handlers {
            if berth_handler(handler, harness) {
                handler["command"] = command.into();
                found = true;
            }
        }
    }
    if !found {
        groups.push(json!({
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": command, "timeout": HOOK_TIMEOUT_SECS}],
        }));
    }
    match old {
        Some(text) if doc == before => Ok(text.to_string()),
        _ => style.render(&doc),
    }
}

/// What `remove_hook` took out, in the positions of the array before the removal.
#[derive(Debug, Default, PartialEq)]
pub struct Removed {
    pub text: String,
    /// Handlers removed.
    pub handlers: Vec<Position>,
    /// Groups removed because only berth handlers were in them.
    pub groups: Vec<usize>,
}

impl Removed {
    /// Where a handler that sat at `pos` before the removal sits now; `None` when it was removed.
    /// Positions past the end of the array (stale trust entries) move like the ones before them.
    pub fn moved(&self, (g, h): Position) -> Option<Position> {
        if self.groups.contains(&g) || self.handlers.contains(&(g, h)) {
            return None;
        }
        let g2 = g - self.groups.iter().filter(|&&r| r < g).count();
        let h2 = h - self
            .handlers
            .iter()
            .filter(|&&(rg, rh)| rg == g && rh < h)
            .count();
        Some((g2, h2))
    }
}

/// Removes every berth handler for `harness`, the groups left empty by that, and `PreToolUse`
/// itself when nothing is left in it. `None` when there is no berth handler.
pub fn remove_hook(old: &str, harness: &str) -> Result<Option<Removed>, String> {
    let mut doc = parse(old)?;
    let mut removed = Removed::default();
    let Some(hooks) = doc.get_mut("hooks").and_then(Value::as_object_mut) else {
        return Ok(None);
    };
    let Some(groups) = hooks.get_mut("PreToolUse").and_then(Value::as_array_mut) else {
        return Ok(None);
    };
    for (g, group) in groups.iter_mut().enumerate() {
        let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
            continue;
        };
        let before = handlers.len();
        let mut h = 0;
        handlers.retain(|handler| {
            let berth = berth_handler(handler, harness);
            if berth {
                removed.handlers.push((g, h));
            }
            h += 1;
            !berth
        });
        if handlers.is_empty() && before > 0 {
            removed.groups.push(g);
        }
    }
    if removed.handlers.is_empty() {
        return Ok(None);
    }
    let mut g = 0;
    groups.retain(|_| {
        let keep = !removed.groups.contains(&g);
        g += 1;
        keep
    });
    if groups.is_empty() {
        hooks.shift_remove("PreToolUse");
    }
    removed.text = Style::of(old).render(&doc)?;
    Ok(Some(removed))
}

/// The key of berth's named hook in an Antigravity `hooks.json`, whose top-level keys are hook
/// names.
pub const ANTIGRAVITY_NAME: &str = "berth";

/// Events whose lists hold groups (`matcher` and `hooks`); the other events list handlers
/// directly.
const GROUPED_EVENTS: [&str; 2] = ["PreToolUse", "PostToolUse"];

/// Adds the named hook `berth` to an Antigravity `hooks.json` (`None`: the file does not exist
/// yet), with a `PreToolUse` group for `run_command` and a `SessionStart` handler, or points the
/// handlers of the `berth` hook that is already there at `command` and adds the event it lacks.
/// A `berth` hook that does not run `berth hook antigravity` is someone else's and an error.
pub fn add_antigravity_hook(old: Option<&str>, command: &str) -> Result<String, String> {
    let (mut doc, style) = match old {
        Some(text) => (parse(text)?, Style::of(text)),
        None => (json!({}), Style::default()),
    };
    let before = doc.clone();
    let root = doc
        .as_object_mut()
        .ok_or("the top level is not a JSON object")?;
    let handler = || json!({"type": "command", "command": command, "timeout": HOOK_TIMEOUT_SECS});
    let group = || json!({"matcher": "run_command", "hooks": [handler()]});
    let Some(entry) = root.get_mut(ANTIGRAVITY_NAME) else {
        root.insert(
            ANTIGRAVITY_NAME.into(),
            json!({"PreToolUse": [group()], "SessionStart": [handler()]}),
        );
        return style.render(&doc);
    };
    let not_ours = "a hook named `berth` that does not run `berth hook antigravity` is already \
                    there; rename or remove it";
    let entry = entry.as_object_mut().ok_or(not_ours)?;
    let mut found = Vec::new();
    for_each_handler(entry, &mut |event, handler| {
        if berth_handler(handler, "antigravity") {
            handler["command"] = command.into();
            found.push(event.to_string());
        }
    });
    if found.is_empty() {
        return Err(not_ours.into());
    }
    for (event, item) in [("PreToolUse", group()), ("SessionStart", handler())] {
        if found.iter().any(|f| f == event) {
            continue;
        }
        entry
            .entry(event)
            .or_insert_with(|| json!([]))
            .as_array_mut()
            .ok_or_else(|| format!("`berth.{event}` is not a JSON array"))?
            .push(item);
    }
    match old {
        Some(text) if doc == before => Ok(text.to_string()),
        _ => style.render(&doc),
    }
}

/// Removes berth's handlers from the named hook `berth` of an Antigravity `hooks.json`, and the
/// hook itself when nothing but `enabled` is left in it. `None` when there is no such hook.
pub fn remove_antigravity_hook(old: &str) -> Result<Option<String>, String> {
    let mut doc = parse(old)?;
    let root = doc
        .as_object_mut()
        .ok_or("the top level is not a JSON object")?;
    let Some(entry) = root
        .get_mut(ANTIGRAVITY_NAME)
        .and_then(Value::as_object_mut)
    else {
        return Ok(None);
    };
    let mut ours = false;
    for_each_handler(entry, &mut |_, handler| {
        ours |= berth_handler(handler, "antigravity");
    });
    if !ours {
        return Ok(None);
    }
    let keep = |handler: &Value| !berth_handler(handler, "antigravity");
    entry.retain(|event, list| {
        let Some(items) = list.as_array_mut() else {
            return true;
        };
        let before = items.len();
        if GROUPED_EVENTS.contains(&event.as_str()) {
            items.retain_mut(|group| {
                let Some(handlers) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                    return true;
                };
                let had = handlers.len();
                handlers.retain(keep);
                handlers.len() == had || !handlers.is_empty()
            });
        } else {
            items.retain(keep);
        }
        items.len() == before || !items.is_empty()
    });
    if entry.keys().all(|k| k == "enabled") {
        root.shift_remove(ANTIGRAVITY_NAME);
    }
    Style::of(old).render(&doc).map(Some)
}

/// Calls `f` with the event and each handler of a named Antigravity hook.
fn for_each_handler(
    entry: &mut serde_json::Map<String, Value>,
    f: &mut dyn FnMut(&str, &mut Value),
) {
    for (event, list) in entry.iter_mut() {
        let Some(items) = list.as_array_mut() else {
            continue;
        };
        for item in items {
            if !GROUPED_EVENTS.contains(&event.as_str()) {
                f(event, item);
            } else if let Some(handlers) = item.get_mut("hooks").and_then(Value::as_array_mut) {
                for handler in handlers {
                    f(event, handler);
                }
            }
        }
    }
}

fn berth_handler(handler: &Value, harness: &str) -> bool {
    handler
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| is_berth_hook(c, harness))
}

fn parse(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|e| format!("not valid JSON ({e})"))
}

/// The layout of a JSON file: its indentation unit and whether it ends with a newline.
struct Style {
    indent: String,
    newline: bool,
}

impl Default for Style {
    fn default() -> Style {
        Style {
            indent: "  ".into(),
            newline: true,
        }
    }
}

impl Style {
    fn of(text: &str) -> Style {
        let indent = text
            .lines()
            .skip(1)
            .find_map(|line| {
                let rest = line.trim_start_matches([' ', '\t']);
                let ws = &line[..line.len() - rest.len()];
                (!ws.is_empty() && !rest.is_empty()).then(|| ws.to_string())
            })
            .unwrap_or_else(|| "  ".into());
        Style {
            indent,
            newline: text.ends_with('\n'),
        }
    }

    fn render(&self, doc: &Value) -> Result<String, String> {
        let mut out = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(self.indent.as_bytes());
        let mut serializer = serde_json::Serializer::with_formatter(&mut out, formatter);
        doc.serialize(&mut serializer).map_err(|e| e.to_string())?;
        let mut text = String::from_utf8(out).map_err(|e| e.to_string())?;
        if self.newline {
            text.push('\n');
        }
        Ok(text)
    }
}

/// Sets `trusted_hash` of `[hooks.state."<key>"]` in Codex's `config.toml`: replaces the line in
/// an existing table of that key, or appends the table at the end of the file.
pub fn set_trust(old: &str, key: &str, hash: &str) -> Result<String, String> {
    let lines: Vec<&str> = old.split_inclusive('\n').collect();
    let headers = headers(&lines);
    let line = format!("trusted_hash = {}", toml_string(hash));
    let found = headers
        .iter()
        .position(|h| !h.array && h.segments == ["hooks", "state", key]);
    let new = match found {
        Some(i) => {
            let start = headers[i].line + 1;
            let end = headers.get(i + 1).map_or(lines.len(), |h| h.line);
            let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
            match (start..end).find(|&n| assigns(lines[n], "trusted_hash")) {
                Some(n) => {
                    let text = lines[n];
                    let indent = &text[..text.len() - text.trim_start().len()];
                    let eol = if text.ends_with('\n') { "\n" } else { "" };
                    out[n] = format!("{indent}{line}{eol}");
                }
                None => {
                    if !out[start - 1].ends_with('\n') {
                        out[start - 1].push('\n');
                    }
                    out.insert(start, format!("{line}\n"));
                }
            }
            out.concat()
        }
        None => {
            let mut text = old.to_string();
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&format!("[hooks.state.{}]\n{line}\n", toml_string(key)));
            text
        }
    };
    check_toml(old, &new, |state| {
        let entry = state
            .entry(key)
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        entry
            .as_table_mut()?
            .insert("trusted_hash".into(), hash.into());
        Some(())
    })?;
    Ok(new)
}

/// After berth's handlers were removed from `hooks.json`, removes the trust tables of the removed
/// positions and renames those of the handlers that moved, so that every other hook keeps the
/// trust the user gave it. `is_ours` tells whether the path in a key is this `hooks.json`.
pub fn rekey_trust(
    old: &str,
    is_ours: &dyn Fn(&str) -> bool,
    removed: &Removed,
) -> Result<String, String> {
    let lines: Vec<&str> = old.split_inclusive('\n').collect();
    let headers = headers(&lines);
    let mut drop = vec![false; lines.len()];
    let mut replace: Vec<Option<String>> = vec![None; lines.len()];
    let mut renames: Vec<(String, Option<String>)> = Vec::new();
    for (i, h) in headers.iter().enumerate() {
        let Some((path, pos)) = trust_position(h) else {
            continue;
        };
        if !is_ours(path) {
            continue;
        }
        let key = h.segments[2].clone();
        match removed.moved(pos) {
            Some(new) if new == pos => {}
            Some((g, k)) => {
                let new_key = format!("{path}:pre_tool_use:{g}:{k}");
                let text = lines[h.line];
                replace[h.line] = Some(format!(
                    "{}[hooks.state.{}]{}",
                    &text[..h.indent],
                    toml_string(&new_key),
                    &text[h.end..]
                ));
                renames.push((key, Some(new_key)));
            }
            None => {
                let end = headers.get(i + 1).map_or(lines.len(), |n| n.line);
                // Blank lines and comments at the end of a table usually introduce the next one.
                let mut last = end;
                while last > h.line + 1 && blank_or_comment(lines[last - 1]) {
                    last -= 1;
                }
                for d in &mut drop[h.line..last] {
                    *d = true;
                }
                let blank_before =
                    h.line > 0 && !drop[h.line - 1] && lines[h.line - 1].trim().is_empty();
                let blank_after = last == lines.len() || lines[last].trim().is_empty();
                if blank_before && blank_after {
                    drop[h.line - 1] = true;
                }
                renames.push((key, None));
            }
        }
    }
    if renames.is_empty() {
        return Ok(old.to_string());
    }
    let new: String = lines
        .iter()
        .enumerate()
        .filter(|(n, _)| !drop[*n])
        .map(|(n, l)| replace[n].as_deref().unwrap_or(l))
        .collect();
    check_toml(old, &new, |state| {
        let taken: Vec<(Option<String>, Option<toml::Value>)> = renames
            .iter()
            .map(|(from, to)| (to.clone(), state.remove(from)))
            .collect();
        for (to, value) in taken {
            if let (Some(to), Some(value)) = (to, value) {
                state.insert(to, value);
            }
        }
        Some(())
    })?;
    Ok(new)
}

/// The path and position in a trust key `<hooks.json path>:pre_tool_use:<group>:<handler>`.
fn trust_position(h: &Header) -> Option<(&str, Position)> {
    if h.array || h.segments.len() != 3 || h.segments[0] != "hooks" || h.segments[1] != "state" {
        return None;
    }
    let mut parts = h.segments[2].rsplitn(4, ':');
    let handler = parts.next()?.parse().ok()?;
    let group = parts.next()?.parse().ok()?;
    if parts.next()? != "pre_tool_use" {
        return None;
    }
    Some((parts.next()?, (group, handler)))
}

/// Parses both texts and requires the new one to equal the old one with `change` applied to its
/// `hooks.state` table, so that a text edit that went wrong is never written.
fn check_toml(
    old: &str,
    new: &str,
    change: impl FnOnce(&mut toml::Table) -> Option<()>,
) -> Result<(), String> {
    let mut want: toml::Table =
        toml::from_str(old).map_err(|e| format!("not valid TOML ({})", one_line(&e)))?;
    let state = want
        .entry("hooks")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
        .and_then(|hooks| {
            hooks
                .entry("state")
                .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                .as_table_mut()
        })
        .ok_or("`hooks.state` is not a table")?;
    change(state).ok_or("a `hooks.state` entry is not a table")?;
    let mut got: toml::Table = toml::from_str(new).map_err(|e| {
        format!(
            "the edit by text would make it invalid ({}); change it by hand",
            one_line(&e)
        )
    })?;
    prune_empty(&mut want);
    prune_empty(&mut got);
    if got != want {
        return Err(
            "the edit by text would change more than the trust entry; change it by hand".into(),
        );
    }
    Ok(())
}

/// Drops `hooks.state` and `hooks` when they are empty tables: whether an empty table is written
/// out (`[hooks.state]`) or only implied by its subtables does not change what Codex reads.
fn prune_empty(table: &mut toml::Table) {
    let Some(hooks) = table.get_mut("hooks").and_then(toml::Value::as_table_mut) else {
        return;
    };
    if hooks
        .get("state")
        .and_then(toml::Value::as_table)
        .is_some_and(toml::Table::is_empty)
    {
        hooks.remove("state");
    }
    if hooks.is_empty() {
        table.remove("hooks");
    }
}

fn one_line(e: &toml::de::Error) -> String {
    e.message().to_string()
}

/// A table header line: `[a.b."c"]` or `[[a.b]]`, with an optional comment after it.
#[derive(Debug, PartialEq)]
struct Header {
    line: usize,
    segments: Vec<String>,
    array: bool,
    /// Byte offset in the line just after the closing bracket(s).
    end: usize,
    indent: usize,
}

/// The table headers of a TOML file, skipping lines inside multi-line strings.
fn headers(lines: &[&str]) -> Vec<Header> {
    let mut out = Vec::new();
    let mut in_string: Option<&str> = None;
    for (n, line) in lines.iter().enumerate() {
        if let Some(delimiter) = in_string {
            if line.matches(delimiter).count() % 2 == 1 {
                in_string = None;
            }
            continue;
        }
        if let Some(mut header) = parse_header(line) {
            header.line = n;
            out.push(header);
            continue;
        }
        in_string = ["\"\"\"", "'''"]
            .into_iter()
            .find(|d| line.matches(d).count() % 2 == 1);
    }
    out
}

fn parse_header(line: &str) -> Option<Header> {
    let body = line.trim_end_matches(['\n', '\r']);
    let rest = body.trim_start_matches([' ', '\t']);
    let indent = body.len() - rest.len();
    let array = rest.starts_with("[[");
    let open = if array { 2 } else { 1 };
    if !rest.starts_with('[') {
        return None;
    }
    let inner = &rest[open..];
    let bytes = inner.as_bytes();
    let mut i = 0;
    let mut segments = Vec::new();
    loop {
        while matches!(bytes.get(i), Some(b' ' | b'\t')) {
            i += 1;
        }
        let (segment, next) = match bytes.get(i)? {
            b'"' => basic_string(inner, i)?,
            b'\'' => {
                let len = inner[i + 1..].find('\'')?;
                (inner[i + 1..i + 1 + len].to_string(), i + len + 2)
            }
            _ => {
                let len = inner[i..]
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
                    .count();
                if len == 0 {
                    return None;
                }
                (inner[i..i + len].to_string(), i + len)
            }
        };
        segments.push(segment);
        i = next;
        while matches!(bytes.get(i), Some(b' ' | b'\t')) {
            i += 1;
        }
        match bytes.get(i)? {
            b'.' => i += 1,
            b']' => break,
            _ => return None,
        }
    }
    let close = if array { "]]" } else { "]" };
    if !inner[i..].starts_with(close) {
        return None;
    }
    i += close.len();
    let tail = inner[i..].trim_start();
    if !(tail.is_empty() || tail.starts_with('#')) {
        return None;
    }
    Some(Header {
        line: 0,
        segments,
        array,
        end: indent + open + i,
        indent,
    })
}

/// A TOML basic string starting at `start` (the opening quote): its value and the offset after
/// the closing quote.
fn basic_string(text: &str, start: usize) -> Option<(String, usize)> {
    let mut out = String::new();
    let mut chars = text[start + 1..].char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, start + 1 + i + 1)),
            '\\' => {
                let (_, e) = chars.next()?;
                match e {
                    'b' => out.push('\u{8}'),
                    't' => out.push('\t'),
                    'n' => out.push('\n'),
                    'f' => out.push('\u{c}'),
                    'r' => out.push('\r'),
                    'e' => out.push('\u{1b}'),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'u' | 'U' => {
                        let len = if e == 'u' { 4 } else { 8 };
                        let hex: String =
                            (0..len).filter_map(|_| chars.next()).map(|x| x.1).collect();
                        out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                    }
                    _ => return None,
                }
            }
            _ => out.push(c),
        }
    }
    None
}

fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => {
                out.push_str(&format!("\\u{:04X}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// True when the line assigns the bare key `key`.
fn assigns(line: &str, key: &str) -> bool {
    line.trim_start()
        .strip_prefix(key)
        .is_some_and(|rest| rest.trim_start().starts_with('='))
}

fn blank_or_comment(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: &str = "/h/.local/bin/berth hook claude";

    #[test]
    fn recognises_berth_hook_commands() {
        assert!(is_berth_hook("/h/.local/bin/berth hook claude", "claude"));
        assert!(is_berth_hook("berth hook codex", "codex"));
        assert!(is_berth_hook("'/a b/berth'  hook  claude ", "claude"));
        assert!(!is_berth_hook("/h/berth hook codex", "claude"));
        assert!(!is_berth_hook("/h/notberth hook claude", "claude"));
        assert!(!is_berth_hook("berth status", "claude"));
        assert!(!is_berth_hook("hook claude", "claude"));
    }

    #[test]
    fn adds_a_group_to_empty_hooks_in_claude_code_form() {
        let old =
            "{\n  \"env\": {\n    \"A\": \"1\"\n  },\n  \"hooks\": {},\n  \"theme\": \"x\"\n}\n";
        let new = add_hook(Some(old), "claude", CLAUDE).unwrap();
        assert_eq!(
            new,
            "{\n  \"env\": {\n    \"A\": \"1\"\n  },\n  \"hooks\": {\n    \"PreToolUse\": [\n      {\n        \"matcher\": \"Bash\",\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"/h/.local/bin/berth hook claude\",\n            \"timeout\": 10\n          }\n        ]\n      }\n    ]\n  },\n  \"theme\": \"x\"\n}\n"
        );
        assert_eq!(add_hook(Some(&new), "claude", CLAUDE).unwrap(), new);
        let removed = remove_hook(&new, "claude").unwrap().unwrap();
        assert_eq!(removed.text, old);
        assert_eq!(removed.handlers, [(0, 0)]);
        assert_eq!(removed.groups, [0]);
    }

    #[test]
    fn creates_a_missing_file_and_keeps_a_file_that_needs_nothing() {
        let new = add_hook(None, "codex", "/b/berth hook codex").unwrap();
        assert!(new.starts_with("{\n  \"hooks\": {\n    \"PreToolUse\": ["));
        let tabbed = "{\n\t\"hooks\": {\"PreToolUse\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"/b/berth hook codex\"}]}]}}";
        assert_eq!(
            add_hook(Some(tabbed), "codex", "/b/berth hook codex").unwrap(),
            tabbed
        );
    }

    #[test]
    fn updates_the_path_of_an_older_entry_in_place() {
        let old = r#"{"hooks": {"PreToolUse": [
            {"matcher": "Bash", "hooks": [{"type": "command", "command": "true"}, {"type": "command", "command": "/old/berth hook claude", "timeout": 5}]}]}}"#;
        let new: Value =
            serde_json::from_str(&add_hook(Some(old), "claude", CLAUDE).unwrap()).unwrap();
        let handlers = &new["hooks"]["PreToolUse"][0]["hooks"];
        assert_eq!(new["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        assert_eq!(handlers[1]["command"], CLAUDE);
        assert_eq!(handlers[1]["timeout"], 5);
        assert_eq!(handlers[0]["command"], "true");
    }

    #[test]
    fn refuses_files_of_another_shape() {
        assert!(add_hook(Some("[]"), "claude", CLAUDE).is_err());
        assert!(add_hook(Some("{\"hooks\": []}"), "claude", CLAUDE).is_err());
        assert!(add_hook(Some("{\"hooks\": {\"PreToolUse\": {}}}"), "claude", CLAUDE).is_err());
        assert!(add_hook(Some("{"), "claude", CLAUDE).is_err());
    }

    #[test]
    fn removal_keeps_other_hooks_and_reports_moved_positions() {
        let old = r#"{"hooks": {"PreToolUse": [
            {"matcher": "Edit", "hooks": [{"type": "command", "command": "a"}]},
            {"matcher": "Bash", "hooks": [{"type": "command", "command": "/x/berth hook codex"}]},
            {"matcher": "Bash", "hooks": [{"type": "command", "command": "b"}, {"type": "command", "command": "berth hook codex"}, {"type": "command", "command": "c"}]}
        ], "Stop": [{"hooks": [{"type": "command", "command": "berth hook codex"}]}]}}"#;
        let removed = remove_hook(old, "codex").unwrap().unwrap();
        assert_eq!(removed.handlers, [(1, 0), (2, 1)]);
        assert_eq!(removed.groups, [1]);
        assert_eq!(removed.moved((0, 0)), Some((0, 0)));
        assert_eq!(removed.moved((1, 0)), None);
        assert_eq!(removed.moved((2, 0)), Some((1, 0)));
        assert_eq!(removed.moved((2, 1)), None);
        assert_eq!(removed.moved((2, 2)), Some((1, 1)));
        assert_eq!(removed.moved((7, 0)), Some((6, 0)));
        let new: Value = serde_json::from_str(&removed.text).unwrap();
        assert_eq!(new["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        assert_eq!(
            new["hooks"]["Stop"][0]["hooks"][0]["command"],
            "berth hook codex"
        );
        assert_eq!(remove_hook(&removed.text, "codex").unwrap(), None);
        assert_eq!(remove_hook("{}", "codex").unwrap(), None);
    }

    const AGY: &str = "/h/.local/bin/berth hook antigravity";

    /// A `hooks.json` with another named hook, in the two-space form with a trailing newline.
    const AGY_FILE: &str = "{\n  \"lint\": {\n    \"PostToolUse\": [\n      {\n        \"matcher\": \"run_command\",\n        \"hooks\": [\n          {\n            \"command\": \"./lint.sh\"\n          }\n        ]\n      }\n    ]\n  }\n}\n";

    #[test]
    fn adds_the_named_antigravity_hook_after_the_others_and_removes_it_byte_for_byte() {
        let new = add_antigravity_hook(Some(AGY_FILE), AGY).unwrap();
        let doc: Value = serde_json::from_str(&new).unwrap();
        let keys: Vec<&String> = doc.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["lint", "berth"]);
        assert_eq!(
            doc["berth"],
            json!({
                "PreToolUse": [{"matcher": "run_command",
                                "hooks": [{"type": "command", "command": AGY, "timeout": 10}]}],
                "SessionStart": [{"type": "command", "command": AGY, "timeout": 10}],
            })
        );
        assert!(new.starts_with(&AGY_FILE[..AGY_FILE.len() - 3]), "{new}");
        assert_eq!(add_antigravity_hook(Some(&new), AGY).unwrap(), new);
        assert_eq!(remove_antigravity_hook(&new).unwrap().unwrap(), AGY_FILE);
        assert_eq!(remove_antigravity_hook(AGY_FILE).unwrap(), None);
    }

    #[test]
    fn creates_an_antigravity_file_and_leaves_an_empty_object_behind() {
        let new = add_antigravity_hook(None, AGY).unwrap();
        assert!(
            new.starts_with("{\n  \"berth\": {\n    \"PreToolUse\": ["),
            "{new}"
        );
        assert_eq!(remove_antigravity_hook(&new).unwrap().unwrap(), "{}\n");
    }

    #[test]
    fn updates_an_older_antigravity_entry_in_place_and_completes_it() {
        let old = r#"{"berth": {"enabled": false, "PreToolUse": [{"matcher": "run_command", "hooks": [{"command": "audit"}, {"command": "/old/berth hook antigravity", "timeout": 5}]}]}}"#;
        let new: Value =
            serde_json::from_str(&add_antigravity_hook(Some(old), AGY).unwrap()).unwrap();
        let entry = &new["berth"];
        assert_eq!(entry["enabled"], false);
        let handlers = &entry["PreToolUse"][0]["hooks"];
        assert_eq!(handlers[0]["command"], "audit");
        assert_eq!(handlers[1]["command"], AGY);
        assert_eq!(handlers[1]["timeout"], 5);
        assert_eq!(entry["PreToolUse"].as_array().unwrap().len(), 1);
        assert_eq!(entry["SessionStart"][0]["command"], AGY);
        // The handler someone added to berth's hook stays when berth's own handlers go.
        let removed: Value =
            serde_json::from_str(&remove_antigravity_hook(&new.to_string()).unwrap().unwrap())
                .unwrap();
        assert_eq!(
            removed,
            json!({"berth": {"enabled": false, "PreToolUse": [
                {"matcher": "run_command", "hooks": [{"command": "audit"}]}]}})
        );
    }

    #[test]
    fn refuses_a_berth_hook_of_someone_else_and_files_of_another_shape() {
        let foreign = r#"{"berth": {"PreToolUse": [{"matcher": "*", "hooks": [{"command": "berth-audit"}]}]}}"#;
        let err = add_antigravity_hook(Some(foreign), AGY).unwrap_err();
        assert!(
            err.contains("does not run `berth hook antigravity`"),
            "{err}"
        );
        assert!(add_antigravity_hook(Some(r#"{"berth": true}"#), AGY).is_err());
        assert!(add_antigravity_hook(Some(r#"{"berth": {}}"#), AGY).is_err());
        assert_eq!(remove_antigravity_hook(foreign).unwrap(), None);
        assert!(add_antigravity_hook(Some("[]"), AGY).is_err());
        assert!(add_antigravity_hook(Some("{"), AGY).is_err());
        let bad_list = r#"{"berth": {"PreToolUse": [{"hooks": [{"command": "berth hook antigravity"}]}], "SessionStart": {}}}"#;
        assert!(add_antigravity_hook(Some(bad_list), AGY).is_err());
    }

    const STALE: &str = "model = \"m\"\n# trust\n[hooks.state]\n\n[hooks.state.\"/c/hooks.json:pre_tool_use:0:0\"]\ntrusted_hash = \"sha256:old\"\n\n[hooks.state.\"/c/hooks.json:stop:0:0\"]\ntrusted_hash = \"sha256:s\"\n\n[projects.\"/p\"]\ntrust_level = \"trusted\"\n";

    #[test]
    fn replaces_the_hash_of_a_stale_table() {
        let new = set_trust(STALE, "/c/hooks.json:pre_tool_use:0:0", "sha256:new").unwrap();
        assert_eq!(new, STALE.replace("sha256:old", "sha256:new"));
        assert_eq!(
            set_trust(&new, "/c/hooks.json:pre_tool_use:0:0", "sha256:new").unwrap(),
            new
        );
    }

    #[test]
    fn appends_a_new_table_and_removes_it_byte_for_byte() {
        let key = "/c/hooks.json:pre_tool_use:1:0";
        let new = set_trust(STALE, key, "sha256:b").unwrap();
        assert_eq!(
            new,
            format!("{STALE}\n[hooks.state.\"{key}\"]\ntrusted_hash = \"sha256:b\"\n")
        );
        let removed = Removed {
            handlers: vec![(1, 0)],
            groups: vec![1],
            ..Removed::default()
        };
        let ours = |p: &str| p == "/c/hooks.json";
        assert_eq!(rekey_trust(&new, &ours, &removed).unwrap(), STALE);
        assert_eq!(
            set_trust("", key, "h").unwrap(),
            format!("[hooks.state.\"{key}\"]\ntrusted_hash = \"h\"\n")
        );
    }

    #[test]
    fn removes_the_only_trust_table_byte_for_byte() {
        let key = "/c/hooks.json:pre_tool_use:0:0";
        let removed = Removed {
            handlers: vec![(0, 0)],
            groups: vec![0],
            ..Removed::default()
        };
        let ours = |p: &str| p == "/c/hooks.json";
        for old in ["model = \"m\"\n", "", "[hooks.state]\n"] {
            let new = set_trust(old, key, "sha256:b").unwrap();
            assert_eq!(rekey_trust(&new, &ours, &removed).unwrap(), old);
        }
    }

    #[test]
    fn removes_a_table_in_the_middle_and_renames_the_ones_after_it() {
        let text = "[hooks.state.\"/c/hooks.json:pre_tool_use:0:0\"]\ntrusted_hash = \"a\"\n\n[hooks.state.\"/c/hooks.json:pre_tool_use:1:0\"]\ntrusted_hash = \"berth\"\n\n# user hook\n[hooks.state.\"/c/hooks.json:pre_tool_use:2:0\"] # note\ntrusted_hash = \"c\"\n\n[hooks.state.\"/other/hooks.json:pre_tool_use:2:0\"]\ntrusted_hash = \"d\"\n";
        let removed = Removed {
            handlers: vec![(1, 0)],
            groups: vec![1],
            ..Removed::default()
        };
        let ours = |p: &str| p == "/c/hooks.json";
        assert_eq!(
            rekey_trust(text, &ours, &removed).unwrap(),
            "[hooks.state.\"/c/hooks.json:pre_tool_use:0:0\"]\ntrusted_hash = \"a\"\n\n# user hook\n[hooks.state.\"/c/hooks.json:pre_tool_use:1:0\"] # note\ntrusted_hash = \"c\"\n\n[hooks.state.\"/other/hooks.json:pre_tool_use:2:0\"]\ntrusted_hash = \"d\"\n"
        );
    }

    #[test]
    fn refuses_text_edits_it_cannot_make_safely() {
        let dotted = "[hooks.state]\n\"/c/hooks.json:pre_tool_use:0:0\".trusted_hash = \"x\"\n";
        assert!(set_trust(dotted, "/c/hooks.json:pre_tool_use:0:0", "y").is_err());
        assert!(set_trust("a = [", "k", "h").is_err());
        let in_string = "s = \"\"\"\n[hooks.state.\"k\"]\ntrusted_hash = \"x\"\n\"\"\"\n";
        let new = set_trust(in_string, "k", "y").unwrap();
        assert!(new.starts_with(in_string), "{new}");
    }

    #[test]
    fn parses_table_headers() {
        let h = parse_header("  [ hooks . 'state' . \"a\\\"b\" ] # c\n").unwrap();
        assert_eq!(h.segments, ["hooks", "state", "a\"b"]);
        assert_eq!(h.indent, 2);
        assert!(parse_header("[[x.y]]\n").unwrap().array);
        assert!(parse_header("[1, 2],\n").is_none());
        assert!(parse_header("[\"a\", \"b\"]\n").is_none());
        assert!(parse_header("x = 1\n").is_none());
    }
}
