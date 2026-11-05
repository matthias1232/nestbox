# claude-code/ — the Claude Code sandbox image

## Purpose

Claude Code and the Codex CLI in one image, for an agent sandbox a person reaches
over SSH (`ssh -t ... nestbox@node claude`). The image is the pin: the control
plane records `nestbox-claude-code:local` and the build log holds the resolved
version.

## Files

| File | Responsibility |
|---|---|
| `Dockerfile` | node 22 base, graphify, the two CLIs in a user prefix, and the sandbox user |

## What the image decides, and why

| Decision | Why |
|---|---|
| The account is created before the installs, as uid 10001 | A gateway sandbox runs the workload as 10001 and refuses a working directory that belongs to another user. A bare `useradd` gives 1001, and then no sandbox of this image starts: OpenShell reports `OCI WorkingDir is not usable by the sandbox identity` and the create ends as a boundary that received SIGTERM before supervisor confirmation |
| The identity is *checked* after the installs, not created behind a guard | `id -u nestbox >/dev/null \|\| useradd -u 10001` skips silently when the account already exists, so it hid the wrong uid instead of failing the build. `test "$(id -u nestbox)" = 10001` fails the build and says why |
| Both CLIs go into `~/.local` | `docker exec` and the SSH door find them without a login shell reading `~/.bashrc` |
| `~/.nestbox/bin` comes first on PATH | The launcher is written there at run time; a process that finds the vendor binary first ignores the sign-in mode, so the mode switch would silently do nothing (R04) |
| The version is an `ARG`, never `latest` | A silent upgrade would change what the agent inside the sandbox sees |
| The credential is not baked in | `ANTHROPIC_API_KEY` arrives in the sandbox environment, or the operator signs in on first run (ADR 0005) |

The identity rule is checked for every image in this folder by
`../test_sandbox_identity.py`.
