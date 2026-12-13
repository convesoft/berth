//! The pattern language for command rules (README.md, "Command patterns").
//!
//! A pattern is a list of words separated by whitespace. The first word matches the program,
//! the others match later words of the command in the same order, with any words in between.
//! A bare `--` in the command ends the part that the words match; pattern words after a `--`
//! of the pattern match the command's words after its `--`. Inside a word, `*` matches any
//! characters, `?` one character and `{a,b}` one of the alternatives.

#[derive(Debug, Clone)]
pub struct Pattern {
    pub text: String,
    program: Glob,
    before: Vec<Glob>,
    after: Option<Vec<Glob>>,
}

impl Pattern {
    /// None for an empty pattern, which would match every command.
    pub fn parse(text: &str) -> Option<Pattern> {
        let mut words = text.split_whitespace();
        let program = Glob::new(words.next()?.trim_start_matches("./"));
        let mut before = Vec::new();
        let mut after: Option<Vec<Glob>> = None;
        for word in words {
            match &mut after {
                Some(after) => after.push(Glob::new(word)),
                None if word == "--" => after = Some(Vec::new()),
                None => before.push(Glob::new(word)),
            }
        }
        Some(Pattern {
            text: text.into(),
            program,
            before,
            after,
        })
    }

    /// `words[0]` is the program as written, the rest its arguments.
    pub fn matches(&self, words: &[&str]) -> bool {
        let Some((program, args)) = words.split_first() else {
            return false;
        };
        if !self.program_matches(program) {
            return false;
        }
        let (before, after) = match args.iter().position(|a| *a == "--") {
            Some(i) => (&args[..i], &args[i + 1..]),
            None => (args, &[][..]),
        };
        in_order(&self.before, before)
            && self
                .after
                .as_ref()
                .is_none_or(|globs| in_order(globs, after))
    }

    /// A pattern word with a `/` matches the path as written or a trailing part of it that
    /// starts after a `/`; one without matches the program's file name.
    fn program_matches(&self, program: &str) -> bool {
        if self.program.has_slash {
            let program = program.trim_start_matches("./");
            self.program.matches(program)
                || program
                    .match_indices('/')
                    .any(|(i, _)| self.program.matches(&program[i + 1..]))
        } else {
            self.program.matches(basename(program))
        }
    }
}

pub fn basename(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

fn in_order(globs: &[Glob], words: &[&str]) -> bool {
    let mut words = words.iter();
    globs
        .iter()
        .all(|glob| words.by_ref().any(|word| glob.matches(word)))
}

#[derive(Debug, Clone)]
struct Glob {
    /// The word with its `{a,b}` groups expanded.
    alternatives: Vec<Vec<char>>,
    has_slash: bool,
}

impl Glob {
    fn new(word: &str) -> Glob {
        Glob {
            alternatives: expand_braces(word)
                .into_iter()
                .map(|w| w.chars().collect())
                .collect(),
            has_slash: word.contains('/'),
        }
    }

    fn matches(&self, text: &str) -> bool {
        let text: Vec<char> = text.chars().collect();
        self.alternatives.iter().any(|p| wildcard(p, &text))
    }
}

/// Expands the first `{...}` group that holds a comma, then the rest recursively; an unclosed
/// brace is an ordinary character. The number of alternatives is capped so that a pattern
/// cannot make the hook slow.
fn expand_braces(word: &str) -> Vec<String> {
    let mut out = Vec::new();
    expand_into(word, 0, &mut out, 0);
    out
}

fn expand_into(word: &str, mut from: usize, out: &mut Vec<String>, depth: usize) {
    // Limit both the number of expanded words and recursion on untrusted checkout rules.
    while depth < 32
        && let Some(open) = word[from..].find('{').map(|i| from + i)
    {
        let Some(close) = word[open..].find('}').map(|i| open + i) else {
            break;
        };
        let inner = &word[open + 1..close];
        if !inner.contains(',') {
            from = close + 1;
            continue;
        }
        for alternative in inner.split(',') {
            let expanded = format!("{}{alternative}{}", &word[..open], &word[close + 1..]);
            expand_into(&expanded, open + alternative.len(), out, depth + 1);
            if out.len() >= 256 {
                break;
            }
        }
        return;
    }
    out.push(word.to_string());
}

/// `*` and `?` matching with backtracking to the last `*`, linear in practice.
fn wildcard(pattern: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(c) if *c == '?' || *c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => match star {
                Some((sp, st)) => {
                    p = sp + 1;
                    t = st + 1;
                    star = Some((sp, st + 1));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pattern: &str, command: &str) -> bool {
        let words: Vec<&str> = command.split_whitespace().collect();
        Pattern::parse(pattern).unwrap().matches(&words)
    }

    #[test]
    fn words_in_order_with_gaps() {
        assert!(m("cargo test", "cargo test"));
        assert!(m("cargo test", "cargo +nightly test -p x"));
        assert!(m(
            "cargo test --test performance",
            "cargo test --release --package mara --test performance --locked"
        ));
        assert!(m(
            "cargo test --release",
            "cargo test --package mara --test performance --release --locked"
        ));
        assert!(!m("cargo test --release", "cargo --release test"));
        assert!(!m("cargo test", "cargo build"));
        assert!(!m("cargo test", "git commit -m cargo test"));
    }

    #[test]
    fn program_by_name_or_path() {
        assert!(m("cargo build", "/home/me/.cargo/bin/cargo build"));
        assert!(m("nx test", "./node_modules/.bin/nx test app"));
        assert!(m("scripts/verify.sh", "scripts/verify.sh full"));
        assert!(m("scripts/verify.sh", "./scripts/verify.sh full"));
        assert!(m("scripts/verify.sh", "/src/mara/scripts/verify.sh full"));
        assert!(m("./scripts/verify.sh", "scripts/verify.sh"));
        assert!(!m("scripts/verify.sh", "other/verify.sh"));
        assert!(!m("scripts/verify.sh", "myscripts/verify.sh"));
    }

    #[test]
    fn double_dash_separates() {
        assert!(!m("cargo test --ignored", "cargo test -- --ignored"));
        assert!(m("cargo test -- --ignored", "cargo test -p x -- --ignored"));
        assert!(!m("* --help", "cargo run -- --help"));
        assert!(m("* --help", "cargo run --help"));
    }

    #[test]
    fn globs() {
        assert!(m("nx *:bench", "nx run crate:bench"));
        assert!(!m("nx *:bench", "nx run crate:bench:ci"));
        assert!(m("nx -t *bench*", "nx run-many -t build,bench"));
        assert!(m("nx --target=*bench*", "nx affected --target=bench"));
        assert!(m("{pnpm,yarn} {dev,start}", "yarn start"));
        assert!(m("{pnpm,yarn} {dev,start}", "pnpm --filter app dev"));
        assert!(!m("{pnpm,yarn} {dev,start}", "npm start"));
        assert!(m("ca?go b*", "cargo build"));
        assert!(m("make {x}", "make {x}"));
        assert!(m("make {x}{a,b}", "make {x}b"));
        assert_eq!(super::expand_braces(&"{a,b}".repeat(64)).len(), 256);
        assert!(m("make {x", "make {x"));
    }

    #[test]
    fn empty_pattern_is_rejected() {
        assert!(Pattern::parse("   ").is_none());
    }
}
