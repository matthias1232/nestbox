# gateways/ — network gateways

## Purpose

The network gateways of a data center: the nodes that hub their own nodes over their own
overlay, their peers, their attachment patterns and their health. This is a different
object from the NVIDIA OpenShell gateway, which stays on `features/cluster/` and is called
"OpenShell gateway" there.

The page answers three questions: which gateways exist and how healthy they are
(`GatewaysPage`), how a node attaches to one (`GatewayHelp`), and what one gateway holds —
its WireGuard settings, its peers, its nodes and its port maps (`GatewayPage`).

## Files

| File | Responsibility |
|---|---|
| `GatewaysPage.jsx` | `/gateways`, the list: site, status, handshake age, transfer, node count, endpoint and overlay per row; the empty state that explains what a gateway is for; the add wizard below the table. |
| `GatewayPage.jsx` | `/gateways/<id>`, one gateway: the facts, the peer table, the nodes, the port maps, the edit form for endpoint/port/LANs, and the attachment text with its drawing. |
| `GatewayWizard.jsx` | The add wizard: where it runs, name and site, network, review with the literal one-liner. Nothing is written before Finish; a 501 is shown as "not built yet". |
| `GatewayHelp.jsx` | The three attachment patterns (LAN, node dials, gateway dials) and their inline SVG drawing. Text and SVG only, no library. |
| `useGateways.js` | The list and the detail state: the calls, the sites and the node tunnels that turn a row into a readable line. No JSX. |
| `gatewayModel.js` | The pure logic: status and state tones, age and byte wording, peer rows, port maps, wizard validation, the request body, the one-liner and the "not built yet" test. Tested by `gatewayModel.test.js`. |
| `gatewayModel.test.js` | `node --test` coverage of every function above, including the exact join line and a 501 that is not a save. |

## Rules

- A number the server did not answer reads "not reported" (or a dash with a title), never
  zero and never a guess. The gateway row does not carry a node count or a peer list yet;
  the page says so where it matters.
- The control plane's own host is not a peer of the hub: `peerTunnels` takes it out before
  the list counts or sums anything.
- Writes answer 501 until G02 (create/edit/delete) and G08 (client profiles) land them;
  the wizard and the edit form show that as a state of the product, not as a save.
- Styles live in `src/styles/gateways.css` and read tokens only.
