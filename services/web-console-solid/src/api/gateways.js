// Network gateways: the nodes that hub their own nodes (ADR 0072).
//
// The old OpenShell gateway is `cluster.js`; this module never touches it. The reads
// (`list`, `get`) answer today. Every write still answers 501 `server.not_implemented`
// until its package lands it: create/edit/delete with G02, client profiles with G08. The
// console shows that answer as "not built yet" and never as a saved form.
//
// `create` deliberately sends no `overlay_cidr`/`overlay_ip`: the service allocates one
// /24 per gateway and makes the gateway `.1` in it, so a client that picked a network
// would collide with the next gateway.

import { request } from './client.js';

/** Every network gateway of this data center, hub first. */
export function list() {
  return request('network-gateways');
}

/** One gateway with its /24, endpoint and status. */
export function get(id) {
  return request(`network-gateways/${id}`);
}

/** Create a gateway. G02 allocates the /24 and issues the gateway join token. */
export function create(body) {
  return request('network-gateways', { method: 'POST', body });
}

/** Edit the endpoint, UDP port and LAN list. */
export function update(id, body) {
  return request(`network-gateways/${id}`, { method: 'PUT', body });
}

/** Delete a gateway; refused while nodes still belong to it. */
export function remove(id) {
  return request(`network-gateways/${id}`, { method: 'DELETE' });
}

/** The personal WireGuard profiles of one gateway. */
export function peers(id) {
  return request(`network-gateways/${id}/peers`);
}

/** Issue a profile; the private key exists only in the answer (ADR 0024's pattern). */
export function createPeer(id, name, days = 30) {
  return request(`network-gateways/${id}/peers`, { method: 'POST', body: { name, days } });
}

/** Revoke a profile. */
export function revokePeer(id, peerId) {
  return request(`network-gateways/${id}/peers/${peerId}`, { method: 'DELETE' });
}

/**
 * Move a joined node to another gateway; `gatewayId` null means back to the hub.
 *
 * The answer is the job, not the move: the node's sync timer applies the new tunnel and the
 * job commits only after the target gateway answers.
 */
export function moveNode(nodeId, gatewayId) {
  return request(`nodes/${nodeId}/gateway`, {
    method: 'POST',
    body: { gateway_id: gatewayId },
  });
}
