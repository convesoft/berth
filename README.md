# berth

A command prefix that queues heavy commands machine-wide.

```sh
berth cargo test -p x          # waits for a slot, then runs the command unchanged
berth pnpm nx test app
berth --exclusive cargo test --test performance --release   # a measurement: runs alone
```

Several coding agents work on this machine at once, each in its own git worktree. Most of the
time they do not build or test, but sometimes many do at once. `berth` bounds the machine total
and leaves every heavy command free to use many cores while it runs. Agents do not type the
prefix: a hook in the user-level configuration of Claude Code and of Codex adds it.

This file specifies the interface. Parts marked *(planned)* are not implemented yet; remove the
mark when the part works, and keep this file true to what the code does.

## Running a command

`berth [-x|--exclusive] [--] <command> [args...]`

- The command runs unchanged: same arguments, working directory, stdin, stdout and stderr, and
  `berth` exits with the command's exit status (128 + signal number if a signal killed it).
  Signals sent to `berth` reach the command. Everything `berth` itself prints goes to stderr and
  starts with `berth:`.
- `berth` works in front of any command, not only Cargo and Node ones.
- To run a program whose name is a `berth` subcommand (`hook`, `status`), write `berth -- status`.

### Slots *(planned)*

At most `slots` heavy commands run at once machine-wide; the rest wait in arrival order. While it
waits, a command prints its queue position on stderr.

A nested call takes no second slot: in `berth pnpm test`, where pnpm runs nx and nx runs
`berth cargo build`, the inner `berth` inherits the slot of the outer one and runs at once.

Slots are kernel locks (`flock`) on files in the runtime directory. The kernel releases them when
the holding process dies, so a killed agent never holds a slot. There is no daemon.

### Exclusive mode *(planned)*

A measurement (`--exclusive`) goes to the front of the queue, blocks new heavy commands from
starting, waits until the running ones have finished, and then runs alone.

### Wait limits *(planned)*

- A shared-slot wait runs the command anyway after `wait_shared_secs` (default 300), and says so,
  so that the caller's command timeout is not consumed by waiting alone.
- A measurement never runs unguarded: after `wait_exclusive_secs` it exits with status **75** and
  the message `berth: machine busy, retry later`.

### cgroups *(planned)*

Each heavy command runs in a systemd user scope (`systemd-run --user --scope`) inside the slice
`<slice>-<project>.slice`, a child of `<slice>.slice` (default `berth.slice`). The project is the
git repository the command runs in; a worktree maps to its main repository; outside a repository
the project is `misc`. Each project slice has a CPU weight and a soft memory ceiling
(`MemoryHigh`), and the parent slice has memory ceilings for all heavy work together. Weights
matter only under contention: a project that is alone gets every core. There is no per-command CPU
cap.

### Caches *(planned)*

`berth` sets cache environment for the command it runs, never in global configuration:
`sccache` as the Rust compiler wrapper, set up so that worktrees of one project hit each other's
entries, and one Nx cache directory per project.

### Failure behaviour

`berth` fails open. If it cannot take a lock, reach systemd, start a cache or read its
configuration, it says so on stderr and runs the command directly. `BERTH_BYPASS=1` makes it run
the command directly without queueing, scope or cache environment. The one exception is a
measurement, which exits with status 75 rather than run unguarded.

## Hook

`berth hook claude` and `berth hook codex` are `PreToolUse` command hooks for the shell tool. They
read the hook event as JSON on stdin and answer on stdout.

```jsonc
// ~/.claude/settings.json
{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [
  {"type": "command", "command": "/path/to/berth hook claude", "timeout": 10}]}]}}
// ~/.codex/hooks.json: the same with "berth hook codex", then trust it (/hooks in the CLI)
```

For each simple command of the shell command line (`cd x && cargo test | tail` holds three), the
hook decides whether it starts something heavy ("What is heavy" below). Then:

- **Rewrite.** The prefix goes in front of each heavy simple command, after its variable
  assignments and in front of its wrappers; every other byte stays as it was, and the command is
  never wrapped in a new shell (Claude Code's shell keeps its working directory between calls).

  | Command | Rewritten |
  | --- | --- |
  | `timeout 600 cargo test` | `berth timeout 600 cargo test` (so that `timeout` does not count the wait) |
  | `A=1 cargo test` | `A=1 berth cargo test` |
  | `cd x && cargo test 2>&1 \| tail` | `cd x && berth cargo test 2>&1 \| tail` |
  | `cargo build && cargo test` | `berth cargo build && berth cargo test` |
  | `(cd x && pnpm test)` | `(cd x && berth pnpm test)` |
  | `bash -c 'cargo test'` | `berth bash -c 'cargo test'` |
  | `time cargo build` | `time berth cargo build` (`time`, `command`, `exec` and `!` are shell keywords or builtins and stay in front; `time` then also counts the wait) |

  Wrappers seen through: `timeout`, `env` (options and assignments), `nice`, `ionice`, `nohup`,
  `stdbuf`, `taskset`, `setsid`, `time` as a program, `npx`/`pnpx`/`bunx`, `pnpm exec|dlx`,
  `npm exec|x`, `yarn exec|dlx`, `bun x`, `mise exec … --`, a script run by a shell
  (`bash scripts/verify.sh`), and the scripts of `bash|sh|zsh|dash -c` and `env -S`, analysed in
  turn. A program is recognised by its file name, so `~/.cargo/bin/cargo` and
  `./node_modules/.bin/nx` count. The parser follows bash quoting, escapes, comments, line
  continuations, newline-separated scripts, redirections, here-documents, `[[ ]]`, `(( ))` and
  the leading `cd` commands of a list.
- **Refuse.** Where inserting the prefix is not safe, the hook denies the call, and the reason
  tells the agent to run the command again with `berth` in front of the heavy program, with the
  agent's own command rewritten as the example. That is the case when the heavy command sits in a
  loop, `if`, `case` or function body, in `$(…)`, backquotes or `<(…)`, in a here-document that a
  shell runs (`bash <<EOF`, `cat <<EOF | sh`), behind `xargs`, `find -exec`, `parallel` or
  `eval`, or when the parser cannot read the line (unbalanced quoting, `coproc`) and its words
  show a heavy program. A line that cannot be read and shows no heavy program passes.
- **Pass.** Anything else is left alone, without output: cheap commands, other tools than the
  shell tool, a heavy command that already has `berth` in front of it or of a wrapper
  (`timeout 600 berth cargo test`, `berth bash -c '…'`, also inside a loop), and a command with
  `BERTH_BYPASS=1` assigned (`BERTH_BYPASS=1 cargo test`, `env BERTH_BYPASS=1 …`). Rewriting is
  idempotent.

**Measurements.** A heavy command that matches an `exclusive` pattern of its project gets
`berth --exclusive`, and an existing `berth` without it gets `--exclusive` added. The project is
the project of the event's working directory, or of the directory that `cd` commands earlier in
the same list lead to (`cd ../mara && cargo test --release`). `examples/config.toml` holds the
measurement rules of this machine's projects.

**The prefix** is `berth` when the `berth` found on `PATH` is the running executable, else the
absolute path of the running executable, so that the rewritten command works where `berth` is not
installed. Both forms count as an existing prefix.

**What the agent learns** reaches it through `additionalContext` only. The first rewritten or
refused command of a session carries a short explanation: heavy commands are queued machine-wide
and the prefix was added for that; the wait counts against the command's timeout; exit status 75
with `berth: machine busy, retry later` means wait and run the same command again, prefix
included; measurements run alone and may wait longer; `BERTH_BYPASS=1` is the user's decision.
Later commands carry one line. An empty file per session in `<runtime dir>/hook-sessions`
remembers the session; when that fails, every answer carries the explanation.

**Never in the way.** The hook starts no process and answers in well under a millisecond of its
own work. On any internal error (bad JSON, another tool, a command that is not a string, an
unreadable or invalid configuration, unknown arguments) it exits 0 without output, which lets
the tool call continue unchanged; it exits 0 even on a usage error, because exit status 2 from a
hook blocks the call in Claude Code.

### What is heavy

Configuration comes first, then the built-in list:

1. A command that only asks for help or the version (`--help`, `-h`, `--version`, `-V` before
   any `--`) is not heavy, nor one that matches a `light` pattern.
2. One that matches an `exclusive` pattern of its project is heavy, and a measurement.
3. One that matches a `heavy` pattern, top-level or of its project, is heavy.
4. The built-in list, matched at the program and at each program a wrapper starts:
   - Cargo (and `cross`): `build`, `check`, `test`, `run`, `bench`, `doc` (and the aliases `b`,
     `c`, `t`, `r`, `d`), `clippy`, `fix`, `rustc`, `rustdoc`, `install`, `package`, `publish`,
     `nextest`, `llvm-cov`, `tarpaulin`, `miri`, `mutants`, `fuzz`, `hack`, `udeps`, `affected`,
     `xtask`, `zigbuild`, `careful`, `semver-checks`. Not `fmt`, `metadata`, `tree`, `add`,
     `update`, `clean` or any other subcommand.
   - pnpm and yarn: `test` and every script or binary they run (`pnpm build`, `pnpm run lint`,
     `pnpm --filter app test`, `pnpm nx …`, `yarn workspace app test`); npm: `test`, `run`,
     `install-test`, `install-ci-test`; bun: `test`, `build` and scripts. Not their own commands
     (`install`, `add`, `ci`, `exec` without a heavy program, …), and not scripts that start a
     server or watcher (`dev`, `start`, `serve`, `preview`, `watch`, `storybook`, also `dev:…`).
   - Nx: every command and target (`nx test app`, `nx run app:build`, `nx run-many`,
     `nx affected`) except `show`, `graph`, `reset`, `daemon`, `report`, `list`, `generate`/`g`,
     `migrate`, `format…`, `sync`, `watch`, `release` and the like, and servers (`serve`, `dev`,
     `nx run app:serve`). Turborepo likewise.
   - `tsc`, `vue-tsc`, `tsgo`, `jest`, `vitest`, `mocha`, `ava`, `eslint`, `tsup`, `rollup`,
     `webpack` (none of them in watch mode), `vite build`, `next build|lint`,
     `ng build|test|lint|e2e`, `playwright test`, `cypress run`, `lerna run|exec`,
     `wasm-pack build|test`, `maturin build|develop`.
   - `make`/`gmake` (not `-n`, `-q`, `-p` or `help`), `ninja`, `cmake --build`, `ctest`.
   - Fast tools are not heavy even when a package manager runs them: `prettier`, `oxfmt`,
     `biome`, `oxlint`, `dprint`.

### Command patterns

`heavy`, `light` and `exclusive` hold command patterns. A pattern is a list of words separated by
spaces:

- The first word matches the program: its file name (`cargo` matches `~/.cargo/bin/cargo`), or,
  when the word holds a `/`, its path or a trailing part of the path that starts after a `/`
  (`scripts/verify.sh` matches `./scripts/verify.sh` and `/src/mara/scripts/verify.sh`). The
  program is the first word after variable assignments, or a program that a wrapper starts
  (`timeout 600 cargo test`, `pnpm exec nx test`, `pnpm nx bench`). `time` matches the `time`
  keyword as well as the program.
- The other words must appear among the program's arguments in the same order, with any words
  in between: `cargo test --release` matches `cargo test -p mara --test performance --release`,
  but not `cargo --release test`.
- A bare `--` in the command ends the arguments the words look at; pattern words after a `--` of
  the pattern look at the arguments after the command's `--`. So `* --watch` does not match
  `npm test -- --watch`, and `cargo test -- --ignored` matches `cargo test -p x -- --ignored`.
- Within a word, `*` matches any characters, `?` one character, and `{a,b}` either alternative:
  `nx *:bench` matches `nx run crate:bench`, `cargo {test,t} {--release,-r}` four spellings.
  `--name=value` is one word, so write a pattern for each spelling of an option you need.

### Harnesses

Verified on this machine (Claude Code 2.1.325, Codex CLI 0.169.0), with user-level hooks in
disposable configuration directories:

| | Claude Code | Codex |
| --- | --- | --- |
| Hook file | `settings.json` in the config directory (`CLAUDE_CONFIG_DIR`, default `~/.claude`) | `hooks.json` in `CODEX_HOME` (default `~/.codex`) |
| Fires under T3 Code | yes: T3 starts `claude` without `--setting-sources`, so user settings load | yes: T3 starts `codex app-server` with the default `CODEX_HOME` |
| Event input | `tool_name` `Bash`, `tool_input.command` and other fields (`description`, `timeout`, `run_in_background`), `cwd`, `session_id`, `permission_mode` | `tool_name` `Bash`, `tool_input` with only `command`, `cwd`, `session_id`, `permission_mode` (`bypassPermissions` under T3 Code, `default` with an approval policy that asks) |
| Rewrite | `hookSpecificOutput.updatedInput` with the whole input object; no `permissionDecision`, so the normal permission flow judges the rewritten command | `hookSpecificOutput.updatedInput` with `command`, only together with `permissionDecision: "allow"` |
| What `allow` does | not sent | the rewritten command still goes through Codex's approval and sandbox: with `approvalPolicy: "untrusted"` Codex still asked to approve `berth cargo test`, and under `on-request` with `workspace-write` it still ran inside the sandbox |
| Context for the agent | `hookSpecificOutput.additionalContext`, shown to the model as a system reminder next to the tool result, also on a refusal | the same, shown to the model as a developer message, also on a refusal |
| Refuse | `permissionDecision: "deny"` with `permissionDecisionReason`, which the model reads as the tool error | the same; Codex appends `. Command: <original command>` to the reason |
| Trust | none | a hook runs only when `config.toml` has `[hooks.state."<hooks.json path>:pre_tool_use:<group>:<handler>"] trusted_hash = "<hash>"`; the app-server request `hooks/list` returns each hook's `key` and `currentHash`. An untrusted hook is skipped silently |

Inside Codex's `workspace-write` sandbox the user's systemd bus and local TCP are unreachable and
the runtime directory is read-only (`flock` on an existing file still works), so `berth` fails
open there. T3 Code runs Codex with full access, where everything works.

## Configuration

One file per machine: `$BERTH_CONFIG`, else `$XDG_CONFIG_HOME/berth/config.toml`, else
`~/.config/berth/config.toml`. Every key is optional and the defaults work without the file.
`src/config.rs` is the reference for keys and defaults.

```toml
slots = 4                   # heavy commands at once, machine-wide
wait_shared_secs = 300
wait_exclusive_secs = 300
slice = "berth"             # parent slice; project slices are berth-<project>.slice
memory_high = ""            # ceilings of the parent slice, systemd syntax such as "10G"
memory_max = ""
heavy = []                  # further command patterns the hook treats as heavy ("Command patterns")
light = []                  # command patterns that are never heavy; they win over all others

[env]                       # environment added to every command berth runs
CARGO_BUILD_JOBS = "8"

[cache]
sccache = false
nx = false
dir = ""

[project.default]           # applies to projects without their own table
cpu_weight = 100

[project.mara]
paths = ["/home/me/src/mara"]            # main repositories, when the directory name is not enough
memory_high = "6G"
exclusive = ["cargo test --release"]     # measurements of this project: they run alone
heavy = ["scripts/verify.sh"]            # further heavy patterns of this project
```

## Environment

| Variable | Meaning |
| --- | --- |
| `BERTH_BYPASS` | `1`: run the command directly |
| `BERTH_CONFIG` | path of the configuration file |
| `BERTH_RUNTIME_DIR` | directory of lock files, queue and sockets; default `$XDG_RUNTIME_DIR/berth` |

## Exit status

The command's own status; 75 when a measurement gave up waiting; 127 when the command cannot be
started; 2 for a usage error of `berth` itself.

## Development

`cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt`. See
`AGENTS.md` for the rules that keep tests away from the live machine state.
