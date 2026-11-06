# runtime/ — execution

## Purpose

The boundary between deciding and doing. A service says "start this sandbox";
this layer knows how that is actually performed, and nothing above it knows.

## Why a trait

The product runs on Docker today and on OpenShell gateways next. Keeping the
adapter behind `RuntimeAdapter` means that change is one file, and it means the
services can be tested against `FakeAdapter` without a container runtime.

## Security rules

1. A command is an argument vector. No shell string is ever built from a name, a
   label, or anything else that came from a request.
2. Only images from the approved catalogue may be started; the sandbox service
   rejects an unpinned image before this layer is reached, and this layer refuses
   one too rather than trusting the caller.
3. A new container runs without privileges: no privileged mode, no host network,
   dropped capabilities, resource limits set.
4. The adapter holds the only path to the container socket, and that socket is
   mounted into the runner, not into the API.

## Files

| File | Responsibility |
|---|---|
| `mod.rs` | The `RuntimeAdapter` trait (create, inspect, list, lifecycle, logs, exec, `exec_with_stdin` for a value that must not become an argument, hardware, processes, inventory, build, model download/serve/stop, terminal, root usage, root change checks and root purge), the `TerminalSocket` port, and its errors |
| `http_runner.rs` | Adapter that speaks to the sandbox runner's internal API, including the running and served image ids the runner reports for a sandbox, and the `du`, `find` and directory-removal answers for a root (`/v1/roots/usage`, `/v1/roots/changed`, `/v1/roots/purge`). The image listing gets `IMAGE_LIST_TIMEOUT` (10 s) instead of the client-wide bound: the runner answers it with one Docker call per image, so it is slower than any other read and must not hold a worker for 660 s |
| `fake.rs` | In-memory adapter for tests, including a terminal whose other end the test drives, a call log of container removals and root purges (in order), a switch that makes every `root_purge` fail, and a host load that carries a disk figure (`disk.total/used/free`) like the runner's. Its forward states carry no host key fingerprint, which is the honest answer from a fake |

## Extending

Implement `RuntimeAdapter`, add it to the construction in `main.rs`, and say in
the module docs which guarantees it does *not* provide. A fake that quietly
satisfies more than the real thing hides bugs.

## SSH to a machine that is not a sandbox

`remote_ssh_run` is the runner's one outward door (ADR 0057): a script, an
environment, and one credential that is used for that call only. The control
plane never speaks SSH itself, so the credentials live in one request and in
nothing else. `RemoteSshRun.jump` adds a second hop for a node behind its gateway
(ADR 0072); the gateway has its own login and key, so the jump is not a relay
that shares the target's credential. `router.rs` hands the request to the local
runner, which is the only one allowed to reach outside the overlay; the service
layer decides whether the path is direct or through a jump before the request is
built.

## Hardware and builds

`hardware()` returns the runner host's raw `/proc/cpuinfo`, `/proc/meminfo`,
and `nvidia-smi` text plus whether the Docker daemon has an NVIDIA runtime.
Raw rather than parsed, because the parsers are tested Rust in
`services/model_service.rs`. `build()` sends a generated Dockerfile and gets an
image tag back; the runner only accepts tags under `nestbox-recipe/`.

## Live reads

`processes()` and `inventory()` are questions about a container *now*, so they
are calls rather than stored state: the runner answers with `docker top` and with
the output of a probe script that ships in its own image.

Both are parameterless on the container side. The `ps` column set and the probe
script are the runner's, never the request's, so neither an agent inside the
container nor a caller outside it can steer what is read. The process table comes
back typed and capped (the runner says whether it cut it); the inventory comes
back as the probe's document, because the runner may gain a section and the table
it lands in has fixed columns — `services/inventory_service.rs` is what rebuilds
it by allow-list, and that rebuild is where a value would be rejected.

## The terminal

`open_terminal` is the one method that returns a live channel instead of a
finished answer, because a shell is a conversation. Two things follow:

1. **It is a port, not a socket.** `TerminalSocket` is a trait, so the session
   rules in `services/terminal_service.rs` are tested against a fake, and the day
   the runtime is an OpenShell gateway exactly one adapter changes.
2. **The command is fixed.** The runner starts `bash` with a PTY; nothing from a
   request reaches the command line. This layer moves bytes and a resize frame,
   and nothing else.

The runner demands a node token on the upgrade. `HttpRunner` reads it from
`NESTBOX_NODE_TOKEN_FILE` (preferred, ADR 0005) or `NESTBOX_NODE_TOKEN`, and
sends it as the second entry of `Sec-WebSocket-Protocol` — a header, not a query
string, because a URL ends up in access logs and in error messages. With no token
configured the runner refuses every terminal, which is the honest failure: the
runner also sits on the sandbox network, so an unauthenticated endpoint there
would let one container open a shell in another.

It is read **when a terminal opens**, not cached at start (ADR 0016): rotating
the file applies to the next session without restarting the API. One consequence
is worth knowing: the value must be a single header token — hex, not base64,
whose `+`, `/` and `=` the handshake parser rejects with a bare 400.

A text frame from the runner is output, except a JSON object with
`"type":"close"`, which is the reason the session ended. `close_control_frame`
is that rule, and it is unit-tested here rather than trusted.

## The dispatcher

`router.rs` implements `RuntimeAdapter` in front of one runner per node (ADR 0047). A call about a
sandbox goes to the runner of the node it is placed on (looked up once, remembered); `create` carries
its node in the spec; `list` merges every runner that answers. It does not decide placement and does not
fail a sandbox over to another node. `for_node` gives the adapter of one node for the calls that name a
node instead of a sandbox (hardware, images, snapshots).

`download_model` and `serve_model` belong to that second group: the request names the install's node,
so both follow `request.node_id` — a joined node fetches and serves on its own disk. `stop_model`,
`model_logs`, `model_metrics`, and `delete_model_artifact` take that node id as well: a model key alone
does not say which machine serves it, and stopping on the control plane while the joined node keeps the
container running is the bug this routing removes. `None` means the local runner. The unit test
`a_stop_for_one_node_never_reaches_the_local_runner` holds the fake adapters to that.

`RuntimeRouter::host_load_for(node)` asks the runner of that node (a remote adapter for a joined node, the local one otherwise);
the node summary calls it with a 3 s timeout and shows the load as unknown when it fails. The answer's
`disk` block is `{"total", "used", "free"}` in bytes or `null`; `readyz` reads it to report the free disk.
