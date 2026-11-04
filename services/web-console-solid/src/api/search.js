// One search across the records the console can open.
//
// The server decides which kinds the caller may read and how many rows come
// back. The client sends the fragment, the kind filter, and the state; it never
// learns the shape of four lists to build the answer itself.

import { request, query } from './client.js';

/**
 * @param {{ q: string, types?: string, status?: string, limit?: number }} params
 * @returns {Promise<{ items: Array<object>, counts: Record<string, number> }>}
 */
export function search(params) {
  return request(`search${query({
    q: params.q,
    types: params.types,
    status: params.status,
    limit: params.limit,
  })}`);
}
