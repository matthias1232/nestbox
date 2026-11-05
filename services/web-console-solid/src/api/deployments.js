// Deployments.

import { request } from './client.js';

// Ask what a create would produce, in which order, before anything is created.
// The answer is `{ valid, errors, sandboxes }`; a plan defect is still a 200.
export function plan(body) {
  return request('deployments/plan', { method: 'POST', body });
}
