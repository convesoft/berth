# berth

Berth queues builds and tests across coding agents and Git worktrees on one Linux machine.
A shared command takes one slot. An exclusive command waits for the others to finish and runs
alone. You can use the prefix yourself or [install hooks](#installing) for Claude Code, Codex
and Antigravity, including T3 Code profiles.

```sh
berth cargo test -p x
berth pnpm nx test app
berth --exclusive cargo test --test performance --release
```

Hooks act only on commands you configure. Commit a [`.berth.toml`](#choosing-a-rule) in the root
of each Git checkout so everyone can use the same rules. Keep [resource limits](#sizing) local
to each machine.

```toml
shared = ["cargo {build,check,test}", "nx test"]
exclusive = ["cargo bench"]
```

Run `berth explain pnpm nx test app` in the checkout to see the matching rule and the command
your agent would run. This file specifies the interface.

## Terminal and script output

Berth uses your terminal's palette. Set `NO_COLOR=1` to keep the layout and keyboard
controls without colors. Redirecting stdout, setting `TERM=dumb`, or passing `--plain`
selects plain text and disables prompts.

```sh
berth doctor                     # Show problems and suggested fixes first
berth sync --dry-run             # Preview file changes without prompts
berth status --plain             # Use plain text even in a terminal
berth doctor --json
berth status --json
berth explain --json -- cargo test -- --ignored
```

`doctor`, `status`, and `explain` accept either `--plain` or `--json`. A JSON report is one
object on stdout. The format does not change the exit status. In plain text, `doctor` prints
each repair advice line next to its error, so plain, terminal, and JSON reports give the same
advice.

Every subcommand has its own `--help` with its valid flags and concrete examples, as in
`berth install --help`. Run `berth <command> --help` before you script a command. A usage error
exits 2 and shows an example invocation, except `berth hook`, which always exits 0.

| Command | JSON fields |
| --- | --- |
| `doctor` | `ok` and `checks`. Each check has a `name`, `status`, and `detail`. Errors include `advice` and cause exit 1. |
| `status` | `slots`, `used`, `running`, and `queue`. Each job has a `pid`, `command`, `mode` (shared, exclusive, or overtime), and elapsed `seconds` (null if unknown). |
| `explain` | `command`, `decision`, `reason`, `rewrite`, `warnings`, and `steps`. Each step lists its matching rules in `matches` with `kind`, `pattern`, and `source`. |

If `status` cannot inspect the queue or `explain` cannot start the analysis, the object
has an `error` field. A missing runtime directory still gives `status` exit 0.
Put the format flag before the command to inspect. In `berth explain -- cargo test --json`,
`--json` belongs to Cargo. The launcher passes command arguments through unchanged.
Agent hooks always use their own [JSON protocol](#hook).

## Running a command

`berth [-x|--exclusive] [--no-cache] [--] <command> [args...]`

- The command runs unchanged: same arguments, working directory, stdin, stdout and stderr, and
  `berth` exits with the command's exit status (128 + signal number if a signal killed it).
  SIGINT, SIGTERM, SIGHUP and SIGQUIT sent to `berth` reach the command or end the wait for a
  slot, unless the caller ignores them, as `nohup` does with SIGHUP, or blocks them. `berth` stays
  the parent of the command and creates no session or process group, so a signal to the process
  group reaches both. Where it has no slot to hold (`BERTH_BYPASS`, a nested call, an invalid
  configuration) it replaces itself with the command. Everything `berth` itself prints goes to
  stderr and starts with `berth:`.
- `berth` works in front of any command, not only Cargo and Node ones.
- To run a program whose name is a `berth` subcommand (`hook`, `status`, `install`, `uninstall`,
  `sync`, `doctor`, `explain`), use `--` before the command, as in `berth -- sync`.

### Slots

At most `slots` heavy commands run at once machine-wide; the rest wait in arrival order. A waiting
command prints its queue position on stderr when it starts waiting and whenever the position
changes (`berth: waiting for a slot, position 2 in the queue`). A signal that ends `berth` while
it waits leaves the queue at once. If the signal arrives as the wait ends for another reason (a
slot is free, the wait limit is over or the queue fails), the command may still start. `berth`
then passes on the signal, or only one of them if several arrived, unless the command has already
finished.

A nested call takes no second slot: in `berth pnpm test`, where pnpm runs nx and nx runs
`berth cargo build`, the inner `berth` inherits the slot of the outer one and runs at once. The
outer `berth` tells its command its slot in `BERTH_SLOT`; the inner one checks that this slot is
still held by a live `berth` that runs a command, so a stale or copied value grants nothing.

Slots are kernel locks (`flock`) on files in the runtime directory. The kernel releases them when
the holding process dies, so a killed agent never holds a slot. If only `berth` is killed, its
command may keep running without a slot, and a measurement does not wait for it. There is no
daemon. The lock is on a close-on-exec descriptor of `berth` itself, so a daemon that the command
leaves behind (the sccache server, the Nx daemon) holds no slot. `src/slots.rs` describes the
queue.

`berth status` shows the slots, who holds each (pid, for how long, the command) and the queue in
order, including exclusive commands that run or wait. It takes no lock and never waits.

### Exclusive mode

A measurement (`--exclusive`) goes to the front of the queue, blocks new heavy commands from
starting, waits until the running ones have finished, and then runs alone. Several measurements
run one after another in arrival order. A nested `berth --exclusive` runs at once inside the slot
of the outer command; inside a shared slot it says on stderr that it does not run exclusively.

A measurement waits only for commands in the queue. It cannot see one that runs outside it, for
example with `BERTH_BYPASS=1`, with an argument that is not valid UTF-8, after a failure of the
configuration or the queue, or after its `berth` was killed.

If a measurement could start but cannot read a queue file in the runtime directory, a command may
still be running, so it exits with status 75 and names the file. A file that stays unreadable when
no `berth` runs is a leftover that you can delete. Shared commands ignore such a file.

### Wait limits

- A shared-slot wait runs the command anyway after `wait_shared_secs` (default 300), and says so,
  so that the caller's command timeout is not consumed by waiting alone. This holds behind a
  measurement too. Such a command holds no slot, but a measurement waits for it to finish.
- A measurement never runs unguarded: after `wait_exclusive_secs` it exits with status **75** and
  the message `berth: machine busy, retry later`.

### cgroups

Each heavy command runs in a transient systemd user scope (the kind `systemd-run --user --scope`
makes, named `berth-<pid>-<time>.scope`) inside a slice of its project, which is a child of
`berth`'s parent slice. `berth` asks the user manager on the user bus, through one `busctl`
process (part of systemd), to move `berth` itself into the new scope, waits until
`/proc/self/cgroup` shows it there (at most a second; the move follows the answer by about a
millisecond), and then starts the command, which stays a child of `berth` in the caller's process
group and session. `systemd-run` is not needed; without `busctl` the command runs without a scope.

Where the parent slice lies depends on where `berth` starts:

- **Inside T3 Code**, nested under T3 Code's slices. T3 Code runs its agents under
  `app.slice/app-t3code.slice/app-t3code-agents.slice`: `app-t3code.slice` has a CPU and IO
  weight of 10 against the 100 of other applications, and `app-t3code-agents.slice` has memory
  ceilings (`MemoryHigh`, `MemoryMax`) for all agents and everything they start. These keep the
  desktop responsive; a command moved out of them would compete with the whole desktop at weight
  100 and have no memory ceiling. So when the cgroup `berth` starts in lies inside a slice listed
  in `nest_under` (default `["app-t3code-agents.slice"]`), the parent slice is a child of it,
  `<that slice>-<slice>.slice`: `app-t3code-agents-berth.slice`, with project slices such as
  `app-t3code-agents-berth-mara.slice`. Of several listed slices that contain `berth`, the
  innermost wins.
- **Elsewhere** (a terminal, a service), or with `nest_under = []`: `<slice>.slice` (default
  `berth.slice`) at the top of the user manager, with project slices such as `berth-mara.slice`.

`berth` sets properties only on its own slices, never on a slice it nests under.

The project is the git repository the command runs in; a worktree maps to its main repository.
A `[project.<name>]` table whose `paths` list the main repository names the project; otherwise it
is the main repository's directory name (a bare `x.git` gives `x`); outside a repository it is
`misc`. A dash separates levels in slice names, so the project is escaped in the slice name as
`systemd-escape` does: `nx-rust` runs in `berth-nx\x2drust.slice`. Configuration keys stay plain:
`[project.nx-rust]`.

Each project slice has a CPU weight (`cpu_weight` of its table, else of `[project.default]`,
else 100) and a soft memory ceiling (`memory_high`, found the same way; none if unset). The parent
slice has the ceilings `memory_high` and `memory_max` for all heavy work together, in both
placements; nested, T3 Code's ceilings apply as well. Weights matter only under contention: a
project that is alone gets every core. There is no per-command CPU cap. `berth` sets these values
at run time, as `systemctl set-property --runtime` does (they last until the user manager
restarts), and only when the slices' cgroup files show other values, so the usual command starts
one `busctl` and no more: a changed configuration takes effect with the next call of `berth`, and a
removed value returns to systemd's default. `berth` reads the configuration before it waits for a
slot, so a command that was called before the change and starts after it sets the older values
again, until the next call.

A command that leaves processes behind (a daemon it started) leaves them in its scope, which stays
until they exit. Like the command, they are no longer in the agent's own scope.

### Caches

`berth` sets cache environment for the command it runs, never in global configuration. Only a
top-level command gets it: a nested `berth` inherits what the outer one set, and `BERTH_BYPASS=1`
sets nothing. `--no-cache` takes the caches away in every case.

**Rust.** The sccache wrapper is off by default: on `mara` with sccache 0.18 a new worktree built
only about 3% faster with it, a cold build that fills the cache about 6% slower, and only a rebuild
in the same worktree after `cargo clean` gained (33% faster). With `[cache].sccache = true`, and
where `sccache` is in `PATH`, the command gets
`RUSTC_WRAPPER=<runtime dir>/sccache/<project>/berth-rustc`, a link to `berth` itself, and no
other variable. The value is the same in every worktree of the project and in every run, and the
link reads its settings from beside itself, so a command that filters the environment (nx-rust's
test harness drops every `NX_` variable and a few others before it runs cargo in a fixture
workspace) keeps a working cache as long as `RUSTC_WRAPPER` survives. Some project scripts
fingerprint the environment (mara's `scripts/verify.sh` hashes `RUST*`): such a fingerprint changes
once, when `berth` first sets the wrapper, and differs between runs with and without `--no-cache`.

- Each project has its own sccache server, with its socket (`<runtime dir>/sccache/<project>/sock`)
  and its entries (`<cache dir>/sccache/<project>`, at most `[cache].sccache_size`, default
  `100G`). The cache directory is `[cache].dir`, else `$XDG_CACHE_HOME/berth`, else
  `~/.cache/berth`.
- sccache runs in client-side mode: rustc is a child of the sccache process that cargo starts, so
  the compiler runs in the command's own scope, under the project slice's CPU weight and memory
  ceiling (and T3 Code's ceilings). The server only stores and serves entries. `berth`, or the
  wrapper when the server has gone away, starts it from inside a scope of the project, so it lives
  in the project's slice too. It ends after 30 minutes without a compile, holds no slot, and
  `berth` does not wait for it.
- Worktrees of a project hit each other's entries for dependencies: a registry or git crate
  compiles in its own source directory with the same arguments, wherever the worktree is. They do
  not hit for the project's own workspace crates, nor for a dependency whose key takes a path in
  the worktree (a crate that includes generated code from its build script's `OUT_DIR`) and the
  crates built on it: sccache 0.18 hashes rustc's working directory, which cargo sets to the
  workspace root for workspace crates, and the `CARGO_*` variables and the variables a crate
  reads, verbatim. `SCCACHE_BASEDIRS` does not change that (sccache 0.18 applies it to C and C++
  only), so `berth` does not set it. For the same reason a `CARGO_*` variable whose value differs
  between worktrees, such as `CARGO_TARGET_DIR=$PWD/target`, stops all sharing between them.
- Failing open: without `sccache`, or with `[cache].sccache` false, nothing is set (and a
  wrapper of `berth`'s inherited from another command is removed). When the server cannot be
  started or reached (Codex's sandbox blocks local sockets), `berth` says so in one line
  (`berth: running without sccache: <reason>`) and runs the command without the wrapper. The
  wrapper runs rustc itself, silently, whenever sccache cannot be used: no settings, no server,
  `CARGO_INCREMENTAL=1` (which sccache refuses), or `BERTH_NO_CACHE=1`. A `RUSTC_WRAPPER` that the
  caller or `[env]` set to a program other than `berth`'s link stays as it is.

**Nx.** `berth` sets nothing for Nx. Nx 24.0.6, where neither `nx.json` nor the environment names
a cache directory, keeps one cache and one task database for all checkouts of a workspace, in
`~/.nx/<workspace id>/`, the id taken from the git remote or else the first commit, so worktrees of
a project already hit each other's entries. `NX_CACHE_DIRECTORY` would make that worse: it turns
the sharing off and puts the task database back into each worktree's `.nx/workspace-data`, and Nx
uses only entries that its task database knows.

**`--no-cache`.** `berth --no-cache <command>`, or `BERTH_NO_CACHE=1` in the environment, runs the
command without any build cache: it sets `BERTH_NO_CACHE=1` and `NX_SKIP_NX_CACHE=true` (Nx then
neither reads nor writes its cache, in nested runs too) and removes a `RUSTC_WRAPPER` that caches
(`berth`'s or sccache). The command is still queued and still runs in its project scope. Nothing
is read from or written to the caches. A nested `berth --no-cache`, below an outer `berth` that set
up caches, does the same. A process that drops the `NX_` variables gives the Nx runs it starts
their own caches, as nx-rust's test harness does for its fixture workspaces, which start empty. A
project's `no_cache` patterns make the hook add the flag for commands that are known cold-build
measurements. Cargo's own `target` directory is not touched: a clean build is `cargo clean` plus
`--no-cache`.

### Failure behaviour

`berth` fails open. If it cannot reach systemd or read its configuration, it says so on stderr
and runs the command directly; if it cannot start a cache, it says so in one line and runs the
command without it. If the runtime directory cannot be created or written, or a lock cannot be
taken, it says so in one line (and no more about the cache, whose socket lives there too) and runs
the command without a slot. When the user manager cannot be reached, refuses the scope or does
not answer within 5 seconds, that is one line (`berth: running without a systemd scope: <reason>`)
before the command runs, once, outside a scope, with its own exit status. A slice limit that is
not a size, or that systemd refuses, is reported in one line and the command runs in its scope
anyway. `BERTH_BYPASS=1` makes it run the command directly without queueing, scope or cache
environment, and without a message. The one exception is a measurement, which exits with status
75 rather than run unguarded; only `BERTH_BYPASS=1` runs it anyway.

## Hook

`berth hook claude`, `berth hook codex` and `berth hook antigravity` are `PreToolUse` command hooks
for the shell tool: Claude Code's and Codex's `Bash`, Antigravity's (`agy`) `run_command`. They read
the hook event as JSON on stdin and answer on stdout. Antigravity's also answers its `SessionStart`
event ("What the agent learns").

```jsonc
// ~/.claude/settings.json
{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [
  {"type": "command", "command": "/path/to/berth hook claude", "timeout": 10}]}]}}
// ~/.codex/hooks.json: the same with "berth hook codex", then trust it (/hooks in the CLI)
// <gemini dir>/config/hooks.json (Antigravity): a named hook, both events
{"berth": {
  "PreToolUse": [{"matcher": "run_command", "hooks": [
    {"type": "command", "command": "/path/to/berth hook antigravity", "timeout": 10}]}],
  "SessionStart": [
    {"type": "command", "command": "/path/to/berth hook antigravity", "timeout": 10}]}}
// `berth install` writes all three, and Codex's trust entry ("Installing")
```

For each simple command of the shell command line (`cd x && cargo test | tail` holds three), the
hook checks the command against the rules for its working directory. With no matches it leaves
the command alone. The examples below assume `shared = ["cargo {build,test}", "pnpm test"]`.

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

  A heavy program named like a `berth` subcommand (`hook`, `status`, `install`, `uninstall`,
  `sync`, `doctor`, `explain`) gets `berth -- <program>`, with any flags in front of the `--` (`status` becomes
  `berth -- status`), since `berth status` would run the subcommand.
- **Refuse.** Where inserting the prefix is not safe, the hook denies the call, and the reason
  tells the agent to run the command again with `berth` in front of the heavy program, with the
  agent's own command rewritten as the example. That is the case when the heavy command sits in a
  loop, `if`, `case` or function body, in `$(…)`, backquotes or `<(…)`, in a here-document that a
  shell runs (`bash <<EOF`, `cat <<EOF | sh`), behind `xargs`, `find -exec`, `parallel` or
  `eval`, or when the parser cannot read the line (unbalanced quoting, `coproc`) and its words
  show a heavy program. This fallback checks each command separately, ignoring unparseable
  inputs over 64 KiB and segments over 256 words. A line with no detected heavy program passes.
- **Pass.** Anything else is left alone, without output: cheap commands, other tools than the
  shell tool, a heavy command that already has `berth` in front of it or of a wrapper
  (`timeout 600 berth cargo test`, `berth bash -c '…'`, `berth -- status`, also inside a loop)
  and every flag it needs, `berth`'s own subcommands (`berth status`), and a command with
  `BERTH_BYPASS=1` assigned (`BERTH_BYPASS=1 cargo test`, `env BERTH_BYPASS=1 …`). Rewriting is
  idempotent.

**Measurements and cold builds.** A heavy command that matches an `exclusive` pattern of its
project gets `berth --exclusive`; one that matches a `no_cache` pattern, a cold-build measurement,
gets `berth --no-cache`; one that matches both gets both (`berth --exclusive --no-cache cargo build
--release`). An existing `berth` gets the flags it lacks, after the ones it has: `berth cargo
build` becomes `berth --no-cache cargo build`, and `berth --no-cache cargo test --release` becomes
`berth --no-cache --exclusive cargo test --release`. A flag it has (`-x` or `--exclusive`,
`--no-cache`) is not added again, and `BERTH_NO_CACHE=1` in the environment of `berth` counts as
`--no-cache`: `BERTH_NO_CACHE=1 cargo build` becomes `BERTH_NO_CACHE=1 berth cargo build`, and `env
BERTH_NO_CACHE=1 berth cargo build` passes. In `env BERTH_NO_CACHE=1 cargo build` the prefix goes
in front of `env` and would not see the variable, so it gets `--no-cache`. The project is the
project of the event's working directory, or of the directory that `cd` commands earlier in the
same list lead to (`cd ../mara && cargo test --release`).

**The prefix** is `berth` when the `berth` found on `PATH` is the running executable, else the
absolute path of the running executable, so that the rewritten command works where `berth` is not
installed. Both forms count as an existing prefix.

**The working directory** of the analysis (for `cd` and the project) is the event's `cwd`; for
Antigravity the tool call's own `Cwd` when it has one (relative to `cwd`), else `cwd`, else the
first of `workspacePaths`, and without any of them the command passes. Antigravity runs the hook in
the folder of `hooks.json`, so the hook's own working directory says nothing about the command.

**The answer.** Claude Code gets `updatedInput` with the whole tool input and no permission
decision, Codex `updatedInput` with `permissionDecision: "allow"`, a refusal `permissionDecision:
"deny"` with the reason ("Harnesses" below). Antigravity gets `{"decision": "ask", "overwrite":
{"CommandLine": "<rewritten>"}}`, which keeps its normal permission flow for the call, or
`{"decision": "deny", "reason": "<reason>"}`; a pass prints nothing, because Antigravity denies a
call whose hook prints JSON without a `decision`.

**What the agent learns** reaches Claude Code and Codex through `additionalContext` only. The first
rewritten or refused command of a session carries a short explanation: heavy commands are queued
machine-wide and the prefix was added for that; the wait counts against the command's timeout;
exit status 75 with `berth: machine busy, retry later` means wait and run the same command again,
prefix included; measurements run alone and may wait longer; `berth --no-cache <command>` (or
`BERTH_NO_CACHE=1`) runs a command without build caches, for when a build must really compile
everything; `BERTH_BYPASS=1` is the user's decision. Later commands carry one line. The first
sentence, or the one line, says so when the hook added `--exclusive` or `--no-cache`. An empty file
per session in `<runtime dir>/hook-sessions` remembers the session; when that fails, every answer
carries the explanation.

Antigravity has no such channel on a rewrite: its model sees neither the rewritten command nor a
reason, only a tool result that starts with `A pre-tool hook changed the arguments of this tool call
before it ran. Changed: CommandLine.` So the explanation goes into the conversation at its start
instead, as a system message from the `SessionStart` event (`injectSteps`), once per conversation by
construction, with no marker file. It shares the explanation's sentences except the one on the
timeout (`run_command` takes no timeout; it sends a command that outlasts `WaitMsBeforeAsync` to the
background), and adds what an agent that does not see the prefix needs: that this notice on a heavy
command means the hook added `berth`, that the command may wait in the queue and `berth` prints its
queue position on stderr, and that the wait counts as part of the command's run time. A refusal's
reason is all the model reads of it, so it carries the reason with the command to run instead and,
after it, the short form: the queue, exit status 75, `BERTH_BYPASS=1`. With a configuration that
cannot be loaded, `SessionStart` gets no answer either.

**Never in the way.** The hook starts no process. On an internal error (bad JSON, another tool
or event, a command that is not a string, an unreadable or invalid machine configuration,
unknown arguments) it exits 0 without output, which lets
the tool call continue unchanged; it exits 0 even on a usage error, because exit status 2 from a
hook blocks the call in Claude Code.

### Choosing a rule

The hook has no built-in command classifications. An empty configuration lets every command
pass. You can always type `berth <command>` yourself.

Put the rules you want to share in `.berth.toml` at the Git checkout root. For example, a
project can queue Cargo tests, reserve the machine for performance tests and leave help alone.

```toml
shared = ["cargo test", "pnpm checks:fast"]
exclusive = ["cargo test --test performance", "pnpm checks"]
skip = ["* {--help,-h,--version,-V}"]
no_cache = ["scripts/cold-build.sh"]
```

- `shared` takes one slot. `exclusive` waits to run alone. `skip` leaves the command untouched.
  `no_cache` adds `--no-cache` to either mode and takes a shared slot when it matches alone.
- Machine rules take priority. Berth checks the machine's top-level rules together with those
  of `[project.<name>]`, using `[project.default]` when there is no named table. It consults the
  checkout rules only if the machine has no matching rule for that command.
- Within either set, `skip` wins over everything, then `exclusive` over `shared`. To exempt help
  requests from a broad rule, add a `skip` pattern in the same file.
- A linked worktree uses its own `.berth.toml` and the main repository's machine settings.
  Outside a Git checkout only machine rules apply. Berth ignores a missing or invalid checkout
  file. It accepts regular files up to 64 KiB with only the four pattern lists above. Symlinks,
  resource limits and environment settings are rejected.

See [Mara](examples/mara.toml), [nx-rust](examples/nx-rust.toml) and [Zban](examples/zban.toml)
for examples to copy into individual repositories.

### Explaining a command

`berth explain [--plain|--json] [--] <command> [args...]` uses the hook's parser and rules in the current directory.
It prints the project, matching patterns and sources, and the proposed rewrite or reason for
passing or refusing. An explicit `skip` rule, an already wrapped command and an unmatched
command are reported separately. It runs no command and takes no slot. Pass a single quoted shell line to
inspect a pipeline or a change of directory. With multiple arguments it preserves word boundaries.

```sh
berth explain pnpm run checks
berth explain 'cd ../nx-rust && pnpm nx test benched | tail'
```

### Command patterns

`shared`, `skip`, `exclusive` and `no_cache` hold command patterns. A pattern is a list of words
separated by spaces:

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

Verified on this machine (Claude Code 2.1.325, Codex CLI 0.169.0, Antigravity CLI `agy` 1.5.13
through `agy acp`, as T3 Code runs it), with user-level hooks in disposable configuration
directories:

| | Claude Code | Codex | Antigravity |
| --- | --- | --- | --- |
| Hook file | `settings.json` in the config directory (`CLAUDE_CONFIG_DIR`, default `~/.claude`) | `hooks.json` in `CODEX_HOME` (default `~/.codex`) | `config/hooks.json` in the gemini directory (`--gemini-dir`; started by hand, `~/.gemini`), and no other file: with `--gemini-dir` elsewhere, `~/.gemini/config/hooks.json` is not read. Top-level keys are hook names; `PreToolUse` lists groups (`matcher`, `hooks`), `SessionStart` lists handlers; a named hook can carry `"enabled": false` |
| Fires under T3 Code | yes: T3 starts `claude` without `--setting-sources`, so user settings load | yes: T3 starts `codex app-server` with the default `CODEX_HOME` | yes, from the profile: T3 starts `agy acp --gemini-dir <profile> --app-data-dir antigravity-acp` with `GEMINI_HOME=<profile>`, the profile being `~/.t3/userdata/providers/antigravity/<hash>/`. The hook command runs through `sh -c` in the folder of `hooks.json`, with agy's environment |
| Event input | `tool_name` `Bash`, `tool_input.command` and other fields (`description`, `timeout`, `run_in_background`), `cwd`, `session_id`, `permission_mode` | `tool_name` `Bash`, `tool_input` with only `command`, `cwd`, `session_id`, `permission_mode` (`bypassPermissions` under T3 Code, `default` with an approval policy that asks) | `hookEventName` `PreToolUse`, `toolCall.name` `run_command`, `toolCall.args` with `CommandLine` and other fields (`WaitMsBeforeAsync`, `toolSummary`, `Cwd`, `IsDaemon`, `BypassSandbox`), `cwd`, `workspacePaths`, `conversationId`; no permission mode. `SessionStart` has the same common fields and no `toolCall` |
| Rewrite | `hookSpecificOutput.updatedInput` with the whole input object; no `permissionDecision`, so the normal permission flow judges the rewritten command | `hookSpecificOutput.updatedInput` with `command`, only together with `permissionDecision: "allow"` | `decision: "ask"` with `overwrite: {"CommandLine": …}`, merged into `args` (shallow). The permission flow stays as without the hook: in mode `default` the client is asked once, and the request shows the original command; in mode `auto` it is not asked. JSON without `decision` denies the call |
| What `allow` does | not sent | the rewritten command still goes through Codex's approval and sandbox: with `approvalPolicy: "untrusted"` Codex still asked to approve `berth cargo test`, and under `on-request` with `workspace-write` it still ran inside the sandbox | not sent; in mode `default` the client was still asked (the bundled documentation says `allow` approves) |
| Context for the agent | `hookSpecificOutput.additionalContext`, shown to the model as a system reminder next to the tool result, also on a refusal | the same, shown to the model as a developer message, also on a refusal | none on a rewrite: the model sees neither the new command nor a reason, only that a hook changed `CommandLine`. The `SessionStart` answer `{"injectSteps": [{"systemMessage": {"systemMessage": …}}]}` reaches the model as `The following system message was injected by a SessionStart hook: …`, and the agent could repeat it |
| Refuse | `permissionDecision: "deny"` with `permissionDecisionReason`, which the model reads as the tool error | the same; Codex appends `. Command: <original command>` to the reason | `decision: "deny"` with `reason`; the model reads `tool call denied by pre-tool hook: <reason>` as the tool error, and ran the example it gave |
| Trust | none | a hook runs only when `config.toml` has `[hooks.state."<hooks.json path>:pre_tool_use:<group>:<handler>"] trusted_hash = "<hash>"`; the app-server request `hooks/list` returns each hook's `key` and `currentHash`. An untrusted hook is skipped silently. The hash depends on the hook's definition (its event and command, for instance), not on its position or the file's path; the key holds the position | none: a hook in a fresh profile fires at once |
| Hook added while running | a running session uses it from its next tool call (the settings file watcher picked it up within seconds) | a running `codex app-server` reads `hooks.json` and the trust entries again for every `hooks/list` and every new thread: threads started or resumed afterwards run the hook; a new turn in a thread that was already open does not | a running `agy acp` reads `hooks.json` again: in a conversation that was already open, the command of the next prompt was rewritten, but that conversation's `SessionStart` had passed, so it gets no explanation; a new conversation in the same process gets both. The empty `{}` that `uninstall` leaves is accepted |

Inside Codex's `workspace-write` sandbox the user's systemd bus and local TCP are unreachable and
the runtime directory is read-only (`flock` on an existing file still works), so `berth` fails
open there. T3 Code runs Codex with full access, where everything works.

Antigravity has one other tool that starts processes, `run_workflow`, which runs a workflow script
(`Script` or `ScriptPath`, `Args`); the hook leaves it alone. In agy's mode `auto` a command runs in
agy's sandbox: its own PID and user namespaces, `NoNewPrivs`, no `XDG_RUNTIME_DIR`, no
`DBUS_SESSION_BUS_ADDRESS` and no `/run/user/<uid>`; the workspace and `TMPDIR` stay writable. There
`berth` has neither its runtime directory (unless `BERTH_RUNTIME_DIR` names a visible one) nor the
user bus: a heavy command runs at once, without a slot or a scope, after two lines on stderr, and a
measurement exits 75 every time, since it does not run unguarded. The agent can ask for a command to
run outside the sandbox (`BypassSandbox`), and in mode `auto` such a command ran without a
permission request. T3 Code uses agy's mode `auto` only for its own runtime mode Auto; in its other
modes agy stays in mode `default` and T3 Code answers the permission requests, so commands run
outside the sandbox, where everything works.

## Installing

The npm packages target Linux x64 and ARM64 with glibc 2.35+ and Node.js 24+. Use a systemd
user session for cgroup support. Put `~/.local/bin` on your `PATH`. Hooks call the native
executable at `~/.local/bin/berth` directly, so they keep working if npm clears its cache.

Use the following commands on each machine. Release candidates use
`@convesoft/berth@next` in place of `@convesoft/berth`.

```sh
npx -y @convesoft/berth install --dry-run
npx -y @convesoft/berth install
berth doctor
berth sync --dry-run
npx -y @convesoft/berth sync   # refresh the installed copy from the latest release
berth uninstall --dry-run
```

`install` and `sync` use the same procedure. Both copy the running executable and reconcile
the agent registrations. Run `berth sync` after adding an agent or a T3 Code provider. This
uses your current binary. To upgrade, run `sync` from the new version as shown above.
`install`, `sync`, and `uninstall` show the planned actions before writing files.
Use `--dry-run` to see unified diffs and pending choices without changing anything.
Plain text also includes the diffs. **`--plain` alone still applies changes.**
Repeating a completed setup with the same binary changes nothing.

When stdin, stdout, and stderr are terminals, `install` and `sync` offer choices inline.
Use **↑** and **↓** to move and **Enter** to select. At any prompt, **Esc** or **Ctrl+C**
cancels the whole plan before Berth writes any changes and exits with status 130.
For unattended setup use `--plain` with the profile policy and configuration you want.

| Option | Default |
| --- | --- |
| `--bin-dir DIR` | `~/.local/bin` |
| `--config-dir DIR` | `$XDG_CONFIG_HOME`, else `~/.config` |
| `--claude-dir DIR` | `$CLAUDE_CONFIG_DIR`, else `~/.claude` (where Claude Code reads its settings) |
| `--codex-home DIR` | `$CODEX_HOME`, else `~/.codex` (where Codex reads its hooks) |
| `--gemini-dir DIR` | `$GEMINI_HOME`, else `~/.gemini` (where `agy` started by hand reads its hooks) |
| `--t3-dir DIR` | `$T3CODE_HOME`, else `~/.t3` (T3 Code's home, which holds its Antigravity profiles) |
| `--config FILE` | `install` and `sync` can copy this file when no machine config exists |
| `--suggested-config` | `install` and `sync` write suggested hardware settings when no machine config exists. Excludes `--config FILE` |
| `--agy-profiles=auto\|symlink\|separate\|skip` | `install` and `sync` ask about each T3 profile that needs changes |
| `--no-claude`, `--no-codex`, `--no-antigravity` | skip a harness |

Setup proceeds in the following order.

1. **Binary.** Copies the running executable to `<bin dir>/berth` through a temporary file in
   the same directory and a rename, so that a `berth` that is running a command is not disturbed.
   An existing `<bin dir>/berth` that is not a berth is left alone, and then no hook is installed.
2. **Configuration.** Keeps an existing `<config dir>/berth/config.toml` and reports errors
   in it. If the file is absent, setup copies a valid `--config FILE` if supplied. Otherwise
   it shows suggested hardware settings in a dry run and asks before saving them in a terminal.
   Unattended setup can pass `--suggested-config` to write those settings. It never overwrites
   an existing file and cannot combine with `--config FILE`. Without either option, unattended
   setup leaves the file absent and Berth uses its defaults.
3. **Claude Code.** Adds to `settings.json` in the Claude directory the `PreToolUse` group
   `{"matcher": "Bash", "hooks": [{"type": "command", "command": "<bin dir>/berth hook claude",
   "timeout": 10}]}`, or, where a handler that runs `berth hook claude` (from any path) is already
   there, sets its command to the installed path. Only `hooks.PreToolUse` changes: key order and
   all other content stay, and the file keeps its indentation, so a file in the form Claude Code
   writes changes in no other byte.
4. **Codex.** The same with `berth hook codex` in `hooks.json` in the Codex home, then the trust
   entry in `config.toml` there, `[hooks.state."<key>"]` with `trusted_hash = "<hash>"`. Codex
   computes key and hash, and `berth install` asks it: it starts `codex app-server` with
   `CODEX_HOME` set and sends `hooks/list`, for the plan in a scratch Codex home that holds the
   planned `hooks.json` (which is why `--dry-run` can show the entry), and for the real Codex
   home once `hooks.json` is written. `config.toml` is a hand-edited file and is changed as text:
   the `trusted_hash` line of an existing table of that key is replaced (such as a stale entry of
   a hook that no longer exists), or a new table is appended at the end. The result is parsed and
   must equal the old file plus that entry, or nothing is written. A last `hooks/list` confirms
   that Codex reports the hook `trusted`. Without `codex`, or when its app server does not answer,
   the Codex step is skipped; no hash is guessed.
5. **Antigravity.** Updates the main `<gemini dir>/config/hooks.json` when the Gemini directory
   exists, then checks each `<t3 dir>/userdata/providers/antigravity/<profile>/config/` directory.
   The named hook `berth` gets both events shown under "Hook", the installed path and timeout 10.
   Existing settings such as `"enabled": false`, unrelated hooks, key order and indentation stay.
   A conflicting `berth` key is reported and left untouched. A file reached twice through links
   is handled once. No Gemini directory and no profiles is fine.
6. **Checks.** Runs `<bin dir>/berth --version` and warns if the shell would use a different
   executable or cannot find it. Checks each installed adapter with a simulated `cargo build`
   event and a temporary `shared = ["cargo build"]` rule. This tests rewriting without requiring
   any machine or project rules. Antigravity must also answer `SessionStart` with its explanation.

### Choosing how T3 Code shares Antigravity hooks

For a missing profile file, press Enter to link `hooks.json` to the main file. This shares
**all** hooks and future edits in both directions. Berth creates the main directory if needed.
Choose **Create separate file** for an independent file or **Skip** to leave the profile alone.
If a separate file already exists, Berth asks before adding or updating its entry. If a symlink is broken, Berth
offers to repair it. Both prompts default to skipping. Profiles already set up need no answer.

For unattended setup use one of these options.

- `--agy-profiles=auto` links missing files and broken links to the main file. It updates
  existing profile files in place and does not replace them.
- `--agy-profiles=symlink` links missing files and repairs broken links. It leaves independent
  files and valid links in place and reports any that still need an update.
- `--agy-profiles=separate` creates missing files and updates existing ones, following valid
  links to their targets. A broken link requires a separate repair decision.
- `--agy-profiles=skip` skips the T3 profile step. Profiles already linked to the main file
  still see its updates. Use `--no-antigravity` to skip both the main file and the profiles.

Without prompts or a policy, unresolved profiles are left alone. A dry run lists pending
decisions. An actual run applies the other planned changes and exits 1 for incomplete setup.

### Checking and removing an installation

`berth doctor` checks the active configuration (`BERTH_CONFIG` unless `--config-dir` overrides
it), the current checkout's `.berth.toml`, hardware settings, executable, `PATH`, runtime
directory, user systemd manager, hook registrations and Codex trust. To compare the stable
binary with a release, run `doctor` from that release. It does not change the installation.
The Codex trust check uses a temporary Codex home. Use the same `--no-*` options as at setup
for agents you do not use.

Before it changes an existing file, a run writes a backup beside it,
`<name>.berth-backup-<UTC time>` (`settings.json.berth-backup-20261115T113000Z`), and names it.
The binary gets no backup. An existing valid symbolic link is changed where it points. Every file
is written through a temporary file and a rename, and a file that changed between the plan and
the write is left alone.

`berth uninstall` removes what `install` added: the handlers that run `berth hook claude` or `berth
hook codex` (with the groups and the `PreToolUse` key that only they filled; other hooks and keys
stay), in each Antigravity `hooks.json` the handlers that run `berth hook antigravity` from the
named hook `berth` (with the hook itself when nothing but `enabled` is left in it; other named hooks
stay), the trust tables of the removed positions in Codex's `config.toml`, also a stale entry whose
hash `install` replaced, and the binary if it is a berth. Codex keys trust by position, so the trust
tables of the hooks behind a removed one move to their new positions. The machine configuration,
caches, backups and profile symlinks stay. It needs no `codex` and works on any part of an installation. A JSON
file in the form the harness writes (two spaces, final newline) comes back byte for byte after
`install` and `uninstall`; one in another form comes back with the same content, in the indentation
it had. A file that `install` created stays, as the empty object it then holds: `{"hooks": {}}` for
Claude Code and Codex, `{}` for Antigravity, which `agy` accepts. Codex's `config.toml` comes back
byte for byte when `install` appended the trust table; where it replaced a stale entry, that entry
is gone afterwards.

A successful operation exits 0. Incomplete setup or removal and problems found by `doctor`
exit 1 with diagnostics on stderr. Usage errors exit 2.

A running Claude Code session uses a new hook from its next tool call on. A running Codex app
server uses it in threads started or resumed afterwards, but not in the threads it already has
open ("Harnesses" above). T3 Code keeps one app server for all Codex threads: new threads get the
hook at once, and threads that were open during the installation get it when T3 Code restarts
its app server. A running `agy acp` rewrites commands from the next prompt on in every
conversation, and conversations started afterwards also get the explanation; those already open
do not, since their `SessionStart` has passed.

T3 Code creates a new Antigravity profile directory when its Antigravity provider configuration
changes, and `agy` then reads that profile's `hooks.json`: the new profile has no hook until
`berth sync` runs again.

## Configuration

One file per machine: `$BERTH_CONFIG`, else `$XDG_CONFIG_HOME/berth/config.toml`, else
`~/.config/berth/config.toml`. Every key is optional and the defaults work without the file.
`src/config.rs` is the reference for keys and defaults. Resource settings stay on the machine.
See [Choosing a rule](#choosing-a-rule) for the separate checkout file. Machine configurations
also accept `heavy` as an alias for `shared` and `light` as an alias for `skip`.

```toml
slots = 4                   # heavy commands at once, machine-wide
wait_shared_secs = 300
wait_exclusive_secs = 300
slice = "berth"             # parent slice; project slices are berth-<project>.slice
nest_under = ["app-t3code-agents.slice"]   # inside one of these, the parent slice is nested
                            # there (app-t3code-agents-berth.slice); [] = always top-level
memory_high = ""            # ceilings of the parent slice, systemd syntax such as "10G"
memory_max = ""
shared = []                 # queue in a shared slot
exclusive = []              # wait to run alone
skip = []                   # pass unchanged
no_cache = []               # add --no-cache

[env]                       # environment added to every command berth runs
CARGO_BUILD_JOBS = "8"

[cache]
sccache = false             # true: sccache as the Rust compiler wrapper, where it is in PATH
sccache_size = "100G"       # limit of each project's sccache entries
dir = ""                    # "" = $XDG_CACHE_HOME/berth, else ~/.cache/berth

[project.default]           # applies to projects without their own table
cpu_weight = 100

[project.mara]
paths = ["/home/me/src/mara"]            # main repositories, when the directory name is not enough
memory_high = "6G"
exclusive = ["cargo test --release"]     # measurements of this project: they run alone
shared = ["scripts/verify.sh"]           # queue this project’s script in a shared slot
no_cache = ["scripts/cold-build.sh"]     # cold-build measurements: the hook adds --no-cache
```

## Environment

| Variable | Meaning |
| --- | --- |
| `BERTH_BYPASS` | `1`: run the command directly |
| `BERTH_CONFIG` | path of the configuration file |
| `BERTH_NO_CACHE` | `1`: run without build caches, as `--no-cache` does; set by `berth` for a command run with `--no-cache` |
| `BERTH_SLOT` | set by `berth` for the command it runs: its slot, which a nested `berth` inherits while it is held |
| `BERTH_RUNTIME_DIR` | directory of lock files, queue and sockets; default `$XDG_RUNTIME_DIR/berth` |

## Exit status

Berth returns the command's own status, 75 when a measurement cannot run safely, or 127 when
the command cannot be started. Usage errors return 2 except for hooks, which always return 0.
Incomplete installation, sync or removal returns 1. So do problems found by `doctor` and errors
loading machine settings for `explain`. A successful explanation returns 0 for any decision.

## Sizing

When no machine configuration exists, `berth install --dry-run` shows suggested limits.
Interactive setup asks before saving them, and `--suggested-config` saves them without a
prompt. The hook never resizes the queue. Review the
suggestion in the session where you plan to use Berth, since enclosing cgroups can limit it.

- The hard memory budget is at most 75% of physical RAM, capped by ancestor `memory.max`.
  The soft budget is the lowest of 60% of RAM, 80% of the hard budget and ancestor `memory.high`.
- Allow one slot per four available CPU threads and 2 GiB of soft budget, with one to four
  slots total. With no memory information, suggest one slot and omit memory limits.
- Divide available CPU threads across slots, allowing one to eight Cargo jobs per slot.
  The default project gets 80% of the soft budget, or the whole budget with a single slot.

These estimates give you a starting point. `berth doctor` warns when configured limits exceed
the resources visible to the current process.

### Measurements behind the defaults

Measured on 2026-11-15 on the machine `berth` was built for (32 threads, 14 GiB RAM), with the
other agents paused, in disposable clones. `mara` is its rewrite branch (57 packages); the
`nx-rust` suite is `pnpm nx run-many -t build lint test --skip-nx-cache`. `examples/config.toml`
holds the values chosen from this.

| Workload, alone | Wall time | CPU time | Peak memory |
| --- | --- | --- | --- |
| `mara` clippy and workspace tests, cold | 11.7 s | 39 s | 1.7 GB |
| `mara` release performance test, warm | 6.4 to 7.7 s, always passing | 12 to 16 s | 1.1 GB |
| `nx-rust` suite | 223 s | 1090 s | 3.7 GB |

Mixed load: two `nx-rust` suites, two loops of `mara` checks and a loop of the performance test.

| | Without `berth` | With `berth`, 4 slots |
| --- | --- | --- |
| `nx-rust` suite | 349 s and 352 s | 270 s each |
| Performance test | 90 to 108 s, 1 of 4 failed | 8 s, passed |
| Highest load average | 35.8 | 15.5 |
| T3 Code's soft memory ceiling reached | 9787 times | never |
| `mara` checks done meanwhile | 21 per loop | 2 and 1 |

The last row is the price of a measurement: it queued after 5 seconds, waited 265 seconds for the
two running suites and held back every new heavy command meanwhile.

Four `nx-rust` suites started together:

| | Until all four ended | Each suite | Highest load | Ceiling reached |
| --- | --- | --- | --- | --- |
| Without `berth`, or 4 slots | 372 s | 366 to 369 s | 40.9 | 9938 times, 860 MB swapped |
| 3 slots | 537 s | 310 s; the fourth waited 300 s, then ran anyway | 27.1 | never |
| 2 slots | 534 s | 267 s, in two rounds | 17.8 | never |

Four at once finishes the work soonest, and the heavy work then peaks at 7.8 GB, so `slots = 4`
stays. `CARGO_BUILD_JOBS` made no difference on `mara` (8 jobs: 11.4 s; 32 jobs: 11.1 s, with
about 10% more memory and CPU time), so 8 stays: four slots of eight jobs are the 32 threads.

## Development

`cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt`. See
`AGENTS.md` for the rules that keep tests away from the live machine state. Some tests need
sccache, Codex, a systemd user manager or T3 Code's agent slice, and fail without them. Leave
those out by module, as in `cargo test -- --skip needs_sccache --skip needs_codex`.

[zban](https://github.com/convesoft/zban) stores [issues](.zban/) in Git.
[Mara](https://github.com/convesoft/mara) links [Berth contracts](docs/index.mara.md) to Rust
code and tests. Both tools are optional for building and running Berth.
Run these commands at the checkout root to find the queue rules, tests, and related work.

```sh
mara query view file-grounding --input path=src/slots.rs
mara get REQ-QUEUE-ORDER
mara query execute enforcement-links --id REQ-QUEUE-ORDER
zban list --all --search queue
```

See [Releasing Berth](RELEASE.md) for the npm packages, smoke tests and release workflow.

## License

Available under either the [MIT license](LICENSE-MIT) or [Apache License 2.0](LICENSE-APACHE).
