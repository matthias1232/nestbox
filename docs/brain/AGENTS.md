# docs/brain — project knowledge for agents, in prose

## Purpose

The reasoning the code cannot carry: why a layer is shaped the way it is, what breaks first
when a release looks like it did nothing, and which precondition a check depends on. Prose,
English, one subject per file; the code and `docs/adr/` keep the decisions themselves.

## Files

| File | What it explains |
|---|---|
| `00-index.md` | What the product is, and the index of the docs |
| `README.md` | What this folder is and how to read it |
| `access.md` | SSH keys, published ports, terminal and desktop; what is recorded and what never is |
| `builder.md` | The builder: recipe to image to sandbox |
| `control-plane.md` | The shape of a request through the control API |
| `egress-decision.md` | From a click to a page that loads: the egress chain in failure order, the gateway sandbox's loopback credential relay and what the proxy can attribute, and where a DNS deny is visible on each runtime (a printed SKIP on a gateway) |
| `gateways.md` | Gateways and supervisors, layer by layer |
| `mcp.md` | The MCP registry, attachments, discovery and why stdio is not egress |
| `media.md` | Image, video and music rendering through MCP |
| `metrics.md` | Sandbox resource history, retention and model metrics |
| `models.md` | The model registry and what a model install does |
| `nodes.md` | Nodes, joining, placement and removal |
| `persistence.md` | Roots, mounts, backups and scheduled snapshots |
| `policies.md` | The policy document and how it compiles into rules |
| `security.md` | What the system protects and from whom |
| `telemetry.md` | The three telemetry streams and their one shape |
