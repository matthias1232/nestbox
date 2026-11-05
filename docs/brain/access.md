# Access to a sandbox

A sandbox is isolated, but an operator has to be able to reach it. There are
four doors: SSH, a published port, the browser terminal, and the desktop. All of
them are recorded. Two answers carry secret material exactly once: the SSH key
download and a newly issued temporary password.

## The one-time SSH key

Every sandbox gets an Ed25519 key pair when it is provisioned. The public half
and a `SHA256:` fingerprint are stored; the private half is written as a 0600
file under the node's secret directory and recorded as a locator — never in the
database (ADR 0005, `services/control-api-rust/src/services/access_service.rs`).

`GET /sandboxes/{id}/ssh-key/download` is the one route that returns the key,
and it answers exactly once: the first download stamps `downloaded_at`, a second
answers `410` until the key is rotated. Rotation deletes the old file before it
writes the new one. Logs, audit events and every other response carry the
fingerprint, never the material; the download type exists separately so no list
endpoint can return it by accident (`src/domain/access.rs`).

`GET /sandboxes/{id}/connect` is the panel's summary: the node endpoint, the
public ports, whether the key is still downloadable, and its fingerprint. A
writer who opens it for a sandbox that was created before ports were published
gets the missing key and forward provisioned on the spot; a viewer just sees
that nothing is published yet.

## Keys and temporary logins

Two more ways in sit beside the generated key, both for operators
(`src/domain/ssh_access.rs`):

- **User keys.** `POST /sandboxes/{id}/ssh-keys` adds an OpenSSH public key with
  a label; a private key is refused by name. At most 20 per sandbox; removing one
  is `DELETE /sandboxes/{id}/ssh-keys/{key}`.
- **Temporary credentials.** `POST /sandboxes/{id}/ssh-credentials` creates a
  random username and password. The password is shown once, hashed as
  `sha256(salt || password)` for the runner, and expires; the default is 60
  minutes and the maximum 24 hours. At most five active at a time; a credential
  is revoked, never edited. The list reports `active`, `expired` or `revoked`
  from the timestamps.

## Published ports

A sandbox's ports come from the **node's** pool (`port_pool_start` to
`port_pool_end`, default 22200–22299, migration 0038). A claim is decided by the
database's unique constraint, not by a prescan: two requests that see the same
free port still get one winner. The runner is told to publish
`-p <node-address>:<port>:<target>`, so the Access tab and `docker ps` agree.

`GET /sandboxes/{id}/ports` lists them, `POST` adds one with a purpose (`ssh`,
`agent`, `custom`), `DELETE /sandboxes/{id}/ports/{port}` withdraws it and
releases the number. The address a client uses is the node's public endpoint
(`PUT /nodes/{id}/endpoint`), not the overlay address.

## Sessions and the terminal

A **session** is a row in `sandbox_sessions`: `kind` is `terminal` or `ssh`,
with the actor, open and close times, a close reason (`idle`, `user`, `error`,
`sandbox_stopped`) and `bytes_in`/`bytes_out`. It never holds a byte that
crossed (ADR 0023). The SSH side is reported by the node through
`POST /internal/ssh-sessions`; the terminal side is written by the control
plane. `GET /sandboxes/{id}/sessions` reads them.

The **browser terminal** is a WebSocket, not a request/response pair
(`src/api/sandboxes_terminal.rs`, `src/services/terminal_service.rs`):

- the permission is `sandbox.exec`, checked before the upgrade, so a refusal is
  a status code and not a socket that dies;
- only a running sandbox can be opened;
- limits are counted from open rows, so they hold across replicas and restarts:
  12 terminals per sandbox, 4 per person in one sandbox, 20 per person overall;
- 30 minutes without input ends the session with `idle`;
- tabs are backed by tmux sessions in the sandbox; the tab list reports whether
  the image has tmux and whether each named session still exists;
- the handshake is refused from an origin that is not the console (the
  `nestbox-terminal` subprotocol names the socket).

The **desktop** is a separate WebSocket from the browser (noVNC) to the
sandbox's VNC server (`src/api/sandboxes_vnc.rs`). `?view=1` asks for a stream
that shows the desktop but cannot drive it; the permission for driving and the
one for watching are decided in `metrics_service::desktop_target`.

## Where this lives in the code

| Concern | File |
|---|---|
| Types: key, port, session, connect info | `services/control-api-rust/src/domain/access.rs` |
| Key rules, temporary logins | `services/control-api-rust/src/domain/ssh_access.rs` |
| Keys, ports, sessions, connect | `services/control-api-rust/src/services/access_service.rs` |
| Terminal limits, pump, tabs | `services/control-api-rust/src/services/terminal_service.rs` |
| Routes | `services/control-api-rust/src/api/access.rs`, `api/sandboxes_terminal.rs`, `api/sandboxes_vnc.rs` |
| Console | `services/web-console-solid/src/features/sandboxes/SessionsTab.jsx`, `TerminalTab.jsx`, `DesktopTab.jsx` |
| Decisions | `docs/adr/0023-terminal-sessions-are-audited-without-content.md`, `0024-ssh-key-is-a-one-time-download.md`, `0031-a-sandbox-is-reached-through-its-nodes-address.md`, `0033-published-ports-are-held-open-by-the-runner.md` |
