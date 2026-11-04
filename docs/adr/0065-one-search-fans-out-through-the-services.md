# 0065 — One search fans out through the services, and there is no search index

## Context

The console's palette could jump to a screen or a guide, but finding a sandbox,
a node, a model, or a policy meant knowing which screen it lived on. A person
who types a name expects the product to answer, not to be told where to look.

The obvious alternatives are a search index (a table, a trigger-maintained
projection, or an external engine) or a set of per-kind endpoints the client
calls separately. The first duplicates state that already has one home and can
drift; the second makes the client learn the filters, the permissions, and the
result shape of four lists.

## Decision

`GET /api/v1/search` is a **fan-out**, not an index. `search_service` calls the
existing list service for each kind — sandboxes, nodes, models, policies — and
maps each row to a hit with a `kind`, an `id`, a `title`, a `status`, and a
console `route`.

- **Permission is per kind.** A kind the caller may not read is skipped. A member
  therefore searches their own sandboxes and nothing else, because the sandbox
  service already applies the ownership rule. There is no second permission
  table to keep in step.
- **Tenant scope is per kind.** Each list service opens its own `TenantScope`;
  the fan-out never builds a query of its own.
- **The answer is bounded.** An empty query returns nothing, a limit is clamped,
  and the response carries per-kind counts before the limit so the console can
  say "3 of 12".
- **A hit carries a route.** The client does not reconstruct `/sandboxes/<id>`
  from a kind and an id; the server that knows the id names the address.
- **The palette keeps its promise.** It is a jump list: every hit is something
  the console can open. Full-text search over traffic bodies or chat text is a
  different feature with a different privacy story and is not in this route.

The client debounces one request per typed word and never calls the route for
the "screens" filter, which is already in the bundle.

## Alternatives rejected

- *A materialised search table.* Rejected: it duplicates names and states that
  are already authoritative elsewhere, and every write would have to remember to
  update it. The fan-out is fast enough at this scale because each list already
  pages and indexes its own table.
- *Four per-kind endpoints.* Rejected: the client would have to apply four
  permission outcomes, four shapes, and four limits, and the palette would show
  a different set of kinds depending on which calls happened to succeed.
- *Client-side filtering of four preloaded lists.* Rejected: a member must not
  receive records they may not read just so the browser can hide them, and four
  lists are not something a palette should download on open.
- *Search in the command palette only, no API.* Rejected: the privacy rule and
  the ownership rule belong on the server; a client-side filter cannot enforce
  either.

## Consequences

- Adding a searchable kind is one block in `search_service` and one branch in
  `paletteEntries.js`, with the kind's own service deciding permission.
- A search is at most four list reads. That is acceptable at this scale and is
  the reason the route is not on a hot path; the palette debounces and the home
  screen does not call it.
- The response shape is stable for the client, but it is not a general query
  language. Filters beyond kind and state need a new field, not a new endpoint.

## What would invalidate this

- The lists grow beyond what four reads per keystroke can serve, or a search must
  span traffic bodies and chat turns. Then an index (with its own retention and
  redaction rules) is the right shape, and this ADR is superseded.
- A kind needs a filter the other kinds do not share. The fan-out then either
  grows a per-kind filter object or splits into two routes.
