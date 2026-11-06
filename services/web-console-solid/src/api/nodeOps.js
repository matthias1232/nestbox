// Node summary, drain, quick deploy and the one acceptance a join may wait for.

import { request } from './client.js';

// One node with load, sandboxes, installs, images and tunnel.
export function summary(id) {
  return request(`nodes/${id}/summary`);
}

// Move or stop every sandbox of a node: `{ to_node, stop_only }`; answers `{ job_id }`.
export function drain(id, body) {
  return request(`nodes/${id}/drain`, { method: 'POST', body });
}

// Provision or join a node, optionally with a model; answers `{ job_id, join_command }`.
//
// The body carries the join fields of ADR 0072 as well: `gateway_id`, `attach`,
// `dial_direction`, `ssh_path`, `role`, `lan_address` and (for a node its gateway
// dials) `listen_port`. A caller that leaves them out gets the control plane's defaults,
// which are today's behaviour.
export function quick(body) {
  return request('nodes/quick', { method: 'POST', body });
}

// Accept a joined node that the installation holds in `pending_validation`.
//
// An installation can ask that a new node is not used until an administrator has looked
// at it. The console shows that state and offers this one click; a node the setting does
// not hold back is `online` from the start and never needs it.
export function accept(id) {
  return request(`nodes/${id}/accept`, { method: 'POST' });
}
