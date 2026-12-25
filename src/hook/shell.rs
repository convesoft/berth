//! A parser for the bash command language, enough to find every simple command in a command
//! string with the byte offsets of its words, and to say whether it sits where a prefix can be
//! inserted without changing what the rest of the string does. It never runs anything.
//!
//! What it does not know (`coproc`, extended globs, a closing keyword missing) is a parse error;
//! the caller then falls back to looking for heavy programs in the bare words.

use std::collections::HashSet;

/// One word of a simple command, without redirections.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub start: usize,
    pub end: usize,
    /// The word with quoting removed; expansions are kept as written.
    pub text: String,
    /// False when the word holds an expansion or substitution: `text` is then not what runs.
    pub literal: bool,
    /// A shell variable assignment (`NAME=value`, the name unquoted).
    pub assign: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// In a list, pipeline, subshell or brace group: inserting a word there is safe.
    Open,
    /// Inside a construct the hook does not rewrite.
    Closed(Construct),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Construct {
    Substitution,
    Backquote,
    ProcessSubstitution,
    Loop,
    If,
    Case,
    Function,
    HereDocument,
}

/// The directory a command runs in, relative to where the string starts: the arguments of the
/// `cd` commands before it, in order. `lost` when a `cd` went somewhere the hook cannot tell.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dir {
    pub cds: Vec<String>,
    pub lost: bool,
}

#[derive(Debug, Clone)]
pub struct Simple {
    pub words: Vec<Word>,
    pub place: Place,
    /// Under the `time` keyword, which stays in front of the prefix.
    pub time: bool,
    pub dir: Dir,
    pub pipeline: usize,
    pub stage: usize,
}

/// A here-document attached to a simple command; `body` are byte offsets.
#[derive(Debug, Clone)]
pub struct HereDoc {
    pub owner: usize,
    pub body: (usize, usize),
}

#[derive(Debug, Clone, Default)]
pub struct Script {
    pub simples: Vec<Simple>,
    pub heredocs: Vec<HereDoc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error;

pub fn parse(s: &str) -> Result<Script, Error> {
    parse_range(s, 0, s.len())
}

/// Parses `s[start..end]`; offsets in the result refer to `s`.
pub fn parse_range(s: &str, start: usize, end: usize) -> Result<Script, Error> {
    let bytes = s.as_bytes().get(..end).ok_or(Error)?;
    let mut p = Parser {
        s: bytes,
        pos: start,
        depth: 0,
        backquote: 0,
        script: Script::default(),
        pending: Vec::new(),
        pipelines: 0,
        nested: HashSet::new(),
    };
    p.list(Place::Open, Stop::Eof, &Dir::default())?;
    Ok(p.script)
}

/// Nesting deeper than this is refused rather than risking the stack.
const MAX_DEPTH: usize = 48;

const META: &[u8] = b" \t\n;&|()<>";

#[derive(Clone, Copy)]
enum Stop<'k> {
    Eof,
    Paren,
    Backquote,
    Words(&'k [&'k str]),
    CaseItem,
}

struct Pending {
    delim: Vec<u8>,
    /// The delimiter is unquoted, so the shell expands the body.
    expands: bool,
    place: Place,
    dir: Dir,
    strip_tabs: bool,
    owner: Option<usize>,
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
    depth: usize,
    backquote: usize,
    script: Script,
    pending: Vec<Pending>,
    pipelines: usize,
    /// Where `((` is known to open nested subshells, so that nesting does not multiply the work.
    nested: HashSet<usize>,
}

enum Cd {
    To(String),
    Lost,
}

fn close(place: Place, construct: Construct) -> Place {
    match place {
        Place::Open => Place::Closed(construct),
        closed => closed,
    }
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }

    fn peek_at(&self, n: usize) -> Option<u8> {
        self.s.get(self.pos + n).copied()
    }

    fn rest(&self) -> &[u8] {
        self.s.get(self.pos..).unwrap_or(&[])
    }

    fn eof(&self) -> bool {
        self.pos >= self.s.len()
    }

    fn enter(&mut self) -> Result<(), Error> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(Error);
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    fn expect(&mut self, c: u8) -> Result<(), Error> {
        if self.peek() == Some(c) {
            self.pos += 1;
            Ok(())
        } else {
            Err(Error)
        }
    }

    /// The plain word at the cursor, if it has no quoting or expansion; used for keywords.
    fn peek_word(&self) -> Option<&str> {
        let rest = self.rest();
        let len = rest
            .iter()
            .position(|c| META.contains(c))
            .unwrap_or(rest.len());
        let word = &rest[..len];
        if word.is_empty() || word.iter().any(|c| b"'\"\\$`".contains(c)) {
            return None;
        }
        std::str::from_utf8(word).ok()
    }

    fn at_word(&self, word: &str) -> bool {
        self.peek_word() == Some(word)
    }

    fn expect_word(&mut self, word: &str) -> Result<(), Error> {
        if self.at_word(word) {
            self.pos += word.len();
            Ok(())
        } else {
            Err(Error)
        }
    }

    /// Blanks and line continuations.
    fn skip_blanks(&mut self) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t') => self.pos += 1,
                Some(b'\\') if self.peek_at(1) == Some(b'\n') => self.pos += 2,
                _ => return,
            }
        }
    }

    fn skip_comment(&mut self) {
        while let Some(c) = self.peek() {
            // A backquote ends the substitution around the comment, and so the comment.
            if c == b'\n' || (c == b'`' && self.backquote > 0) {
                break;
            }
            self.pos += 1;
        }
    }

    /// Blanks, comments and newlines, reading the bodies of pending here-documents.
    fn skip_separators(&mut self) -> Result<(), Error> {
        loop {
            self.skip_blanks();
            match self.peek() {
                Some(b'#') => self.skip_comment(),
                Some(b'\n') => self.newline()?,
                _ => return Ok(()),
            }
        }
    }

    /// Consumes a newline token; the here-documents of the line start after it.
    fn newline(&mut self) -> Result<(), Error> {
        self.pos += 1;
        for heredoc in std::mem::take(&mut self.pending) {
            self.read_body(heredoc)?;
        }
        Ok(())
    }

    fn read_body(&mut self, heredoc: Pending) -> Result<(), Error> {
        let start = self.pos;
        let end;
        loop {
            let line_start = self.pos;
            let line_end = self.s[line_start..]
                .iter()
                .position(|c| *c == b'\n')
                .map_or(self.s.len(), |i| line_start + i);
            let mut line = &self.s[line_start..line_end];
            if heredoc.strip_tabs {
                while let [b'\t', rest @ ..] = line {
                    line = rest;
                }
            }
            if line == heredoc.delim.as_slice() {
                end = line_start;
                self.pos = (line_end + 1).min(self.s.len());
                break;
            }
            if line_end >= self.s.len() {
                end = self.s.len();
                self.pos = end;
                break;
            }
            self.pos = line_end + 1;
        }
        if let Some(owner) = heredoc.owner {
            self.script.heredocs.push(HereDoc {
                owner,
                body: (start, end),
            });
        }
        if heredoc.expands {
            let backquote = std::mem::take(&mut self.backquote);
            let result = self.expansions(start, end, heredoc.place, &heredoc.dir);
            self.backquote = backquote;
            result?;
        }
        Ok(())
    }

    /// The substitutions between `start` and `end`, where quotes are plain characters. The
    /// cursor stays.
    fn expansions(
        &mut self,
        start: usize,
        end: usize,
        place: Place,
        dir: &Dir,
    ) -> Result<(), Error> {
        let after = std::mem::replace(&mut self.pos, start);
        let all = self.s;
        self.s = &all[..end];
        while let Some(c) = self.peek() {
            match c {
                b'\\' => self.pos += 2,
                b'$' => {
                    self.dollar(place, dir, &mut Vec::new(), true)?;
                }
                b'`' if self.backquote > 0 => return Err(Error),
                b'`' => self.backquoted(place, dir)?,
                _ => self.pos += 1,
            }
        }
        self.s = all;
        self.pos = after;
        Ok(())
    }

    fn at_stop(&self, stop: Stop) -> bool {
        match stop {
            Stop::Eof => self.eof(),
            Stop::Paren => self.peek() == Some(b')'),
            Stop::Backquote => self.peek() == Some(b'`'),
            Stop::Words(words) => self.peek_word().is_some_and(|w| words.contains(&w)),
            Stop::CaseItem => {
                self.rest().starts_with(b";;")
                    || self.rest().starts_with(b";&")
                    || self.at_word("esac")
            }
        }
    }

    fn list(&mut self, place: Place, stop: Stop, dir: &Dir) -> Result<(), Error> {
        self.enter()?;
        let mut dir = dir.clone();
        loop {
            self.skip_separators()?;
            if self.at_stop(stop) {
                break;
            }
            if self.eof() {
                return Err(Error);
            }
            let cd = self.pipeline(place, &dir)?;
            self.skip_blanks();
            if self.peek() == Some(b'#') {
                self.skip_comment();
            }
            let mut apply = true;
            match self.peek() {
                Some(b'\n') => self.newline()?,
                Some(b';') if matches!(self.peek_at(1), Some(b';' | b'&')) => {
                    if !matches!(stop, Stop::CaseItem) {
                        return Err(Error);
                    }
                }
                Some(b';') => self.pos += 1,
                Some(b'&') if self.peek_at(1) == Some(b'&') => self.pos += 2,
                Some(b'&') => {
                    // A `cd` sent to the background changes nothing for what follows.
                    self.pos += 1;
                    apply = false;
                }
                Some(b'|') if self.peek_at(1) == Some(b'|') => self.pos += 2,
                _ if self.eof() || self.at_stop(stop) => {}
                _ => return Err(Error),
            }
            if apply {
                match cd {
                    Some(Cd::To(target)) => dir.cds.push(target),
                    Some(Cd::Lost) => dir.lost = true,
                    None => {}
                }
            }
        }
        self.leave();
        Ok(())
    }

    fn pipeline(&mut self, place: Place, dir: &Dir) -> Result<Option<Cd>, Error> {
        let mut time = false;
        loop {
            self.skip_blanks();
            if self.at_word("time") {
                self.pos += 4;
                time = true;
                self.skip_blanks();
                if self.at_word("-p") {
                    self.pos += 2;
                    self.skip_blanks();
                }
                if self.at_word("--") {
                    self.pos += 2;
                }
            } else if self.at_word("!") {
                self.pos += 1;
            } else {
                break;
            }
        }
        let id = self.pipelines;
        self.pipelines += 1;
        let mut stage = 0;
        let mut only;
        loop {
            let simple = self.command(place, dir, id, stage, time)?;
            only = if stage == 0 { simple } else { None };
            self.skip_blanks();
            if self.peek() == Some(b'|') && self.peek_at(1) != Some(b'|') {
                self.pos += 1;
                if self.peek() == Some(b'&') {
                    self.pos += 1;
                }
                self.skip_separators()?;
                stage += 1;
                continue;
            }
            break;
        }
        Ok(only.and_then(|i| cd_of(&self.script.simples[i].words)))
    }

    /// One command of a pipeline; the index of the simple command, if it is one.
    fn command(
        &mut self,
        place: Place,
        dir: &Dir,
        pipeline: usize,
        stage: usize,
        time: bool,
    ) -> Result<Option<usize>, Error> {
        self.skip_blanks();
        if self.peek() == Some(b'(') {
            if self.peek_at(1) != Some(b'(') || !self.arithmetic(place, dir)? {
                self.pos += 1;
                self.list(place, Stop::Paren, dir)?;
                self.expect(b')')?;
            }
            self.redirections(place, dir)?;
            return Ok(None);
        }
        if let Some(word) = self.peek_word() {
            match word {
                "{" => {
                    self.pos += 1;
                    self.list(place, Stop::Words(&["}"]), dir)?;
                    self.expect_word("}")?;
                }
                "if" => {
                    self.pos += 2;
                    let p = close(place, Construct::If);
                    self.list(p, Stop::Words(&["then"]), dir)?;
                    self.expect_word("then")?;
                    loop {
                        self.list(p, Stop::Words(&["elif", "else", "fi"]), dir)?;
                        if self.at_word("elif") {
                            self.pos += 4;
                            self.list(p, Stop::Words(&["then"]), dir)?;
                            self.expect_word("then")?;
                        } else if self.at_word("else") {
                            self.pos += 4;
                            self.list(p, Stop::Words(&["fi"]), dir)?;
                            self.expect_word("fi")?;
                            break;
                        } else {
                            self.expect_word("fi")?;
                            break;
                        }
                    }
                }
                "while" | "until" => {
                    self.pos += word.len();
                    let p = close(place, Construct::Loop);
                    self.list(p, Stop::Words(&["do"]), dir)?;
                    self.expect_word("do")?;
                    self.list(p, Stop::Words(&["done"]), dir)?;
                    self.expect_word("done")?;
                }
                "for" | "select" => {
                    self.pos += word.len();
                    let p = close(place, Construct::Loop);
                    self.skip_blanks();
                    if self.rest().starts_with(b"((") {
                        if !self.arithmetic(p, dir)? {
                            return Err(Error);
                        }
                    } else {
                        self.word(p, dir)?;
                        self.skip_separators()?;
                        if self.at_word("in") {
                            self.pos += 2;
                            loop {
                                self.skip_blanks();
                                match self.peek() {
                                    None | Some(b';' | b'\n') => break,
                                    _ => {
                                        self.word(p, dir)?;
                                    }
                                }
                            }
                        }
                    }
                    self.skip_blanks();
                    if self.peek() == Some(b';') {
                        self.pos += 1;
                    }
                    self.skip_separators()?;
                    self.expect_word("do")?;
                    self.list(p, Stop::Words(&["done"]), dir)?;
                    self.expect_word("done")?;
                }
                "case" => {
                    self.pos += 4;
                    self.case(close(place, Construct::Case), dir)?;
                }
                "function" => {
                    self.pos += 8;
                    self.skip_blanks();
                    self.word(place, dir)?;
                    self.skip_blanks();
                    if self.peek() == Some(b'(') {
                        self.pos += 1;
                        self.skip_blanks();
                        self.expect(b')')?;
                    }
                    self.skip_separators()?;
                    self.command(
                        close(place, Construct::Function),
                        dir,
                        pipeline,
                        stage,
                        time,
                    )?;
                    return Ok(None);
                }
                "[[" => {
                    self.pos += 2;
                    self.condition(place, dir)?;
                }
                "then" | "else" | "elif" | "fi" | "do" | "done" | "esac" | "}" | "coproc" => {
                    return Err(Error);
                }
                _ => {
                    if self.function_name() {
                        self.skip_separators()?;
                        self.command(
                            close(place, Construct::Function),
                            dir,
                            pipeline,
                            stage,
                            time,
                        )?;
                        return Ok(None);
                    }
                    return self.simple(place, dir, pipeline, stage, time).map(Some);
                }
            }
            self.redirections(place, dir)?;
            return Ok(None);
        }
        self.simple(place, dir, pipeline, stage, time).map(Some)
    }

    /// `name ( )` at the cursor: consumes it and says so.
    fn function_name(&mut self) -> bool {
        let rest = self.rest();
        let name_len = rest
            .iter()
            .position(|c| META.contains(c))
            .unwrap_or(rest.len());
        if name_len == 0 || rest[..name_len].contains(&b'=') {
            return false;
        }
        let mut i = name_len;
        while matches!(rest.get(i), Some(b' ' | b'\t')) {
            i += 1;
        }
        if rest.get(i) != Some(&b'(') {
            return false;
        }
        i += 1;
        while matches!(rest.get(i), Some(b' ' | b'\t')) {
            i += 1;
        }
        if rest.get(i) != Some(&b')') {
            return false;
        }
        self.pos += i + 1;
        true
    }

    fn case(&mut self, place: Place, dir: &Dir) -> Result<(), Error> {
        self.skip_blanks();
        self.word(place, dir)?;
        self.skip_separators()?;
        self.expect_word("in")?;
        loop {
            self.skip_separators()?;
            if self.at_word("esac") {
                self.pos += 4;
                return Ok(());
            }
            if self.eof() {
                return Err(Error);
            }
            if self.peek() == Some(b'(') {
                self.pos += 1;
            }
            loop {
                self.skip_blanks();
                self.word(place, dir)?;
                self.skip_blanks();
                if self.peek() == Some(b'|') {
                    self.pos += 1;
                    continue;
                }
                break;
            }
            self.expect(b')')?;
            self.list(place, Stop::CaseItem, dir)?;
            let rest = self.rest();
            if rest.starts_with(b";;&") {
                self.pos += 3;
            } else if rest.starts_with(b";;") || rest.starts_with(b";&") {
                self.pos += 2;
            }
        }
    }

    /// The inside of `[[ ... ]]`, whose operators are not shell operators.
    fn condition(&mut self, place: Place, dir: &Dir) -> Result<(), Error> {
        loop {
            self.skip_separators()?;
            if self.at_word("]]") {
                self.pos += 2;
                return Ok(());
            }
            match self.peek() {
                None => return Err(Error),
                Some(b'(' | b')' | b'<' | b'>' | b'&' | b'|' | b';') => self.pos += 1,
                Some(_) => {
                    self.word(place, dir)?;
                }
            }
        }
    }

    /// At `((`: consumes `((...))` and says so, or stays there when these are nested subshells.
    /// As in bash, it is arithmetic only when the `)` that closes the second `(` is directly
    /// followed by another one.
    fn arithmetic(&mut self, place: Place, dir: &Dir) -> Result<bool, Error> {
        let start = self.pos;
        if self.nested.contains(&start) {
            return Ok(false);
        }
        let simples = self.script.simples.len();
        let heredocs = self.script.heredocs.len();
        let pipelines = self.pipelines;
        self.pos += 2;
        self.enter()?;
        self.balanced(b'(', b')', false, place, dir)?;
        self.leave();
        if self.peek() == Some(b')') {
            self.pos += 1;
            return Ok(true);
        }
        // Read it again as commands.
        self.script.simples.truncate(simples);
        self.script.heredocs.truncate(heredocs);
        self.pipelines = pipelines;
        self.pos = start;
        self.nested.insert(start);
        Ok(false)
    }

    /// Text up to and including the `shut` that matches an `open` already consumed, with the
    /// commands of the substitutions in it. `words`: `#` starts a comment and `<(` a process
    /// substitution, as in an array.
    fn balanced(
        &mut self,
        open: u8,
        shut: u8,
        words: bool,
        place: Place,
        dir: &Dir,
    ) -> Result<(), Error> {
        let mut depth = 1;
        while let Some(c) = self.peek() {
            match c {
                _ if c == open => {
                    depth += 1;
                    self.pos += 1;
                }
                _ if c == shut => {
                    depth -= 1;
                    self.pos += 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
                b'\'' => self.single_quoted()?,
                b'"' => {
                    self.pos += 1;
                    self.double_quoted(place, dir, &mut Vec::new())?;
                }
                b'\\' => self.pos += 2,
                b'$' => {
                    self.dollar(place, dir, &mut Vec::new(), false)?;
                }
                b'`' if self.backquote > 0 => return Err(Error),
                b'`' => self.backquoted(place, dir)?,
                b'<' | b'>' if words && self.peek_at(1) == Some(b'(') => {
                    self.word(place, dir)?;
                }
                b'#' if words && b" \t\n(".contains(&self.s[self.pos - 1]) => self.skip_comment(),
                _ => self.pos += 1,
            }
        }
        Err(Error)
    }

    fn redirections(&mut self, place: Place, dir: &Dir) -> Result<(), Error> {
        loop {
            self.skip_blanks();
            let rest = self.rest();
            let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
            match rest.get(digits) {
                Some(b'<' | b'>') if rest.get(digits + 1) != Some(&b'(') => {
                    self.pos += digits;
                    self.redirect(place, dir, None)?;
                }
                Some(b'&') if digits == 0 && rest.get(1) == Some(&b'>') => {
                    self.redirect(place, dir, None)?;
                }
                _ => return Ok(()),
            }
        }
    }

    fn redirect(&mut self, place: Place, dir: &Dir, owner: Option<usize>) -> Result<(), Error> {
        const OPERATORS: &[&[u8]] = &[
            b"<<<", b"<<-", b"&>>", b"<<", b"&>", b">>", b">&", b"<&", b">|", b"<>", b">", b"<",
        ];
        let rest = self.rest();
        let op = OPERATORS
            .iter()
            .find(|op| rest.starts_with(op))
            .ok_or(Error)?;
        self.pos += op.len();
        self.skip_blanks();
        match self.peek() {
            None => return Err(Error),
            Some(c) if META.contains(&c) => return Err(Error),
            _ => {}
        }
        let target = self.word(place, dir)?;
        if *op == b"<<" || *op == b"<<-" {
            let raw = String::from_utf8_lossy(&self.s[target.start..target.end]);
            self.pending.push(Pending {
                delim: target.text.into_bytes(),
                expands: !raw.replace("\\\n", "").contains(['\'', '"', '\\']),
                place,
                dir: dir.clone(),
                strip_tabs: *op == b"<<-",
                owner,
            });
        }
        Ok(())
    }

    fn simple(
        &mut self,
        place: Place,
        dir: &Dir,
        pipeline: usize,
        stage: usize,
        time: bool,
    ) -> Result<usize, Error> {
        // Reserve the index first so that here-documents know their owner and commands nested in
        // the words come after it.
        let index = self.script.simples.len();
        self.script.simples.push(Simple {
            words: Vec::new(),
            place,
            time,
            dir: dir.clone(),
            pipeline,
            stage,
        });
        let mut words = Vec::new();
        loop {
            self.skip_blanks();
            let Some(c) = self.peek() else { break };
            match c {
                b'\n' | b';' | b'|' | b')' => break,
                b'&' if self.peek_at(1) == Some(b'>') => self.redirect(place, dir, Some(index))?,
                b'&' => break,
                b'`' if self.backquote > 0 => break,
                b'<' | b'>' if self.peek_at(1) == Some(b'(') => words.push(self.word(place, dir)?),
                b'<' | b'>' => self.redirect(place, dir, Some(index))?,
                b'(' => return Err(Error),
                b'#' => self.skip_comment(),
                _ => {
                    let word = self.word(place, dir)?;
                    let fd = matches!(self.peek(), Some(b'<' | b'>'))
                        && self.peek_at(1) != Some(b'(')
                        && word.literal
                        && is_fd(&self.s[word.start..word.end]);
                    if fd {
                        self.redirect(place, dir, Some(index))?;
                    } else {
                        words.push(word);
                    }
                }
            }
        }
        self.script.simples[index].words = words;
        Ok(index)
    }

    fn word(&mut self, place: Place, dir: &Dir) -> Result<Word, Error> {
        let start = self.pos;
        let mut text: Vec<u8> = Vec::new();
        let mut literal = true;
        if matches!(self.peek(), Some(b'<' | b'>')) && self.peek_at(1) == Some(b'(') {
            self.pos += 2;
            let place = close(place, Construct::ProcessSubstitution);
            self.substitution(place, Stop::Paren, dir)?;
            self.expect(b')')?;
            literal = false;
        }
        while let Some(c) = self.peek() {
            match c {
                b' ' | b'\t' | b'\n' | b';' | b'&' | b'|' | b'<' | b'>' | b')' => break,
                b'(' => {
                    // `name=(...)` assigns an array; anywhere else `(` ends the word.
                    if is_assignment_prefix(&self.s[start..self.pos]) {
                        let open = self.pos;
                        self.pos += 1;
                        self.balanced(b'(', b')', true, place, dir)?;
                        text.extend_from_slice(&self.s[open..self.pos]);
                        literal = false;
                    } else {
                        break;
                    }
                }
                b'`' if self.backquote > 0 => break,
                b'`' => {
                    self.backquoted(place, dir)?;
                    literal = false;
                }
                b'\\' => {
                    if self.peek_at(1) == Some(b'\n') {
                        self.pos += 2;
                    } else {
                        if let Some(next) = self.peek_at(1) {
                            text.push(next);
                        }
                        self.pos = (self.pos + 2).min(self.s.len());
                    }
                }
                b'\'' => {
                    self.pos += 1;
                    let len = self.rest().iter().position(|c| *c == b'\'').ok_or(Error)?;
                    text.extend_from_slice(&self.s[self.pos..self.pos + len]);
                    self.pos += len + 1;
                }
                b'"' => {
                    self.pos += 1;
                    if !self.double_quoted(place, dir, &mut text)? {
                        literal = false;
                    }
                }
                b'$' => {
                    if !self.dollar(place, dir, &mut text, false)? {
                        literal = false;
                    }
                }
                _ => {
                    text.push(c);
                    self.pos += 1;
                }
            }
        }
        if self.pos == start {
            return Err(Error);
        }
        Ok(Word {
            start,
            end: self.pos,
            text: String::from_utf8_lossy(&text).into_owned(),
            literal,
            assign: is_assignment_prefix_any(&self.s[start..self.pos]),
        })
    }

    /// The commands of a substitution. Its newlines do not start the here-documents of the line
    /// around it, and its own must end within it.
    fn substitution(&mut self, place: Place, stop: Stop, dir: &Dir) -> Result<(), Error> {
        let outer = std::mem::take(&mut self.pending);
        self.list(place, stop, dir)?;
        if !self.pending.is_empty() {
            return Err(Error);
        }
        self.pending = outer;
        Ok(())
    }

    fn backquoted(&mut self, place: Place, dir: &Dir) -> Result<(), Error> {
        self.pos += 1;
        self.backquote += 1;
        let result = self.substitution(close(place, Construct::Backquote), Stop::Backquote, dir);
        self.backquote -= 1;
        result?;
        self.expect(b'`')
    }

    /// After the opening `"`; true when nothing in it expands.
    fn double_quoted(
        &mut self,
        place: Place,
        dir: &Dir,
        text: &mut Vec<u8>,
    ) -> Result<bool, Error> {
        let mut literal = true;
        loop {
            let c = self.peek().ok_or(Error)?;
            match c {
                b'"' => {
                    self.pos += 1;
                    return Ok(literal);
                }
                b'\\' => {
                    match self.peek_at(1) {
                        Some(b'\n') => {}
                        Some(next @ (b'$' | b'`' | b'"' | b'\\')) => text.push(next),
                        Some(next) => {
                            text.push(b'\\');
                            text.push(next);
                        }
                        None => return Err(Error),
                    }
                    self.pos += 2;
                }
                b'$' => {
                    if !self.dollar(place, dir, text, true)? {
                        literal = false;
                    }
                }
                b'`' => {
                    self.backquoted(place, dir)?;
                    literal = false;
                }
                _ => {
                    text.push(c);
                    self.pos += 1;
                }
            }
        }
    }

    /// At a `$`; true when it stays a plain character or a quoted string.
    /// `quoted`: between double quotes or in a here-document, where `$'` and `$"` are text.
    fn dollar(
        &mut self,
        place: Place,
        dir: &Dir,
        text: &mut Vec<u8>,
        quoted: bool,
    ) -> Result<bool, Error> {
        let start = self.pos;
        match self.peek_at(1) {
            Some(b'(') => {
                self.pos += 1;
                if self.peek_at(1) != Some(b'(') || !self.arithmetic(place, dir)? {
                    self.pos += 1;
                    self.substitution(close(place, Construct::Substitution), Stop::Paren, dir)?;
                    self.expect(b')')?;
                }
            }
            Some(b'[') => {
                self.pos += 2;
                self.enter()?;
                self.balanced(b'[', b']', false, place, dir)?;
                self.leave();
            }
            Some(b'{') => {
                self.pos += 2;
                self.enter()?;
                self.braces(place, dir, quoted)?;
                self.leave();
            }
            Some(b'\'') if !quoted => {
                self.pos += 2;
                self.ansi_c(text)?;
                return Ok(true);
            }
            Some(b'"') if !quoted => {
                self.pos += 2;
                return self.double_quoted(place, dir, text);
            }
            Some(c) if c.is_ascii_alphabetic() || c == b'_' => {
                self.pos += 1;
                while self
                    .peek()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
                {
                    self.pos += 1;
                }
            }
            Some(c) if c.is_ascii_digit() || b"@*#?-$!".contains(&c) => self.pos += 2,
            _ => {
                text.push(b'$');
                self.pos += 1;
                return Ok(true);
            }
        }
        text.extend_from_slice(&self.s[start..self.pos]);
        Ok(false)
    }

    /// The name after `${`, with its `[...]`.
    fn parameter(&mut self, place: Place, dir: &Dir) -> Result<(), Error> {
        let is_name = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        if self.peek() == Some(b'!') && self.peek_at(1).is_some_and(is_name) {
            self.pos += 1;
        }
        if self.peek().is_some_and(|c| b"@*#?-$!".contains(&c)) {
            self.pos += 1;
        } else {
            while self.peek().is_some_and(is_name) {
                self.pos += 1;
            }
            if self.peek() == Some(b'[') {
                self.pos += 1;
                self.balanced(b'[', b']', false, place, dir)?;
            }
        }
        Ok(())
    }

    /// `'...'`, unread.
    fn single_quoted(&mut self) -> Result<(), Error> {
        self.pos += 1;
        let len = self.rest().iter().position(|c| *c == b'\'').ok_or(Error)?;
        self.pos += len + 1;
        Ok(())
    }

    /// The rest of `${...}`. Only `${` nests, not `{`.
    fn braces(&mut self, place: Place, dir: &Dir, quoted: bool) -> Result<(), Error> {
        self.parameter(place, dir)?;
        // Single quotes keep their meaning in a pattern, as in `"${name#'...'}"`.
        // In a default value they still pair, but the shell expands what is between them.
        let operator = self.peek_at(usize::from(self.peek() == Some(b':')));
        let quoted = quoted && matches!(operator, Some(b'-' | b'+' | b'=' | b'?'));
        let mut paired = false;
        while let Some(c) = self.peek() {
            match c {
                b'\'' if quoted => {
                    self.pos += 1;
                    paired = !paired;
                }
                b'}' | b'"' if paired => self.pos += 1,
                b'\\' if paired && self.peek_at(1) == Some(b'\'') => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Ok(());
                }
                b'\\' => self.pos += 2,
                b'\'' => self.single_quoted()?,
                b'"' => {
                    self.pos += 1;
                    self.double_quoted(place, dir, &mut Vec::new())?;
                }
                b'$' => {
                    self.dollar(place, dir, &mut Vec::new(), quoted)?;
                }
                b'`' => self.backquoted(place, dir)?,
                _ => self.pos += 1,
            }
        }
        Err(Error)
    }

    /// The rest of `$'...'`.
    fn ansi_c(&mut self, text: &mut Vec<u8>) -> Result<(), Error> {
        loop {
            let c = self.peek().ok_or(Error)?;
            self.pos += 1;
            match c {
                b'\'' => return Ok(()),
                b'\\' => {
                    let next = self.peek().ok_or(Error)?;
                    self.pos += 1;
                    match next {
                        b'n' => text.push(b'\n'),
                        b't' => text.push(b'\t'),
                        b'\\' | b'\'' | b'"' | b'?' => text.push(next),
                        _ => {
                            text.push(b'\\');
                            text.push(next);
                        }
                    }
                }
                _ => text.push(c),
            }
        }
    }
}

/// `cd [-L|-P|-e|-@] [dir]` alone in its pipeline.
fn cd_of(words: &[Word]) -> Option<Cd> {
    let (first, args) = words.split_first()?;
    if !(first.literal && first.text == "cd") {
        return None;
    }
    let mut args = args.iter().peekable();
    while let Some(w) = args.peek() {
        if w.literal && matches!(w.text.as_str(), "-L" | "-P" | "-e" | "-@") {
            args.next();
        } else if w.literal && w.text == "--" {
            args.next();
            break;
        } else {
            break;
        }
    }
    Some(match args.next() {
        None => Cd::To("~".into()),
        Some(w) if w.literal && w.text != "-" && !w.text.is_empty() => Cd::To(w.text.clone()),
        Some(_) => Cd::Lost,
    })
}

/// `2` or `{fd}` in front of a redirection operator.
fn is_fd(raw: &[u8]) -> bool {
    raw.iter().all(u8::is_ascii_digit)
        || (raw.len() > 2
            && raw[0] == b'{'
            && raw[raw.len() - 1] == b'}'
            && raw[1..raw.len() - 1]
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || *c == b'_'))
}

/// `name=` or `name+=` exactly: what can precede an array's `(`.
fn is_assignment_prefix(raw: &[u8]) -> bool {
    let raw = raw.strip_suffix(b"=").unwrap_or(&[]);
    let raw = raw.strip_suffix(b"+").unwrap_or(raw);
    is_name(raw)
}

/// `name=...`, `name+=...` or `name[i]=...` with the name unquoted.
fn is_assignment_prefix_any(raw: &[u8]) -> bool {
    let Some(eq) = raw.iter().position(|c| *c == b'=') else {
        return false;
    };
    let mut name = &raw[..eq];
    if let Some(stripped) = name.strip_suffix(b"+") {
        name = stripped;
    }
    if let Some(open) = name.iter().position(|c| *c == b'[') {
        if name.last() != Some(&b']') {
            return false;
        }
        name = &name[..open];
    }
    is_name(name)
}

fn is_name(raw: &[u8]) -> bool {
    match raw.split_first() {
        Some((first, rest)) => {
            (first.is_ascii_alphabetic() || *first == b'_')
                && rest.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn simples(s: &str) -> Vec<(Vec<String>, Place)> {
        parse(s)
            .unwrap()
            .simples
            .into_iter()
            .filter(|c| !c.words.is_empty())
            .map(|c| (c.words.into_iter().map(|w| w.text).collect(), c.place))
            .collect()
    }

    fn texts(s: &str) -> Vec<String> {
        simples(s).into_iter().map(|(w, _)| w.join(" ")).collect()
    }

    #[test]
    fn lists_and_pipelines() {
        assert_eq!(
            texts("cd x && cargo test 2>&1 | tail -n 20; echo done & wait"),
            ["cd x", "cargo test", "tail -n 20", "echo done", "wait"]
        );
        assert_eq!(texts("a ||\n  b\n\nc |& d"), ["a", "b", "c", "d"]);
    }

    #[test]
    fn quoting() {
        assert_eq!(
            simples(r#"car"go" 'te st' "a \"b\" \$c" \x $'n\tl'"#)[0].0,
            ["cargo", "te st", "a \"b\" $c", "x", "n\tl"]
        );
        let script = parse("echo \"$HOME/x\" plain").unwrap();
        let words = &script.simples[0].words;
        assert!(!words[1].literal);
        assert!(words[2].literal);
        assert_eq!((words[2].start, words[2].end), (15, 20));
    }

    #[test]
    fn assignments_and_redirections() {
        let script = parse("A=1 B=\"x y\" >log 2>&1 cargo test <in").unwrap();
        let words = &script.simples[0].words;
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["A=1", "B=x y", "cargo", "test"]);
        assert!(words[0].assign && words[1].assign && !words[2].assign);
        assert!(!parse("\"A=1\" x").unwrap().simples[0].words[0].assign);
        assert_eq!(
            texts_of("arr=(a 'b c') && cargo test"),
            ["arr=(a 'b c')", "cargo test"]
        );
    }

    fn texts_of(s: &str) -> Vec<String> {
        texts(s)
    }

    #[test]
    fn comments_and_continuations() {
        assert_eq!(
            texts("# build first\ncargo build # all\ncargo \\\n  test x#y"),
            ["cargo build", "cargo test x#y"]
        );
    }

    #[test]
    fn subshells_groups_and_places() {
        let found = simples("(cd x && pnpm test) && { cargo build; }");
        assert_eq!(found[1], (vec!["pnpm".into(), "test".into()], Place::Open));
        assert_eq!(found[2].1, Place::Open);
        let found = simples("echo $(cargo test) `make` <(nx build)");
        let places: Vec<Place> = found.iter().map(|f| f.1).collect();
        assert_eq!(
            places,
            [
                Place::Open,
                Place::Closed(Construct::Substitution),
                Place::Closed(Construct::Backquote),
                Place::Closed(Construct::ProcessSubstitution)
            ]
        );
    }

    #[test]
    fn compound_commands() {
        let found = simples(
            "for p in a b; do cargo test -p $p; done\nwhile true; do make; done\n\
             if cargo check; then echo ok; elif x; then y; else z; fi\n\
             case $x in a|b) cargo build;; (c) nx test;; esac\nf() { cargo run; }\n\
             function g { tsc; }\n[[ -f x && $y < z ]] && last",
        );
        let get = |name: &str| found.iter().find(|f| f.0[0] == name).unwrap().1;
        assert_eq!(get("cargo"), Place::Closed(Construct::Loop));
        assert_eq!(get("make"), Place::Closed(Construct::Loop));
        assert_eq!(get("y"), Place::Closed(Construct::If));
        assert_eq!(get("nx"), Place::Closed(Construct::Case));
        assert_eq!(get("tsc"), Place::Closed(Construct::Function));
        assert_eq!(get("echo"), Place::Closed(Construct::If));
        assert_eq!(get("last"), Place::Open);
    }

    #[test]
    fn here_documents() {
        let s = "git commit -m \"$(cat <<'EOF'\nfix: run cargo test\nEOF\n)\" && cargo test";
        let script = parse(s).unwrap();
        let texts: Vec<String> = script
            .simples
            .iter()
            .map(|c| {
                c.words
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        assert_eq!(texts[1], "cat");
        assert_eq!(texts[2], "cargo test");
        assert_eq!(script.heredocs.len(), 1);
        let (a, b) = script.heredocs[0].body;
        assert_eq!(&s[a..b], "fix: run cargo test\n");

        let s = "bash <<-X\n\tcargo test\n\tX\necho after";
        let script = parse(s).unwrap();
        let (a, b) = script.heredocs[0].body;
        assert_eq!(&s[a..b], "\tcargo test\n");
        assert_eq!(script.simples.last().unwrap().words[0].text, "echo");
        let body = parse_range(s, a, b).unwrap();
        assert_eq!(body.simples[0].words[0].start, s.find("cargo").unwrap());
    }

    #[test]
    fn time_and_negation() {
        let script = parse("time -p cargo build | tail; ! cargo test").unwrap();
        assert!(script.simples[0].time && script.simples[1].time);
        assert!(!script.simples[2].time);
        assert_eq!(script.simples[2].words[0].text, "cargo");
    }

    #[test]
    fn directories() {
        let script = parse("cd a && cd 'b c'; cargo test; (cd d; x); y; cd $V; z").unwrap();
        let dir = |name: &str| {
            script
                .simples
                .iter()
                .find(|c| c.words.first().is_some_and(|w| w.text == name))
                .unwrap()
                .dir
                .clone()
        };
        assert_eq!(dir("cargo").cds, ["a", "b c"]);
        assert_eq!(dir("x").cds, ["a", "b c", "d"]);
        assert_eq!(dir("y").cds, ["a", "b c"]);
        assert!(dir("z").lost);
    }

    #[test]
    fn errors() {
        for bad in [
            "echo 'open",
            "echo \"open",
            "echo $(open",
            "if x; then y",
            "for x in a; do y",
            "a ;; b",
            "coproc x",
            "echo (",
            "done",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert!(parse(&"$(".repeat(100)).is_err());
    }
}
