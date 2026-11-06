// Network gateways: the nodes that hub their own nodes (ADR 0072).
//
// The old OpenShell gateway is `cluster.js`; this module never touches it. A create sends
// the site and name only once G02 lands the `/24` allocation; today the write answers 501
// and the list/detail calls answer.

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
export function createPeer(id, name) {
  return request(`network-gateways/${id}/peers`, { method: 'POST', body: { name } });
}

/** Revoke a profile. */
export function revokePeer(id, peerId) {
  return request(`network-gateways/${id}/peers/${peerId}`, { method: 'DELETE' });
}
