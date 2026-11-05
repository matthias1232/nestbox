# tool-images/ — the images a sandbox runs

## Purpose

One folder per tool image that a sandbox can be built from, plus the supervisor
script that runs inside a recipe image. The control plane records an image tag
(`nestbox-<pack>:local` or `nestbox-recipe/<name>:<digest>`); the image itself is
the code that runs when a sandbox starts.

## The sandbox identity

A gateway (OpenShell) sandbox runs the workload as **uid 10001** and refuses an
image whose working directory belongs to another user. OpenShell reports that as
`OCI WorkingDir is not usable by the sandbox identity`; through the create path it
arrives as "sandbox boundary received SIGTERM before supervisor confirmation"
after the boundary has restarted a few times, which says nothing about the image.
An account created with a bare `useradd` therefore breaks every sandbox of that
image, and a later `id -u nestbox >/dev/null || useradd -u 10001` guard does not
repair it: the guard skips, and the first `useradd` keeps the uid it picked (1001).

Every image whose final `USER` is `nestbox` must create that account with
`--uid 10001 --gid 10001` and own its `WORKDIR` with it. `test_sandbox_identity.py`
checks this for every `Dockerfile` here; it runs without Docker.

## The launcher comes first on PATH

The agent images put `/home/nestbox/.nestbox/bin` before `~/.local/bin`. The
control plane writes that directory at run time (ADR 0054); when it comes first, a
non-login shell, a supervisor child and `docker exec` start the agent through the
launcher, so the chosen sign-in mode is true for every process. Without it only a
login shell that sourced `env.sh` sees the launcher, and a mode switch silently
does nothing for the supervisor (R04). The directory is absent until the first
install, and PATH lookup skips it harmlessly.

## Files

| Path | Responsibility |
|---|---|
| `claude-code/` | Claude Code and the Codex CLI, for an agent sandbox over SSH |
| `desktop/` | the desktop pack: VNC, XFCE, Chrome, monitor layout, `desktop-control` |
| `git/` | git and the basic tooling, `sleep infinity` |
| `hermes/` | Hermes Agent, pinned to the appliance endpoint |
| `mcp-hub/` | the MCP hub image (runs as `mcp`, not as a sandbox workload) |
| `media-mcp/` | the media MCP image (runs as `media`, not as a sandbox workload) |
| `openchamber/` | OpenChamber's server |
| `openclaw/` | OpenClaw |
| `supervisor/` | `supervisor.py`, the in-sandbox supervisor of a recipe image |
| `ubuntu-dev/` | the plain Ubuntu base a recipe starts from |
| `test_sandbox_identity.py` | the sandbox identity rule, over every `Dockerfile` |

## What every agent image carries

Every image here that a **sandbox workload** runs (the `nestbox` uid 10001) carries
`tmux` — the console's terminal tabs attach to their own session — and `graphify`,
the local knowledge-graph MCP server. The `graphify` registry row (migration
`0046`) has `packs = {}`, so it is offered in every pack, and a stdio server runs
*inside* the sandbox: without the command on the image's `PATH` the server cannot
start. The pin is `graphifyy==0.7.5` everywhere; a silent upgrade would change the
graph format an agent reads. The Debian images use a venv in `/opt/graphify` (PEP
668); the Alpine `git` image installs into the system Python, because Alpine does
not mark itself externally managed.

`mcp-hub/` and `media-mcp/` are services, not sandbox workloads (they run as
`mcp` and `media`), so they carry neither.

## Running the tests

```bash
python3 -m unittest discover -s services/tool-images -p 'test_*.py'
python3 -m unittest discover -s services/tool-images/desktop -p 'test_*.py'
```

The `desktop/` tests read scripts and captured `xrandr` output, and the identity
test reads `Dockerfile`s; neither needs a container.
