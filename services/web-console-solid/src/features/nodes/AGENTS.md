# nodes/ — the machines sandboxes and models run on

## Purpose

Answer "where does this run" and "why was that model refused" for one machine at
a time. A node's capacity is not a stored field: it is the last hardware
measurement minus what the models installed on that node reserve. This screen is
the only place those two facts are shown together.

## Rules

- **No invented capacity.** `hardware_known: false` means nobody has probed the
  node and the budget is zeros. The screen says "not measured yet" and draws no
  bars; a zero-length bar would look like a measured zero.
- The numbers are the server's (`budget.ram_*`, `budget.vram_*`, `cpu_cores`,
  `gpu_count`, `installs`, `sandboxes`). The client only formats them.
- **The GPU list is the measured one.** `gpus` comes from the node's last
  hardware profile, with the same `detected_at` as the budget. No cards, or no
  profile, means the section is absent; the page never derives a card from
  `budget.vram_total_bytes` alone.
- The budget is a snapshot: the last measurement minus reservations. It is not a
  live reading of free memory, and the page says so in words rather than
  implying a gauge.
- `POST /nodes/{id}/probe` is the only way a budget appears. On
  `503 node.runtime_unavailable` the drawer shows the server's message in a
  warning, not an error: the node is still registered, the runner just did not
  answer.
- Only the display fields are writable (`display_name`, `description`). `name` is
  the identifier in URLs; kind, status, and `container_gpu` are measured. The
  drawer says that next to the form instead of offering the fields.
- A sandbox list link needs a route the feature does not own: `props.onOpenNode`
  (from the inventory) and `props.onOpenSandbox` (from this drawer) are optional
  callbacks. Without them the names render as text, never as a button that does
  nothing.
- **The tunnel column is the hub's opinion, not a ping.** It comes from
  `nodes/tunnels` (every ten seconds, and at once on a `node_tunnel_changed`
  event); a node the hub has no peer for reads "no tunnel", never "up". The local
  host reads "local" in both the tunnel and the egress column, because it is this
  gateway and takes no tunnel to itself.
- **The wizard asks where the traffic leaves, once, for every source.** The choice is the egress
  lock of ADR 0058 and it travels in the join token (`egress_lock` on `POST /nodes/quick`), so the
  machine is installed with the radio that was on screen (N1). A gateway's radios are disabled and
  the review says "exit_local, always": a gateway is where the nodes behind it leave.
- **The egress select never shows an unconfirmed choice.** A refused write leaves
  the control at the value the page knew and the error above the table; `strict`
  asks first, because it moves all of the node's traffic through this gateway.
  The node list does not report the current lock yet, so the select starts at
  "not read" rather than assuming `strict`.
- **A credential never stays on the server.** The connect source sends the
  password or key in the one request that installs the machine; the control plane
  uses it for that install and stores neither (ADR 0057).
- **Roles follow ADR 0064.** Adding a node and changing the egress lock are
  `EnvironmentManage` (admin); measuring, renaming, draining and deleting a node
  are `NodeManage` (operator or admin). The ACTIONS column and the delete dialog
  render for both roles; ADD NODE and the egress select are admin-only.
- **The table has one column per fact, and every column is visible (V25).** It is
  `table-layout: fixed` with the widths in `styles/nodes.css`; the NODE column takes
  what is left and never wraps — the name, the key and the description are one line
  with an ellipsis and a `title`. A long budget, a wide badge or a wrapped name must
  not push ACTIONS off the right edge, which is what happened when the budget cell
  grew its own column.
- **The budget cell is its own column, not a sidebar.** In the table it is the
  compact `BudgetBars`: each bar keeps its label and track on one line with the
  numbers under it, so RAM, GPU memory and the install sentence stay inside 260 px.
- **A row can be probed without opening it.** PROBE in ACTIONS calls
  `POST /nodes/{id}/probe` and reloads the list; the button is disabled while the
  runner answers, so a slow node is not asked twice.
- **The wizard asks the four join fields, not a shortcut.** Gateway, attachment, dial
  direction and SSH path are questions of their own (ADR 0072); the gateway starts at the
  site's own and falls back to the control plane's hub, and a gateway node must name the
  gateway row it runs (the API refuses one without). The direction wording is the
  contract: "Node dials the gateway" works behind NAT, "Gateway dials the node" needs one
  open UDP port. A LAN node sends its address and no direction.
- **Only what the API reads is offered.** The listen port is editable for `connect`
  (its source carries `wg_port`); for `script` and `rent` the wizard states the fixed
  51820 instead of pretending a choice travels. The hub and a gateway that has not
  reported its key leave the profile's `PublicKey` marked `<the gateway public key, read
  at join>`, and the review says which values are not known yet.
- **The review writes nothing.** It names the call (`POST /nodes/quick` with the masked
  body), the exact line with `<token>` (the token is issued on Finish, one use, 15
  minutes) and the rendered `/etc/wireguard/nb0.conf`; a LAN node gets "no profile" and
  its runner port instead.
- **The join is proven, not assumed.** After Finish the wizard polls the node (4 s,
  never more often) and each row says what the evidence is: token traded, handshake up
  (or the runner answering on the LAN), `load` non-null, `hardware.known`. A failed job
  never leaves a row looking active.
- **`pending_validation` is a state, not an error.** When the installation holds a new
  node back, the wizard shows that state and one `Accept node …` button
  (`api/nodeOps.js` `accept`). The console only reacts to the server's status; the
  setting that produces it is not read here.
- **The site scope is remembered, never a token.** The wizard starts on the site in the
  topbar's scope switcher and writes the site it used back there
  (`nestbox:site-scope:<environment>`, UI preference only). Other screens do not filter
  by it yet.

## Files

| File | Responsibility |
|---|---|
| `NodesPage.jsx` | The table: name and key, kind, status, tunnel state, egress lock, container GPU, sandbox count, budget; fixed column widths (V25), a PROBE action per row for `NodeManage` roles and ADD NODE for admin; opens the drawer; keeps the tunnel list fresh (a 10 s poll plus the shared state stream's `node` event with `type: node_tunnel_changed` — no stream of its own) |
| `NodeDrawer.jsx` | One node: facts, budget, probe and display rename (both `NodeManage`), its sandboxes |
| `NodeWizard.jsx` | Add node wizard (admin): source (script, connect by IP, rent), site and name, role (sandbox, model, gateway), gateway (the site's first, else the hub), connection (WireGuard with the dial direction, or the gateway LAN), the source's machine detail, SSH path, optional model, review with the exact line and the rendered WireGuard profile; Finish makes one `POST /nodes/quick`. Afterwards it follows the job and proves the four join facts (token used, tunnel up or LAN reachable, runner healthy, hardware measured) from `GET /nodes/{id}/summary`, and offers `Accept node` while the node is `pending_validation` |
| `nodeWizard.js` | Pure wizard logic: `steps`, `validate`, `bodyFor`, `reviewLines`, `wireguardProfile`, `joinCommand`, `gatewayChoices`, `defaultGatewayId`, `joinStatuses`, `progressStates`, `lockFor` (the egress lock; a gateway is always `exit_local`), and the site-scope storage; no JSX |
| `nodeWizard.test.js` | Its rules, run with `node --test` |
| `JobProgress.jsx` | A job's step ticks, last log line and optional join-command copy box; polls every 3 s plus live `job` events |
| `DeleteNodeDialog.jsx` | Delete a node (`NodeManage`): loads the summary and offers to drain first (move or stop only) when it is not empty |
| `DeleteNodeDialog.jsx` | Delete a node: loads the summary, names the folders no sandbox mounts and offers to archive them, drains first (move or stop only) when it is not empty |
| `JoinNode.jsx` | Add a machine by handing out a one-time join command |
| `ConnectNode.jsx` | Add an existing machine by address: SSH login used once, WireGuard port, egress lock |
| `TunnelBadge.jsx` | One node's tunnel as a badge: state word, handshake age, colour |
| `tunnels.js` | Tunnel wording and colour: `tunnelLabel`, `ageText`, `tunnelTone`; no JSX |
| `tunnels.test.js` | The wording rules, run with `node --test` |
| `BudgetBars.jsx` | Total / reserved / free for RAM and GPU memory, plus cores, GPUs, and installs |
| `useNodes.js` | The list and the drawer's state: fetch, probe, rename; no JSX |
| `nodeFormat.js` | Status colour and kind wording shared by the page and the drawer |

## Left to the integrator

- A route and a nav entry for `NodesPage` (default export, named `NodesPage`).
- `onOpenNode={(id) => ...}` on `SandboxListPage` and `onOpenSandbox={(id) => ...}`
  on `NodesPage`, if the console should link between the two screens.

## Not here

Grouping the cluster topology by node. The `/topology` answer carries no node
identity per sandbox, so the only client-side way is one sandbox request per node
plus a second placement model in the browser — that duplicates the server's
placement and would restructure the graph. It belongs in an endpoint change.

`JoinNode.jsx` and `ConnectNode.jsx` were deleted after the wizard replaced them; there is no
second add-node form to keep in step (A12).
