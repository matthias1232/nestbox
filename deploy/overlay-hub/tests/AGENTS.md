# deploy/overlay-hub/tests — the gateway's forwarding, proved with packets

| File | What it does |
|---|---|
| `forwarding.sh` | Builds seven network namespaces around one gateway, runs `../entrypoint.sh` in the gateway role with a real WireGuard interface, and asserts with real TCP connections which flows pass and which are refused. Prints the rules in order. Needs root. |
| `listen.py` | One throwaway TCP listener that records every source and answers one named source only, as a node's runner does on port 9000. |
| `probe.py` | One connection attempt with a short timeout; a dropped packet is silent and must not wait. |

Run it with `sudo ./forwarding.sh`. The policy under test is the forwarding table in
`../AGENTS.md`; the test is the evidence that the order in `entrypoint.sh` really produces it.
