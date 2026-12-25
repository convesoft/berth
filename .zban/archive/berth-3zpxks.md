---
title: Queue heavy commands in nested subshells that open with ((
status: done
type: bug
priority: high
created_at: 2026-12-25T17:43:46Z
closed_at: 2026-12-25T17:52:22Z
---

With `shared = ["cargo {build,test}"]`, `berth explain -- '((cargo test) || true)'` says
"unchanged", while `( (cargo test) || true)` is rewritten. Bash runs `cargo test` in both: `((` only
starts arithmetic if the parenthesis that closes the second `(` is directly followed by `)`.
`arithmetic` in `src/hook/shell.rs` counts parentheses and accepts two closing ones that are apart.
`$((cargo test) | cat)` goes through the same helper.

Text that the parser skips without looking for substitutions passes silently too: `(( $(cargo test)
))`, `$[ $(cargo test) ]`, `x=($(cargo test))` and a here-document with an unquoted delimiter. So
does `time -- cargo test`, where `--` is taken for the program.

- [x] Add failing cases to the table in `src/hook/tests.rs`
- [x] Tell nested subshells from arithmetic as bash does, in commands and in `$((`
- [x] Find substitutions in arithmetic, arrays and unquoted here-documents, and the program after `time --`
- [x] Compare original and rewritten lines in real bash with a fixed generated corpus
- [x] Show that the comparison fails without the fix and with a broken rewrite

## Summary of Changes

Cause, confirmed with `berth explain` and real bash: `arithmetic` stopped at the second closing
parenthesis even when it was not next to the first. It now decides as bash does: `((` is arithmetic
only if a `)` directly follows the one that closes the second `(`. Otherwise the text is read again
as commands. Commands, `for ((` and `$((` share this. A `for ((` that is not closed so is an error,
which refuses a heavy command.

Same outcome, other causes, also fixed: substitutions in arithmetic, `$[ ]`, arrays and unquoted
here-documents; `time --`; and a here-document left open in a substitution, which swallowed the
lines after it. A comment after a compound command no longer causes a refusal.

Proof: `cargo nextest run --locked`, 194 passed, none left out. `scripts/check.sh` and
`scripts/check-assumptions.sh` pass. The new table cases failed before the fix.

`tests/rewrite.rs` (REQ-REWRITE) compares 31 fixed and 240 generated lines in under a second here:
49 passed, 148 rewritten, 68 refused, 6 not valid bash. It fails when the source is changed so:

- `shell.rs` before the fix: 30 of 271 lines, with heavy commands that ran without `berth`
- only the adjacency check undone: 14 lines
- prefix put before an assignment: 45 lines
- edit offset shifted by one: 125 lines
- only the first edit applied: 63 lines (run before the trace records were flattened)

`nested_parentheses_do_not_multiply_the_work` does not end within 25 s without the record of known
nested subshells. A one-off sweep of 15000 more lines with two other seeds found no difference in
the hook. It found one in the test: a trace record with a newline took several writes. Records are
now flattened to one line.

Review found two more faults, both fixed with a test that failed before: deeply nested `$[` and
`${` overflowed the stack, which aborts the hook, because they did not count towards the depth
limit. And the example in a refusal had `berth` twice for a substitution in a here-document that
a shell reads.

A second review found more, all confirmed in bash and added to a test:

- `${x/{/y}` in a here-document was refused, though handled before. Only `${` nests in bash, so
  a lone `{` no longer counts.
- Single quotes in a default value between double quotes or in a here-document hid substitutions
  that bash runs.
- A line continuation in a here-document delimiter counted as quoting.
- `$"` and `$'` between double quotes started a string, so `echo "costs 5$"` was refused.

The old and new hook decide alike on 448 of 449 commands that agents ran in this project. The
other runs `((cargo test) || true)`, which the old one missed. 189000 damaged commands, some with
3000 nested openers, gave no crash, error output or run over 2 s.

A third review found that scanning such quoted text by itself cut `'$(date '+%Y')'` in half and
refused it. The quotes are now plain characters there. The same scan in arithmetic refused keys
such as ``n['`']`` and is gone: bash fails on every line it was for (`berth-57vssa`). A comment
in backquotes now ends at the closing one, so ``Fixes `#12` `` in a here-document is no longer refused.

A fourth review found that quotes in the key of `${n['`']:-0}` were read as part of the default
value. The parser now reads the name and its `[...]` first.

Last, two runs of 35 to 40 s each on the final parser, four processes in all, compared the old and
new hook on 88000 generated lines of quotes, braces, keys and substitutions, 65000 of them valid,
with bash and a stand-in `cargo` as the judge. None crashed, nor did 1080 lines with up to 4000
nested openers. What is left differs from the old hook only where bash fails:

- A default value with a quoted, unclosed opener, such as `"${x+'${'}"`, is refused. Bash calls it
  a bad substitution whenever it uses that value.
- Quoted substitutions in arithmetic run before bash rejects the expression (`berth-57vssa`). The
  old hook passes them too, except next to an unclosed opener, where it refused by accident.

Ruled out: counting parentheses without quotes and substitutions, since `((echo ')'); cargo test)`
needs both. Not run: bash other than 5.3, and dash as `/bin/sh` for the stand-ins.
