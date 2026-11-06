# gateways/ — network gateways (F0 stubs, G06 fills them)

## Purpose

The network gateways of a data center: the nodes that hub their own nodes over their own
overlay, their peers, their attachment patterns and their health. This is a different
object from the NVIDIA OpenShell gateway, which stays on `features/cluster/` and is called
"OpenShell gateway" there.

## Files

| File | Responsibility |
|---|---|
| `GatewaysPage.jsx` | `/gateways`, the list. F0 renders the heading, the one-sentence explanation and "Being built"; G06 replaces the body with the status list and the add wizard. |
| `GatewayPage.jsx` | `/gateways/<id>`, one gateway. F0 renders the route and "Being built"; G06 replaces the body with peers, nodes, endpoint and the three attachment patterns. |
