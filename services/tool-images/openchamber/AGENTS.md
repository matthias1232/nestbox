# openchamber/ — the OpenChamber agent pack image

`entrypoint.sh` is the container command of the `openchamber` pack. It makes a UI
password (given or random, printed once to the sandbox log), then runs
`openchamber serve` in a restart loop: the process writes its PID to
`/tmp/nestbox-agents/openchamber.pid`, and a stopped server is started again
after 2 s. A sign-in mode change therefore restarts the process and not the
sandbox, and the sources `~/.nestbox/env.sh` on every start so the changed
environment takes effect.

`sh -n entrypoint.sh` must pass; the file is embedded in the generated
Dockerfile and hashed into the image tag, so editing it produces a new image.

The image puts `/home/nestbox/.nestbox/bin` before `~/.local/bin` on PATH. The
entrypoint sources `env.sh`, but the `opencode` child it spawns inherits its own
PATH; with the launcher first, the sign-in mode reaches that child too (R04).

The image creates the `nestbox` account as uid 10001 before the installs run, and
checks the uid after them. A gateway sandbox runs the workload as 10001 and
refuses a working directory owned by another user, so an image whose account kept
`useradd`'s own choice (1001) starts no sandbox at all: OpenShell reports
`OCI WorkingDir is not usable by the sandbox identity` and the create ends as a
boundary that received SIGTERM before supervisor confirmation.
`../test_sandbox_identity.py` checks the rule for every image in this folder.
