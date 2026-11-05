# MCP servers

An MCP server gives an agent tools. Nestbox keeps a registry of definitions, an
attachment per sandbox, and the record of what the proxy saw the attachment do.

## The registry

The registry is **global**, not per data center: `mcp_registry` has `key` as its
primary key and no `environment_id` (migration 0023). A definition carries a
key, a name, a description, a publisher, a homepage, a transport (`stdio`,
`http`, `sse`), an endpoint or a command with arguments, an auth type (`none`,
`token`, `oauth`), the **names** of environment variables it needs, and the
packs that may use it (`services/control-api-rust/src/domain/mcp.rs`).

Defining or changing a server needs `ProviderWrite`, because the registry is
shared and an attached HTTP server becomes an allowed destination in every
sandbox that attaches it. Attachment itself needs `SandboxWrite`.

The registry holds variable **names**, never values. The probe reads a token
inside the container from the named variable, so no secret enters the control
plane, the database, a log line or the audit trail.

## Attachments

A sandbox attaches a registry key (`sandbox_mcp_servers`). Attaching is the
grant: the control plane rewrites the agent's configuration immediately through
`sandbox_service::reconfigure_agent`, so a tool the console shows as attached is
a tool the running agent can call. A stopped sandbox has no file to write; the
configuration lands on its next start. Detaching removes the attachment and
rewrites the configuration the same way. A server that is still attached cannot
be deleted from the registry; the refusal names how many sandboxes use it.

## Visibility: transport decides

This is the fact that matters, and the console states it rather than showing an
empty column (ADR 0026):

- An `http` or `sse` server crosses the egress proxy. Every call appears in
  traffic with its server host, session id and tool name, and
  `GET /sandboxes/{id}/mcp/calls` reads those rows.
- A `stdio` server is a child process inside the container. It is not egress, so
  it cannot appear in traffic, and the control plane cannot ask it anything.

Because of that, **discovery is an egress request too**. `POST
/sandboxes/{id}/mcp/servers/{key}/discover` does not call the server from the
control plane: it runs a small JSON-RPC client inside the container through the
runner's `exec`, so the request leaves through the same interface and the same
rules as a real tool call. A sandbox without an allow rule for the server's host
cannot discover anything. A `stdio` server answers `422`; a stopped sandbox
answers `409`.

A failed discovery is a state of the attachment (`status=error`,
`last_error=<reason>`), returned as a normal answer, because the row is what the
caller asked to update. Request errors stay errors: unknown sandbox `404`,
unknown or unattached server `404`, disabled attachment `409`.

## Health

A background pass in `src/main.rs` calls `mcp_service::check_attached` once per
minute. It picks enabled `http`/`sse` attachments on running sandboxes that are
due — 25 seconds after a change, and every 90 seconds once connected — and runs
the same in-container discovery. The pass is bounded per environment
(`PER_PASS = 8`) and records the outcome on the attachment.

## Where this lives in the code

| Concern | File |
|---|---|
| Types: transport, status, attachment, call | `services/control-api-rust/src/domain/mcp.rs` |
| Registry, attach/detach, discovery, health pass | `services/control-api-rust/src/services/mcp_service.rs` |
| Routes | `services/control-api-rust/src/api/mcp.rs` |
| Calls as traffic | `services/control-api-rust/src/services/traffic_service.rs` |
| Store | `services/control-api-rust/src/store/postgres/mcp.rs` |
| Console | `services/web-console-solid/src/features/mcp/`, `features/sandboxes/McpTab.jsx` |
| Decision | `docs/adr/0026-mcp-calls-are-traffic-and-stdio-is-not-egress.md` |
