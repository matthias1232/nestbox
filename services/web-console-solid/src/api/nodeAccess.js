// Reaching a node from outside: the three ways and the gateway ports one can ask for.
//
// One read, `GET /nodes/{id}/access`, carries the literal commands. Provisioning a port is a
// separate `POST` on the same path: it writes a public port map, so it carries the session's
// CSRF token like every other mutation and is idempotent and admin-only.

import { request } from './client.js';

// The three ways to reach one node, each with commands to paste.
export function nodeAccess(nodeId) {
  return request(`nodes/${nodeId}/access`);
}

// Ask the node's gateway for a public SSH port. Idempotent: an existing map is returned.
export function ensureSshPort(nodeId) {
  return request(`nodes/${nodeId}/access`, { method: 'POST', body: { map: 'ssh' } });
}

// Ask the node's gateway for a public port that forwards to one published sandbox port.
export function ensureForwardPort(nodeId, forwardId) {
  return request(`nodes/${nodeId}/access`, {
    method: 'POST',
    body: { map: 'forward', forward: forwardId },
  });
}
