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
  SIGINT, SIGTERM, SIGHUP and SIGQUIT sent to `berth` reach the command. `berth` stays the
  parent of the command and creates no session or process group, so a signal to the process
  group reaches both. Where it has no slot to hold (`BERTH_BYPASS`, a nested call, an invalid
  configuration) it replaces itself with the command. Everything `berth` itself prints goes to
  stderr and starts with `berth:`.
- `berth` works in front of any command, not only Cargo and Node ones.
- To run a program whose name is a `berth` subcommand (`hook`, `status`), write `berth -- status`.

### Slots

At most `slots` heavy commands run at once machine-wide; the rest wait in arrival order. A waiting
command prints its queue position on stderr when it starts waiting and whenever the position
changes (`berth: waiting for a slot, position 2 in the queue`). A signal that ends `berth` while
it waits leaves the queue at once.

A nested call takes no second slot: in `berth pnpm test`, where pnpm runs nx and nx runs
`berth cargo build`, the inner `berth` inherits the slot of the outer one and runs at once. The
outer `berth` tells its command its slot in `BERTH_SLOT`; the inner one checks that this slot is
still held by a live `berth` that runs a command, so a stale or copied value grants nothing.

Slots are kernel locks (`flock`) on files in the runtime directory. The kernel releases them when
the holding process dies, so a killed agent never holds a slot. There is no daemon. The lock is on
a close-on-exec descriptor of `berth` itself, so a daemon that the command leaves behind (the
sccache server, the Nx daemon) holds no slot. `src/slots.rs` describes the queue.

`berth status` shows the slots, who holds each (pid, for how long, the command) and the queue in
order, including exclusive commands that run or wait. It takes no lock and never waits.

### Exclusive mode

A measurement (`--exclusive`) goes to the front of the queue, blocks new heavy commands from
starting, waits until the running ones have finished, and then runs alone. Several measurements
run one after another in arrival order. A nested `berth --exclusive` runs at once inside the slot
of the outer command; inside a shared slot it says on stderr that it does not run exclusively.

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
one `busctl` and no more: a changed configuration takes effect on the next command, and a removed
value returns to systemd's default.

A command that leaves processes behind (a daemon it started) leaves them in its scope, which stays
until they exit. Like the command, they are no longer in the agent's own scope.

### Caches *(planned)*

`berth` sets cache environment for the command it runs, never in global configuration:
`sccache` as the Rust compiler wrapper, set up so that worktrees of one project hit each other's
entries, and one Nx cache directory per project.

`berth --no-cache <command>`, or `BERTH_NO_CACHE=1` in the environment, runs the command without
any build cache: no sccache wrapper, and Nx told to skip its cache. The command is still queued
and still runs in its project scope. Nothing is read from or written to the caches. A project's
`no_cache` patterns make the hook add the flag for commands that are known cold-build
measurements. Cargo's own `target` directory is not touched: a clean build is `cargo clean` plus
`--no-cache`.

### Failure behaviour

`berth` fails open. If it cannot reach systemd, start a cache or read its configuration, it says
so on stderr and runs the command directly. If the runtime directory cannot be created or written,
or a lock cannot be taken, it says so in one line and runs the command without a slot. When the
user manager cannot be reached, refuses the scope or does not answer within 5 seconds, that is one
line (`berth: running without a systemd scope: <reason>`) before the command runs, once, outside a
scope, with its own exit status. A slice limit that is not a size, or that systemd refuses, is
reported in one line and the command runs in its scope anyway. `BERTH_BYPASS=1` makes it run the
command directly without queueing, scope or cache environment, and without a message. The one
exception is a measurement, which exits with status 75 rather than run unguarded; only
`BERTH_BYPASS=1` runs it anyway.

## Hook *(planned)*

`berth hook claude` and `berth hook codex` are `PreToolUse` command hooks for the shell tool. They
read the hook event as JSON on stdin and answer on stdout.

- A heavy command is rewritten to its prefixed form. Where a rewrite is not safe, the hook refuses
  the call and tells the agent the prefixed form.
- It sees through wrappers: `timeout`, `env`, `nice`, variable assignments, `cd x &&`, `bash -c`.
- A command that matches an `exclusive` pattern of its project gets `--exclusive`.
- What the agent needs to know reaches it through the hook's output (`additionalContext`): that
  waiting counts against its command timeout, and what `machine busy, retry later` means.

Verified on this machine (Claude Code 2.1.325, Codex CLI 0.169.0), with user-level hooks in
disposable configuration directories:

| | Claude Code | Codex |
| --- | --- | --- |
| Hook file | `settings.json` in the config directory (`CLAUDE_CONFIG_DIR`, default `~/.claude`) | `hooks.json` in `CODEX_HOME` (default `~/.codex`) |
| Fires under T3 Code | yes: T3 starts `claude` without `--setting-sources`, so user settings load | yes: T3 starts `codex app-server` with the default `CODEX_HOME` |
| Event input | `tool_name` `Bash`, `tool_input.command` and other fields, `cwd`, `session_id` | `tool_name` `Bash`, `tool_input.command`, `cwd`, `session_id` |
| Rewrite | `hookSpecificOutput.updatedInput` with the whole input object; no `permissionDecision` is needed, and leaving it out keeps the normal permission flow | `hookSpecificOutput.updatedInput` with `command`, only together with `permissionDecision: "allow"` |
| Context for the agent | `hookSpecificOutput.additionalContext` | the same |
| Refuse | `permissionDecision: "deny"` with `permissionDecisionReason` | the same |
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
nest_under = ["app-t3code-agents.slice"]   # inside one of these, the parent slice is nested
                            # there (app-t3code-agents-berth.slice); [] = always top-level
memory_high = ""            # ceilings of the parent slice, systemd syntax such as "10G"
memory_max = ""
heavy = []                  # further command patterns the hook treats as heavy
light = []                  # command patterns that are never heavy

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
exclusive = ["cargo test --test performance"]   # measurements of this project
heavy = ["scripts/verify.sh"]
```

## Environment

| Variable | Meaning |
| --- | --- |
| `BERTH_BYPASS` | `1`: run the command directly |
| `BERTH_CONFIG` | path of the configuration file |
| `BERTH_SLOT` | set by `berth` for the command it runs: its slot, which a nested `berth` inherits while it is held |
| `BERTH_RUNTIME_DIR` | directory of lock files, queue and sockets; default `$XDG_RUNTIME_DIR/berth` |

## Exit status

The command's own status; 75 when a measurement does not run (it gave up waiting, or the queue or
the configuration cannot be used); 127 when the command cannot be started; 2 for a usage error of
`berth` itself.

## Development

`cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt`. See
`AGENTS.md` for the rules that keep tests away from the live machine state.
