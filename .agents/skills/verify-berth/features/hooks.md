# Hooks and commands

## Sub-features

Check REQ-HOOK-FAILURE, REQ-REWRITE, and REQ-COMMAND.

## How to get to it (user POV)

Agents invoke `berth hook` with `claude`, `codex`, or `antigravity`.
People and agents both run `berth <command>`.

## Driving it with the process tests

Start in the checkout with a built binary.

- Run `printf 'bad input' | probe hook codex`. Check exit 0 and empty stdout.
- Run `cargo test --test hook` for all three adapters and compare rewrites with explain.
- Run `cargo test --test slots stdin_stdout_stderr` for the launched command's streams.

## Gotchas

A pass produces zero bytes. JSON reports belong to the inspection commands.
Do not pass report flags to the adapters.
