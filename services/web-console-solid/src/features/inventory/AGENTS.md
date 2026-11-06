# features/inventory/ — data center, site and node pages (F06)

Pages reached from the sidebar tree. Each has a breadcrumb, a title with status, a sticky action
bar and tabs; the active tab is `?tab=<id>` (Summary is the bare address). Members see Summary and
Sandboxes only; the API refuses the rest regardless.

| File | Responsibility |
|---|---|
| `DataCenterPage.jsx` | `/dc/<id>`: Summary (tiles, topology, health), Sites & nodes, Sandboxes, Models, Policies, Permissions, Usage; makes the data center the active environment when it is another reachable one |
| `SitePage.jsx` | `/site/<id>`: Summary (node cards), Nodes, Sandboxes; exports `NodesTable` |
| `NodePage.jsx` | `/node/<id>`: Deploy model here, Probe, Drain…, the exit IP the node measured for itself with its age (operators), Egress lock (admin only), Delete node (danger) for `NodeManage`/admin; tabs Summary, Sandboxes (count of `summary.sandboxes.total`), Models (count of `summary.installs.length`), Access, Data stores, Images, Traffic, Logs |
| `NodePage.jsx` | `/node/<id>`: Deploy model here, Probe, Drain…, Move to gateway… (a job: the node's sync timer applies the new tunnel and the control plane commits only after the handshake), Egress lock (admin only), Delete node (danger) for `NodeManage`/admin; tabs Summary, Sandboxes (count of `summary.sandboxes.total`), Models (count of `summary.installs.length`), Access, Data stores, Images, Traffic, Logs |
| `NodeAccessTab.jsx` | The node Access tab (G08, ADR 0072): the three ways from `GET /nodes/{id}/access` with copyable commands, the gateway's client profiles (create once with a QR code and a download, list, revoke), the ports mapped on the gateway (an admin asks for an SSH port), and a link to G05's one-time node key. |
| `NodeStoresTab.jsx` | The node Data stores tab: one bar per store. F0 is a "Being built" stub; D05 fills it (ADR 0073). |
| `NodeSummaryTab.jsx` | Gauges (CPU, RAM, VRAM, disk) in one grid row of four cards: the reading under each arc is mono (`41 / 64 GiB`, `23 %`) and the label under it is `--fg-muted`; a gauge whose machine reports no total (VRAM today) reads `–`. Times in the tunnel card and the facts (`handshake_at`, `last_seen`, `created_at`) are absolute local `YYYY-MM-DD HH:mm` through `stamp`, never raw ISO (V16). Then tiles, tunnel card and facts of a node. Every fact reads a key of `GET /nodes/{id}/summary` as the box returns it: `node.kind`, `node.runner_url`, `node.container_gpu`, `node.last_seen`, `node.created_at`, `site.*`, `data_center.*` (X09 — no `overlay_ip`, `gpu_name` or `joined_at`); the tunnel card also shows `tunnel.exit_ip` with `exit_ip_age_seconds`, the address the node measured for itself (G09) |
| `ScopedSandboxesTab.jsx` | Sandbox table with Open / Workbox; selection goes to `ui.selection` (bulk bar) |
| `ScopedModelsTab.jsx` | Model installs of one node or the whole data center |
| `useNodeSummary.js` | `useNodeSummary` (5 s poll of `nodeOps.summary`) and `useTabState` (tab from props/address, writes `?tab=`) |
| `NodeWays.jsx` | The presentation of `NodeAccess.ways`: one block per way, its address, its note and one copyable command per line. Shared by the node Access tab and a sandbox's Connect panel so the two cannot show different commands. |
| `inventoryTabs.js` | Pure helpers: tab lists per kind and role (a node adds Access and Data stores for operators, ADR 0072/0073), tab address, size and age formats (`gib`, `toGib`, `pairText`, `ago`, `ageText` for an age the API already reports in seconds, `stamp` for a local `YYYY-MM-DD HH:mm`), tree lookups |
| `inventoryTabs.test.js` | Tests for the helpers above |

Styles: `styles/inventory.css`.
