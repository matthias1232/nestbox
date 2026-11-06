// Data stores: the directories on a node where persistent data lives (ADR 0073).
//
// A store is data, not a compose mount: adding one never recreates the runner. The write
// calls answer 501 until D01 lands the runner probe; list and detail answer now.

import { request, query } from './client.js';

/** Every store of this data center, default first; narrow to one node with `nodeId`. */
export function list(nodeId) {
  return request(`data-stores${query({ node_id: nodeId || undefined })}`);
}

/** One store with its measured capacity and free space. */
export function get(id) {
  return request(`data-stores/${id}`);
}

/** Create a store on a node. D01 checks that the path exists on the host. */
export function create(body) {
  return request('data-stores', { method: 'POST', body });
}

/** Rename, re-path or re-size a store. */
export function update(id, body) {
  return request(`data-stores/${id}`, { method: 'PATCH', body });
}

/** Make a store the node's default. */
export function setDefault(id) {
  return request(`data-stores/${id}/default`, { method: 'POST' });
}

/** Delete a store; refused while a persistent root still lives in it. */
export function remove(id) {
  return request(`data-stores/${id}`, { method: 'DELETE' });
}
