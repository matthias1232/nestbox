# ADR 0075 — A gateway sandbox presents a credential at the proxy

Status: Accepted
Date: 2026-11-06

## Context

`envoy.yaml` decides every request with the control API, and the control API has
to know *which* sandbox asked. On the Docker runtime that is easy: the sandbox's
connection arrives from its own container address, and
`api::policies::resolve_source` asks the runner which container holds it.

On the OpenShell gateway it is impossible. The supervisor opens its own TCP
connection to the loopback publish (`127.0.0.1:18087 → Envoy :3128`) from the
box's network namespace and relays the sandbox's bytes. Envoy sees the host, the
runner finds no container with that address, and
`policy_service::check` stores the decision with `sandbox_id = NULL`. Three
product promises fail with it: a refusal raises no alert, a traffic window
cannot answer it, and "allow everything" is a switch with nothing to switch
(ADR 0052, amendment 2026-11-05).

ADR 0052 named the one plausible route and left it to this package: a
per-sandbox credential in `Proxy-Authorization`, read by an Envoy `ext_authz`.
This ADR decides its lifecycle, its storage, and how a browser gets it.

## Decision

### One credential per gateway sandbox, presented as `Proxy-Authorization`

The control plane mints the credential when it creates the sandbox
(`sandbox_service::rotate_proxy_credential`): 32 random bytes, lowercase hex,
presented as

```
Proxy-Authorization: Basic base64("nestbox:<token>")
```

`Basic` because that is what a proxy client, curl and a browser challenge speak.
The `nestbox:` realm prefix keeps a bare base64 blob from being read as some
other product's credential. The digest is SHA-256 over the decoded
`nestbox:<token>` userinfo, so a different base64 spelling of the same value
still verifies and a different value never does.

### Only a digest and a locator are stored

`sandbox_proxy_credentials` (migration 0097) holds the sandbox id, its
environment, the digest and a `db://<name>` locator. The value itself is sealed
in `stored_secrets` by the existing vault, never in a column, a log line, an
error message or the sandbox's stored spec (rule 7, ADR 0005).

The table has no row-level policy, and that is deliberate. The proxy asks
"which sandbox owns this digest" *before* a tenant is known — the same shape as
`sandbox_scope` — and the row holds no tenant content beyond the ids. The caller
is node-authenticated, and the answer is one sandbox id for a digest the caller
already presented. Writes go through a `TenantScope` and cannot name a sandbox
of another tenant.

### `ext_authz` checks it; the proxy prefers it over the address

The Lua filter reads `Proxy-Authorization`, removes it from the request, and
re-adds the value as `x-nestbox-proxy-credential` — a header the client cannot
write directly, because the filter removes any such header first. `ext_authz`'s
`allowed_headers` carries it to the control API, and so does the tunnel check
(`check_tunnel`), which is where a `CONNECT` is decided.

`internal_check` attributes in this order (`domain::sandbox::attribute_egress`):

1. **A credential that verifies** is the identity. It must belong to a sandbox
   on the node that asked; a sandbox that moved, or a credential presented to
   another machine's proxy, does not verify there.
2. **A credential that is present and does not verify** is a **407** with
   `Proxy-Authenticate: Basic realm="nestbox"` and reason
   `proxy_credential_refused`. It is never "no sandbox" and never a fallback to
   the source address: a client must not be able to choose attribution by
   sending a broken header.
3. **No credential at all** falls back to the source address, which is what a
   Docker sandbox still uses. If that address maps to no sandbox, the request is
   attributed to nobody, exactly as before.

The header is stripped before the upstream connection in every case: the
destination server never sees the credential, and neither does the certificate
broker.

### How Chrome gets it: a loopback relay inside the sandbox

`--proxy-server` has no credential field, and Chrome's proxy authentication is
an interactive challenge (`onAuthRequired`) that a headless profile cannot
answer. A per-sandbox **loopback relay** solves it without an extension:

* The relay listens on `127.0.0.1:18087` inside the sandbox — the same port as
  the published proxy, on loopback, where it is free.
* It forwards every request and every `CONNECT` to the published proxy
  (`~/.nestbox/proxy-upstream`) and adds `Proxy-Authorization` from
  `~/.nestbox/proxy-credential` (mode 0600). It reads both files per connection,
  so a rotation reaches the next request without a restart.
* `~/.nestbox/env.sh` names the relay as `HTTP(S)_PROXY`, so every tool that
  honours the variables uses it too — and Chrome's `--proxy-server`, which
  `nestbox-desktop` passes from `env.sh`, names the same address. The relay,
  not the browser, holds the credential.

The relay is a ~120-line Python 3 stdlib script written into the sandbox by the
launcher install (`agent_launch_service`). It is started by that install, by the
agent launcher before it execs an agent, and by `nestbox-desktop` before Chrome.
Without python3 the sandbox keeps the published proxy address and the old,
unattributed behaviour; the images that carry an agent or a desktop all have
python3.

### Rotation

The credential's lifetime is the sandbox row's. A **create** mints one; a
**recreate** mints a new one, because it is a new container; a **delete**
removes the row (the foreign key cascades), which makes the credential stop
working immediately even though the sealed ciphertext stays in the vault until
the name is reused. A **start** or a mode switch reuses the existing value and
only rewrites the files; `write_agent_files` mints one if the row or the sealed
value is missing, so a sandbox created before this feature heals itself.

### What an operator sees

`acceptance-egress.py` proves the identity on a gateway sandbox: `env.sh` names
the loopback relay, the credential file exists, and the relay's upstream is the
published proxy. Step 8 (DNS deny) is a **printed SKIP** on a gateway sandbox,
because its resolver is OpenShell's policy DNS and does not read the control
API's DNS rules; a lookup there proves nothing either way. A01's verify allows a
skipped step that says why. The console sentence that explained the old gap is
removed.

## Consequences and limits

* A gateway sandbox's decrypted hop (listener `egress_terminated`) carries no
  credential: the credential is on the `CONNECT`, and the broker re-encrypts an
  inner request. Gateway sandboxes run in `forward_proxy`; the modes that read
  TLS (`transparent`, `hybrid`) run on Docker (ADR 0052), where the source
  address still attributes. A future TLS-reading gateway needs the credential
  forwarded to the broker, not a new identity mechanism.
* A gateway sandbox with **no agent and no desktop** has no launcher install, so
  no relay and no credential; a hand-typed command in its terminal is still
  unattributed. It also has no agent that could generate traffic on its own, so
  this is a limit, not a product promise.
* The credential identifies the sandbox to the proxy; it is not an
  authorization to reach anything. Rules, windows and the destination floor
  decide exactly as before.
* The value is readable by the sandbox's own user. That is the same trust
  boundary as its home directory: a process that can read it is already the
  sandbox, and it cannot read another sandbox's file.

## Rejected alternatives

* **A client-written identity header without a secret** — every sandbox on the
  gateway could write the same value; that is why ADR 0052 refused it.
* **Source-address attribution through the gateway** — the address is the
  host's, not the sandbox's; there is nothing to map.
* **Chrome's `--proxy-server` with credentials** — Chrome has no such field; it
  answers a proxy challenge interactively, which a VNC session could do but the
  agent and the acceptance cannot.
* **A Chrome extension with `onAuthRequired`** — would work, but adds an
  extension, a force-install policy and a browser dependency to a problem every
  other tool in the sandbox has as well. The relay is one file and serves them
  all.
* **Reading a per-listener Envoy identity out of OpenShell** — the gateway
  offers no such fact at the proxy hop; the supervisor relays bytes, not
  provenance.
* **Storing the value instead of a digest** — rule 7 and ADR 0005. The digest is
  enough to verify; the sealed value exists only to rewrite the relay's file.

## Invalidation

Revisit if OpenShell starts forwarding the sandbox's own address or an
authenticated identity header on the proxy hop: then the credential becomes
defence in depth rather than the identity, and the relay may go.

Revisit the loopback port if `18087` ever has to be used inside a sandbox for
something else; the relay's address is one constant in `sandbox_service` and in
the relay, and both must move together.

Revisit the digest-only lookup if the table ever has to carry more than the ids:
a tenant-scoped read would then need a scope before the digest is known, which
is the reason this table is unscoped today.
