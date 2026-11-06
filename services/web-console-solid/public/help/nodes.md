---
title: Nodes
slug: nodes
tags: nodes, add node, tunnel, drain, delete, egress lock
anchors: [add-a-node, run-a-script, connect-by-ip, rent-a-machine, tunnel-state, egress-lock, drain-a-node, delete-a-node]
---

# Nodes

A node is a machine that runs sandboxes. It joins the control plane through an encrypted tunnel (ADR 0047), so it needs outbound internet and no open port.

## Add a node

Press **Add node** on the Nodes page, on a site page, or in the quick actions on Home. Adding a node needs an administrator. One wizard covers all three ways. Pick the source, then the placement (data center, site, node name), then optionally a model to deploy when the node comes online, then review and finish. Nothing is written before you finish.

### Run a script

Choose this for any machine you can log in to. The wizard shows one line to paste on the machine as root. The token works once and for 15 minutes. The script installs Docker and WireGuard if needed, creates the node's own key (the private half never leaves the node), joins the tunnel and starts the runner. The node is online within about a minute.

### Connect by IP

Enter the address, the SSH user and either a password or a private key. Nestbox logs in, runs the same join and shows the steps as they happen. The credentials are used for this job only.

### Rent a machine

Choose a provider account (Hetzner Cloud, DigitalOcean, Vultr or Proxmox VE), a machine type (Hetzner shows the hourly price), a lifetime and an idle limit. The machine is created, joined and later deleted when its time is up or it has been empty for the idle limit. It is never deleted while data is on it.

## Tunnel state

The node page shows the tunnel as *up*, *stale*, *down* or *unknown*, with the time of the last handshake and the bytes moved. *Down* means the control plane cannot reach the runner; *unknown* means the hub has no opinion about the node yet. The summary tab then says **Runner unreachable** instead of live load. Check that the machine is on and has internet.

## Egress lock

The egress lock decides where a node's traffic leaves (ADR 0058); only an administrator can change it. It is about the node's **gateway**, not necessarily about the control plane: a node behind a gateway leaves at that gateway, and the gateway itself may exit locally or through the hub.

**Strict** is the default. On a node with a tunnel, every connection — a sandbox's and the host's own — leaves through the gateway, and the node blocks its WAN interface for containers so nothing can bypass the tunnel. On a LAN-attached node there is no tunnel to switch: its default route becomes the gateway's LAN address, so the gateway is its only way out, and if the gateway cannot forward, the node has no internet rather than falling back to its own line.

**Exit locally** keeps only the gateway and the control plane on the tunnel and lets the internet leave from the node itself. On a LAN-attached node it puts back the default route the machine had before any lock changed it.

Policy applies in both modes: the lock chooses the path, not the answer. A node applies a change within a few minutes, not at once. The node page then shows the **exit IP** the node measured after the change — the address the internet sees, measured by the machine itself, not by the browser that happens to be open. An old measurement says so; a node that cannot reach the echo service keeps its last value.

## Drain a node

Draining empties a node before maintenance. An operator or an administrator can do it.

1. Open the node page and press **Drain…**.
2. Choose a target node; Nestbox moves every sandbox there after a preflight check (see [Moving a sandbox](/docs/moves)). Or switch on **Stop only** to stop the sandboxes where they are.
3. Follow the job in the dock's *Tasks* tab. The result lists what moved, what stopped and what failed.

Model installs are not touched by a drain.

## Delete a node

Open the node page and press **Delete node &lt;name&gt;**; an operator or an administrator can do it, and the dialog asks once more. The button is enabled only when nothing runs there: move the sandboxes with **Drain…**, and uninstall the models first. Persistent folders must be moved as well. A node that is not empty is refused with a sentence saying what is still on it.

The machine itself is not touched. Its node package stays, so the machine can join again later; a rented machine is removed by the provider when its lifetime ends or it has been empty for its idle limit, never while data is on it.

## Related

- [Deploy one model](/docs/deploy-a-model)
- [Customers, data centers, sites](/docs/tenant-tree)
