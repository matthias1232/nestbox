---
title: Moving a sandbox
slug: moves
tags: move, node, preflight, rollback, recover, snapshot
anchors: [what-travels, move-a-sandbox, the-steps, roll-back, recover-from-a-lost-node]
---

# Moving a sandbox

A move puts a sandbox on another node together with its files (ADR 0049). Use it to free a machine, to use a bigger one, or to leave a node that is going away.

## What travels

- The sandbox's definition: image, policies, mounts and attached tools.
- Its persistent folders (roots). A root has exactly one home node, and it follows the sandbox.
- The agent's home, including the agent's login.

What does not travel: running processes and anything held only in memory. The sandbox is stopped for the final step.

## Move a sandbox

1. Open the sandbox and press **Move…**. For several at once, tick them in the tree or table and use the bulk bar.
2. Choose the target node. The list shows each node's state and marks nodes that do not fit (offline, no image, not enough memory).
3. Read the *preflight* result. It refuses what the move itself would refuse: the sandbox is already on that node, the target is unknown or offline, the sandbox asks for a GPU the target has no runtime for, it is in a state other than running or stopped, a folder is also mounted read-write in another sandbox, or a normal move's source node is gone. It also blocks a target that lacks the image or has too little free memory; a node that has never been measured is not called short of memory: the answer says nothing rather than inventing a number. The image is pulled on the target when the move starts.
4. Confirm. The move runs as a task through its nine steps; follow it in the dock's *Tasks* tab or on the *Moves* page, which keeps its history and log.

## The steps

1. Check that the target is another node of this data center and that it answers.
2. Make sure the target has the sandbox's image, pulling it if needed.
3. Snapshot the files while the sandbox keeps running.
4. Stop the sandbox.
5. Snapshot the last changes (only what changed since the first snapshot).
6. Restore the folders on the target node.
7. Switch the folders and the sandbox over to the target.
8. Recreate the sandbox there with the same image, policies and mounts.
9. Verify that it starts.

Snapshots live in one encrypted repository per data center, so they also act as backups.

## Roll back

If a step fails before the switch-over, the sandbox is started again where it was. Nothing is lost. After the switch-over, the old node keeps its files as a cold copy, and moving back sends only what changed. The job's log and its error name the step that failed and the state it fell back to: back on the source, or already on the target. A restart of the control plane does the same: the move ends as failed and its task says which of the two nodes the sandbox is on.

## Recover from a lost node

If a node has died, the sandbox cannot be moved normally. On the Moves page, tick *The node is gone: recover from the last snapshot*, choose the sandbox and a target node. The sandbox comes back with the data of the newest snapshot. Work done since then is lost. While a sandbox works on a joined node its folders are snapshotted every 15 minutes by default.

## Moves and nodes

A node that still holds sandboxes, models or folders cannot be deleted. Use **Drain…** on the node page to move everything off it (see [Nodes](/docs/nodes)).

## Related

- [Mounts and folders](/docs/mounts)
- [Your sandbox](/docs/workbox)
