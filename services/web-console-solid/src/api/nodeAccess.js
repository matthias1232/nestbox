// Reaching a node from outside: the three ways and the gateway ports one can ask for.
//
// One read, `GET /nodes/{id}/access`, carries the literal commands. The two `map` calls are
// the same route with an explicit provisioning parameter; they are idempotent and admin-only.

import { query, request } from './client.js';

// The three ways to reach one node, each with commands to paste.
export function nodeAccess(nodeId, params) {
  return request(`nodes/${nodeId}/access${query(params)}`);
}

// Ask the node's gateway for a public SSH port. Idempotent: an existing map is returned.
export function ensureSshPort(nodeId) {
  return nodeAccess(nodeId, { map: 'ssh' });
}

// Ask the node's gateway for a public port that forwards to one published sandbox port.
export function ensureForwardPort(nodeId, forwardId) {
  return nodeAccess(nodeId, { map: 'forward', forward: forwardId });
}
