---
title: Suspend with a command that suspends itself
status: todo
type: bug
created_at: 2026-12-27T00:05:47Z
---

When the command of `berth` stops itself, `berth` keeps waiting. The shell never gets the terminal back, and `jobs` shows the job as running, so `fg` and `bg` cannot continue it. Ctrl-Z works, because the terminal then stops the whole process group.

Reproduce with Berth 0.1.0 in an interactive Bash:

```sh
sh -c 'kill -STOP $$; echo resumed'; echo stopped $?; fg            # stopped 147, resumed
berth -- sh -c 'kill -STOP $$; echo resumed'; echo stopped $?; fg   # hangs
```

SIGTSTP gives the same result. The process list shows the command in state `T+` and `berth` in `S+`. The loop in `signals::wait` (`src/run.rs`) waits only for `WEXITED`.

`dev` (convesoft/dev) had the same problem without Berth and now stops itself too. It does so only if a shell with job control started it, because a script could not continue it. See `follow_suspension` in its `dev/process.blood`. `dev` records the behavior through Berth as a limit in ADR-BERTH-FIRST.

- [ ] Stop `berth` with the signal that stopped its command, if a shell with job control can continue it
- [ ] Continue the command when `berth` continues
- [ ] Decide whether a suspended command keeps its slot
- [ ] Test it in a terminal, also from a script without job control
