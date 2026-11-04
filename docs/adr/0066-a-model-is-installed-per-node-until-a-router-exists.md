# 0066 — A model is installed per node; a cluster waits for a router

## Context

The redesign plan asks for a "round-robin model cluster": one model deployed to
two to eight nodes, with add/remove/drain and a health check, so a model stays
reachable while a node is taken out.

The code does not have that feature. `models/{key}/install` takes one node. The
`clusters` table is gateway placement for sandboxes ("least_loaded",
"zone_aware", "pinned"), not inference routing. No component picks a node per
request, and no health check promotes or demotes one. The plan's claim that
`make_cluster` already exists is wrong for this tree.

## Decision

Ship the **multi-node install** the API can actually do, and do not ship a
cluster UI.

`BulkDeployWizard` installs one model on any number of nodes, one node after
another, and reports each node's own outcome. It is honest about what it knows:
the catalogue was classified against one node, so a fit for any other node is
shown as `unknown`, and the server's refusal is shown on that node's row.

There is **no `model_clusters` table, no `NewClusterDialog`, and no drain
button**. A cluster is not a label over a list of installs: it is a promise that
a request survives a node going away. That promise needs a router that reads the
member set and the health check, and nothing in the data plane does.

## Alternatives rejected

- *A UI-only cluster that groups existing installs.* Rejected: it would show a
  green "cluster" while every caller still had to choose a node. The first
  incident would expose it, and the console would have taught a false model.
- *Using the gateway placement cluster.* Rejected: it chooses a gateway for a
  sandbox, not a model for a request. Two different decisions with two different
  failure modes should not share a table for the sake of a menu entry.
- *A client-side round-robin in the console.* Rejected: the console is not in
  the request path; a browser cannot route an agent's inference call.

## Consequences

- The Operate menu has no "Model clusters" entry. The Models page explains the
  bulk install instead, and the guide's four-node recipe describes the manual
  sequence.
- When a router exists, it owns the member set and the health check, and this ADR
  is superseded by one that names that component.
- The plan's P3 checklist is complete for bulk install and deliberately open for
  cluster creation.

## What would invalidate this

- A router component (in the gateway or a sidecar) that selects a model install
  per request by strategy and health. Then a cluster table becomes meaningful,
  and the console's job is to show its members and their state.
