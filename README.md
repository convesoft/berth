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

`berth [-x|--exclusive] [--no-cache] [--] <command> [args...]`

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

### Caches

`berth` sets cache environment for the command it runs, never in global configuration. Only a
top-level command gets it: a nested `berth` inherits what the outer one set, and `BERTH_BYPASS=1`
sets nothing. `--no-cache` takes the caches away in every case.

**Rust.** Where `sccache` is in `PATH` (and `[cache].sccache` is not false), the command gets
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
- Failing open: without `sccache`, or with `[cache].sccache = false`, nothing is set (and a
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
sccache = true              # sccache as the Rust compiler wrapper, where it is in PATH
sccache_size = "100G"       # limit of each project's sccache entries
dir = ""                    # "" = $XDG_CACHE_HOME/berth, else ~/.cache/berth

[project.default]           # applies to projects without their own table
cpu_weight = 100

[project.mara]
paths = ["/home/me/src/mara"]            # main repositories, when the directory name is not enough
memory_high = "6G"
exclusive = ["cargo test --test performance"]   # measurements of this project
heavy = ["scripts/verify.sh"]
no_cache = ["scripts/cold-build.sh"]    # cold-build measurements: the hook adds --no-cache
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

The command's own status; 75 when a measurement does not run (it gave up waiting, or the queue or
the configuration cannot be used); 127 when the command cannot be started; 2 for a usage error of
`berth` itself.

## Development

`cargo build`, `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt`. See
`AGENTS.md` for the rules that keep tests away from the live machine state.
