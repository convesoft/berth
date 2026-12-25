---
title: Queue heavy commands in nested subshells that open with ((
status: in-progress
type: bug
priority: high
created_at: 2026-12-25T17:43:46Z
---

With `shared = ["cargo {build,test}"]`, `berth explain -- '((cargo test) || true)'` says
"unchanged", while `( (cargo test) || true)` is rewritten. Bash runs `cargo test` in both: `((` only
starts arithmetic if the parenthesis that closes the second `(` is directly followed by `)`.
`arithmetic` in `src/hook/shell.rs` counts parentheses and accepts two closing ones that are apart.
`$((cargo test) | cat)` goes through the same helper.

Text that the parser skips without looking for substitutions passes silently too: `(( $(cargo test)
))`, `$[ $(cargo test) ]`, `x=($(cargo test))` and a here-document with an unquoted delimiter. So
does `time -- cargo test`, where `--` is taken for the program.

- [ ] Add failing cases to the table in `src/hook/tests.rs`
- [ ] Tell nested subshells from arithmetic as bash does, in commands and in `$((`
- [ ] Find substitutions in arithmetic, arrays and unquoted here-documents, and the program after `time --`
- [ ] Compare original and rewritten lines in real bash with a fixed generated corpus
- [ ] Show that the comparison fails without the fix and with a broken rewrite
