# deploy/scripts — the operator's own tools

## Purpose

Scripts an operator runs on the appliance or on a Proxmox host: bootstrap, deploy, certificates,
node images, backups, and the acceptance runs that prove a feature on the live box instead of in a
unit test. Nothing here is imported by a service; each script is started by hand or by a runbook.

## Conventions

- Shell: `#!/bin/sh` + `set -eu` (or `set -euo pipefail` where bash is required), variables quoted.
- Python: standard library only, `argparse` for inputs, no secrets in output, and a non-zero exit
  code when an assertion failed.
- An acceptance script builds its own artefacts under a unique prefix and removes them again, so
  it can run on the shared dev appliance while somebody else works on it.
- An acceptance script that starts a job tags it `params: {"source": "acceptance"}`. The API copies
  the tag into the job payload and the console's Tasks tab hides such a job, so a test run never
  fills the operator's own list. A token is never printed: where a check needs one, it is read by
  the process that already holds it and only the resulting status reaches the output.

## Files

| File | What it does |
|---|---|
| `acceptance-control-center.py` | Acceptance for the Control Center routes (tree, search, bulk, clusters, node summary, alerts, mounts, quick, preview, permissions), the accounting proxy's own model route, a bulk action that really succeeds, an allow with no end that answers an alert, the help files and the console bundle. `--environment <uuid>` sends `x-nestbox-environment` and asserts `/auth/me.environment_id` first, then stops instead of grading a data center nobody asked for. `--docker` says how to reach the Docker CLI for the proxy probe (`sudo -n docker`, or an `ssh … sudo -n docker` prefix). Prints `ok`/`WARN`/`FAIL` per check. Check 11 takes its asset list from the table in `services/web-console-solid/public/illustrations/AGENTS.md` and fails (not warns) on a non-200, a wrong `Content-Type` or an asset under 1 KB. |
| `acceptance-agent-mode.py` | Acceptance of one agent's switchable sign-in mode. Reads the modes, switches gateway → subscription → gateway with restart `idle`, and after each switch asserts the launcher's mode file, that `~/.nestbox/env.sh` assigns no gateway variable (it carries PATH, the proxy and the trust bundle only, ADR 0055), what the launcher really hands the agent (a stub run through `~/.nestbox/bin/<agent>`: credential present and the base URL routed as `/s/<sandbox>/…` through the accounting proxy in gateway mode, both stripped in subscription mode), the `control` summary's mode, the `pushed the OpenShell policy` line in the API log, and that the container was kept. Asserts `/models/offered` lists models for omniroute, sends one tiny completion in gateway mode the same way — the stub first on `PATH`, so the launcher selects the endpoint — trying the offered models in order until one answers 2xx (one model per provider, at most `MODEL_ATTEMPTS`, each refusal printed with its reason, because a gateway lists plans whose quota is spent), then waits for its accounting row and reports a missing one with the accounting proxy's own `accounting row dropped` line. On a Docker-run sandbox the endpoint is the accounting proxy's compose address, because the deployment-wide address names the gateway (ADR 0069). Ends in the mode it started in. `--environment`, `--sandbox`, `--docker` as above; prints one `PASS`/`FAIL` line per assertion (`SKIP` where the box cannot answer) and exits 1 on any FAIL. |
| `acceptance-control-center-browser.md` | Browser checklist the coordinator walks with a signed-in user after the script passes; items 17–19 cover the dock's Tasks tab and the unlimited allow. |
| `acceptance-egress.py` | Acceptance of the egress chain of one named sandbox, the nine steps of `docs/brain/egress-decision.md`: the proxy address agrees in `~/.nestbox/env.sh`, in the container and in the running Chrome and resolves (1) — read from Chrome's own environment where the runtime allows it, otherwise from the `--proxy-server` on its command line, because a gateway sandbox's exec session is in another user namespace and cannot open any process's environment — Chrome runs with `--proxy-server` (2), `~/.nestbox/ca-state` is `trusted` (3), an unrouted host is refused or the mode says it allows everything (4), the refusal becomes an alert within 20 s (5), a 15-minute window allows it and its close refuses again (6), allow-everything does the same for a second host (7), a DNS deny is refused on the channel the runtime really has — a lookup on `dns` where the sandbox resolves names, a proxy request with `reason: rule` on `tunnel` where it has no resolver (8), and Chrome loads `www.speedtest.net` through `Page.navigate` on port 9222 without `net::ERR_*` (9). `--docker` is the prefix that reaches the Docker CLI (`sudo -n docker`, or an `ssh … sudo -n docker`); a `docker` sandbox runs every in-sandbox command through it, while an `openshell` sandbox runs them through the platform's own route (`openshell sandbox exec <name> --no-tty --no-login-shell -- sh -s` on the box) because `docker exec` there lands in a `network=none` namespace where the proxy name does not resolve — for that runtime `--docker` only names the box and how to reach it. Chrome is found by its command line, not `/proc/<pid>/exe`, which a gateway sandbox's exec session cannot read. Shell scripts and the DevTools client travel on stdin, so no quoting has to survive that hop. Closes every window it opened, turns allow-everything off and deletes the DNS rule again, also after a failed step; a DNS step that the runtime cannot report is a FAIL naming that reason, never a pass. Prints `ok`/`WARN`/`FAIL` per step. |
| `acceptance-image-builder.py` | Acceptance for the image-builder catalogues, repositories, MCP assignments and templates. |
| `acceptance-model-cluster.py` | Acceptance that a model cluster routes: plants two stub upstreams inside the accounting proxy, two throw-away members and a `round_robin` cluster, sends ten requests through `/c/<cluster_id>/…`, asserts both members answered and that traffic survives one member being stopped, then removes everything. The stub program travels on stdin into `/tmp/acc-stub-<marker>.py` inside the proxy and is removed in cleanup, so an `ssh … sudo -n docker` hop never reads a multi-line argument; a non-2xx answer is reported with the error body's `error.code`. Prints `ok`/`WARN`/`FAIL` per check. |
| `acceptance-workbox-control.py` | Acceptance for the workbox controls: agent sign-in modes, live egress mode, evaluation window, presence, model grants, tunnels, move preflight, control overview. Prints one German `CLEARAND` line per assertion. |
| `backup-control-plane.sh` | Back up PostgreSQL and, separately, the key that opens every stored secret. |
| `bootstrap-appliance.sh` | Run once as root on a fresh Ubuntu 24.04 appliance. |
| `deploy-appliance.sh` | Apply the pushed branch to the dev appliance. Refuses to start below 15 GB free on the box and prunes builder cache older than a day afterwards. |
| `make-egress-ca.sh` | Create the CA the egress proxy signs sandbox certificates with. |
| `lint-rust.sh` | Rust formatting and lints for the files a change touched, not the crate (ADR 0070): inside the image the control API's Dockerfile builds with (the tag is read from that Dockerfile), `rustfmt --edition 2024 --check` on every `.rs` file changed since `FMT_BASE` (default `7e3ad7c`, empty means the whole crate), then `cargo clippy --all-targets --message-format=short` whatever the first gate said — fatal only for findings in those files, the rest counted. For hosts with no Rust toolchain; `DOCKER="sudo -n docker"` on the appliance. |
| `make-node-seed.sh` | Write a NoCloud seed ISO that makes a fresh cloud image join as a node. |
| `make-proxmox-template.sh` | Prepare the Proxmox template rented nodes are cloned from. |
| `publish-node-images.sh` | Put the images a joining node needs into the registry on this host. |
| `proof-egress-websocket.py` | Prove that the inspected egress hop carries a WebSocket handshake: piped into a sandbox (`docker exec -i … python3 -`), it prints `connect:`, `tls:`, `handshake: HTTP/1.1 101` and `echo: OK`, and exits 1 at the step that failed. The decision is checked in the proxy's log. |
| `set-inference-key.sh` | Place the inference credential where the seeded provider profile expects it. |
| `sync-egress-ca.sh` | Copy this node's egress CA into every agent image context. |
| `verify-model-serving.sh` | Acceptance: an install becomes an answering model server. |
| `verify-persistence.sh` | Acceptance: recreate the sandbox and the file is still in the home. |
