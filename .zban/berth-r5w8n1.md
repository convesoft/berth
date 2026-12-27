---
title: Return 126 for a program that cannot run
status: todo
type: bug
priority: low
created_at: 2026-12-27T00:05:47Z
---

The README promises status 127 when the command cannot start. A shell separates two cases: 127 if the program does not exist, and 126 if it exists but cannot run. A script that checks for 126 or 127 therefore gets a different answer through `berth`.

Measured with Berth 0.1.0 and Bash:

| Program | Bash | `berth` |
| --- | --- | --- |
| Does not exist | 127 | 127 |
| Not executable | 126 | 127 |
| Its interpreter does not exist | 126 | 127 |

`CANNOT_RUN` in `src/run.rs` is 127 for every error. A missing interpreter gives the same error as a missing program (`ENOENT`), so that case needs a look at the file.

- [ ] Decide whether to follow the shell here, and change the README if so
- [ ] Return 126 when the program exists
