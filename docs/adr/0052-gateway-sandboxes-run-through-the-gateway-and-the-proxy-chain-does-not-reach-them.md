# 0052 — Gateway sandboxes are driven through the gateway, and the proxy chain does not reach them

## Context

OpenShell is the default runtime. A gateway sandbox is a Docker container with a
boundary inside it: the supervisor gives the workload its own network namespace,
the environment and the policy, and decides every connection (OPA, and an L7
parser for HTTP and MCP).

Three things turned out to be different from a Docker sandbox, and each one broke
something that had worked there.

## Findings (OpenShell 0.1.6, verified on the appliance)

* **`docker exec` runs outside the boundary.** No proxy, no CA, no route: `curl`
  answers 000 and the CA file is present but unused. A terminal, a probe or a
  desktop bridge started that way sees a different machine than the agent.
* **The filesystem policy is startup-only and tight.** Only `/tmp` and `/dev/null`
  are writable. `tmux` needs `/dev/ptmx` and `/dev/pts`, Chrome and the VNC server
  need `/dev/shm`, and the X server compiles its keymap into `/var/lib/xkb`.
* **The syscall filter refuses every `setuid`-family call, even to the same id.**
  The X server starts `xkbcomp` through a helper that calls `setuid(getuid())` and
  treats the refusal as fatal ("Failed to compile keymap").
* **A connection to our egress proxy is parsed as HTTP and `CONNECT` is rejected**
  ("request-target is not a valid origin-form path"), with or without
  `protocol: tcp` on the endpoint. A forward proxy chained behind the gateway's own
  proxy therefore does not work. Reverse-proxy style routes (origin-form requests,
  such as the accounting proxy's `/s/<sandbox>/…`) do.
* The gateway runs the command it is given *instead of* the image's entrypoint.

## Decision

* **Everything that looks into or acts on a gateway sandbox goes through the
  gateway** (`gateway_exec.py`): the terminal (`sandbox exec --tty` on a local PTY,
  `tmux` inside, so a session outlives the browser), the desktop bridge (`sandbox
  exec` pipes to the sandbox's loopback VNC port), and the probes for processes,
  connections, commands and inventory.
* **The runner gives every gateway sandbox a filesystem policy** with the devices a
  terminal and a desktop need, at creation. The desktop image ships a ten-line
  preload library (`idfix.c`) that answers `setuid(getuid())` with success; it
  cannot change an identity, and every other call still reaches libc.
* **Recipe images run as `nestbox`**, not root: the gateway refuses a working
  directory its user cannot write. The user is added after all install steps, so
  cached layers stay valid. A recipe sandbox starts `nestbox-entrypoint`
  explicitly.
* **Crashed gateway sandboxes come back.** OpenShell ends a workload whose
  supervisor lost the gateway (phase `Error`). The reconcile loop restarts (stop,
  start) any sandbox that is `running` in the database but not on the runtime, with
  doubling back-off and an audit line per attempt. A stopped sandbox is left alone.
* **Gateway sandboxes are observed and governed by the gateway.** Live traffic comes
  from its OCSF events (binary, destination, decision, DNS); rules are pushed as
  gateway policy. Reading TLS bodies for chats and token use needs the egress proxy
  and so needs the Docker runtime; `direct` also stays on Docker.

## Consequences

The egress modes `transparent` and `hybrid` ("agents only") have an effect only on
the Docker runtime. On a gateway sandbox, usage can still be measured for agents
that are pointed at the accounting proxy by path, but not from a signed-in account's
direct calls. This is a product decision still to be made: either reading modes put
a sandbox on Docker, or the gateway's L7 inspection is extended.

## Amendment 2026-11-05 — the OpenShell hop carries no sandbox identity

Measured on `desktop-os` (recipe image tag 9604) while the acceptance script ran.
This amendment records what the gateway hop can and cannot tell the egress proxy,
and why the console states the limit instead of promising an answer.

### The identity gap

The supervisor does not forward the sandbox's request. It opens its own TCP
connection to the loopback publish (`127.0.0.1:18087` → Envoy `:3128`) from the
box's network namespace and relays the sandbox's bytes. Envoy therefore sees a
connection from the host itself. Its authorization call carries no
`x-nestbox-source-ip` that belongs to a sandbox, so
`api::policies::resolve_source` asks the runner for the containers holding that
address, finds none, and returns `None`. There is no header to fall back on: the
supervisor sets neither `x-nestbox-sandbox` nor `x-nestbox-sandbox-id`.

`policy_service::check` handles that honestly: the decision is stored with
`sandbox_id = NULL` and the explanation "The proxy did not identify a sandbox, so
no window or rule applies." Three consequences follow, and all three are visible
in the product:

* `alert_service::alert_of` needs a sandbox id, so **no alert is raised**. The
  refusal is still in the traffic history, but it never reaches the red lane.
* Windows are looked up per sandbox; a window or "allow everything" **cannot
  answer** that refusal. The same holds for a rule created from the sandbox page:
  it is stored correctly and has nothing to act on.
* Acceptance steps 5–7 (refusal → alert → window allows → closing refuses) cannot
  pass on this runtime until the hop carries an identity. That is a property of
  the hop, not of the rule store.

### What the proxy knows, and what it does not

Envoy still knows the destination (host, port), the protocol, the method, the SNI
of a `CONNECT`, sizes, timings and the user agent. That is enough to observe and
to answer "what did this node try to reach". It does not know *which sandbox* on
the gateway asked. A header the sandbox writes is not an identity either: every
sandbox in the same gateway could write the same value, and the supervisor does
not authenticate it. Only OpenShell holds that fact, at the policy boundary.

Alternatives were considered and not taken in this package: a per-listener Envoy
redesign (the package forbids it and it would not fix attribution by itself), a
source-address map (the address is the host's), and a client-written identity
header (untrusted). A per-sandbox token in `Proxy-Authorization`, minted with
`env.sh` and read by an Envoy `ext_authz`, is the one plausible route; it needs a
token lifecycle and an Envoy change, so it is a separate package (R2-19), not a
silent promise here.

### Why the sandbox page has to say it

A refused row in the sandbox's Traffic tab looks exactly like a rule that failed.
Without the sentence an operator creates a rule, sees the next refusal, and
concludes that the rule engine is broken; the alert list stays empty, which looks
like a second bug. The page therefore states the limit for an OpenShell sandbox:
egress decisions cannot be attributed to it yet, so a refusal raises no alert and
a window or allow-all does not answer it; only a rule in the gateway policy
changes what it may reach. The same sentence is on the Policies tab, because that
is where an operator would go to fix it.

### `host.openshell.internal` and the policy hop

On a gateway sandbox the name does not exist in `/etc/hosts` and `docker exec`
never sees it: that route runs outside the boundary, in a namespace with
`network=none` and no policy DNS. The platform route
(`openshell sandbox exec`) is the only view that matters. There, OpenShell's
policy DNS answers a name only when the **applied** policy names it. A freshly
created sandbox starts with `base_policy_file()`, whose `network_policies` is
empty; the relay entry for `host.openshell.internal:18087` arrives with the
compiled policy that `sync_openshell_policies` pushes. During that window the
name fails in DNS ("Could not resolve proxy"), no byte reaches Envoy, no decision
and no alert exist — the layer that fails is the gateway's policy DNS, not the
proxy and not the control API's decider.

Measured on 2026-11-05: the sandbox started at 20:43:58 with the base policy;
the control API that performed the first push started at 21:06:00 and pushed at
21:06:12; before that push the acceptance's step 1 failed with "Could not resolve
proxy: host.openshell.internal". Afterwards `getent hosts
host.openshell.internal` through the platform route answers `198.18.0.9`, and
`openshell policy get desktop-os --full` shows the `tls: skip` relay entry. The
acceptance result must be read with that ordering in mind: it is a startup
window, not a permanent address failure.

`ensure_proxy_hop` (policy service) now adds the relay entry to every compiled
gateway policy even when no rule produced one, so a compiled policy can no longer
be born without the name. It does not remove the window between sandbox creation
and the first push; a create path that pushes synchronously, or a runner that
starts with the hop, is the next step and is recorded here rather than promised
by the UI.

## Amendment 2026-11-06 — the identity gap is closed

The token route this amendment named as the next package is ADR 0075. A gateway
sandbox now gets a per-sandbox credential at creation, presented as
`Proxy-Authorization`, verified by `ext_authz` against a stored digest, and
preferred over the source address in `api::policies::resolve_source`. A wrong
credential is a 407, not "no sandbox".

The three consequences above therefore no longer hold for a gateway sandbox with
a launcher or a desktop: a refusal raises an alert, a window answers it, and the
sandbox page's limit sentence is gone. A gateway sandbox with no agent at all has
no launcher install and keeps the old gap; ADR 0075 states that limit. The
"what the proxy knows" section is still correct about the hop itself — the
credential is a fact the sandbox presents, not one the supervisor forwards.
