# features/home/ — the home page (F05)

| File | Responsibility |
|---|---|
| `HomePage.jsx` | The whole Nestbox on one page: tiles, map, health, tasks, latest alerts; a smaller member view. Reads `inventory.center()`, so the numbers and the "No nodes yet" state follow the data-center picker (U06-04). Polls the inventory and jobs, and `GET /readyz` once a minute for the disk warning. `open(kind, id)` sends a gateway card to `/gateways/<id>` and everything else through `pathFor` |
| `TopologyView.jsx` | The map with its layer switch (G10): `Infrastructure` is the tree the shell holds, `Network` is `GET /topology?layer=network` — gateways, tunnels with state/handshake/bytes, LAN nodes and client profiles, plus a table of the profiles. The network answer is polled every 15 s only while its layer is shown; the canvas panel is filled by a click and opening a card goes to its page |
| `homeStats.js` | Pure `totals`, `health`, `diskHealth`, `graphFromTree`, `pathFor` over the inventory tree (C3); `diskHealth` turns free bytes below 15 GiB into the first health row |
| `homeStats.test.js` | Tests for `homeStats.js` |
| `HealthList.jsx` | Rows of things needing attention, each a link with a status badge |
| `QuickActions.jsx` | New sandbox, Add node (admin only, ADR 0064), Deploy model, My sandboxes buttons |
