---
title: Decide on heavy commands behind trap, builtin and dash
status: todo
type: bug
priority: low
discovered_from: berth-3zpxks
created_at: 2026-12-25T17:52:21Z
---

Found while comparing the hook with real bash. `berth explain` says "unchanged" for these, though
the heavy command runs. README does not list them as wrappers or refusals.

- [ ] `trap 'cargo test' EXIT` runs its argument like `eval`
- [ ] `builtin command cargo test` hides the program behind `builtin`
- [ ] `dash -c '((cargo test))'`: by POSIX, a shell without `(( ))` runs nested subshells, where bash does arithmetic. Not run here, since dash is not installed
- [ ] Thousands of chained `f() f() …` overflow the stack and abort the hook, so the agent continues
- [ ] `` echo `echo \`cargo test\`` ``: escaped backquotes hide a nested substitution
- [ ] `(( 0 + '$(cargo test)' ))` runs the command, then fails: quotes in arithmetic hide substitutions from the hook
