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
| `builder.md` | The builder: recipe to image to sandbox |
| `control-plane.md` | The shape of a request through the control API |
| `egress-decision.md` | From a click to a page that loads: the egress chain in failure order, where a DNS deny is visible on each runtime, the gateway hop pool (ADR 0072), the 5 s address cache and the 1.5 s/4 s timers, what `decider_unreachable` means, and why a `status 0, decision null` line is a client reset rather than a silent refusal |
| `gateways.md` | Gateways and supervisors, layer by layer |
| `media.md` | Image, video and music rendering through MCP |
| `models.md` | The model registry and what a model install does |
| `nodes.md` | Nodes and placement |
| `policies.md` | The policy document and how it compiles into rules |
| `security.md` | What the system protects and from whom |
| `telemetry.md` | The three telemetry streams and their one shape |
