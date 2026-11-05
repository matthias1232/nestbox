// The provider's model list behind the grant form, kept out of the component so
// the filtering can be tested without a DOM.
//
// This is what a provider profile says it serves, taken from
// `GET /sandboxes/{id}/models/offered`. It is never mixed with the sandbox's
// grants: a grant is the server's answer about this sandbox and a provider list
// is not, and adding one to the other would claim a grant that does not exist.

// How many matches the form renders at once. A provider can list hundreds of
// models; the list stays short and the count tells the rest.
export const MAX_MATCHES = 200;

// The models of one profile, in the order the provider listed them.
//
// `offered` is the endpoint's answer, one entry per profile
// (`{ profile_id, profile_name, models, detail }`). An entry whose `detail`
// says why the list could not be read offers nothing: an empty list would read
// as "this profile serves no model", which is a different statement. A profile
// without an entry (or an unknown one) offers nothing either, so the caller
// falls back to free text instead of guessing.
export function offeredForProfile(offered, profileId) {
  const wanted = String(profileId || '').trim();
  if (!wanted) return [];
  const entry = (offered || []).find(
    (item) => item && String(item.profile_id || '').trim() === wanted,
  );
  if (!entry || entry.detail) return [];
  const out = [];
  const seen = new Set();
  for (const model of entry.models || []) {
    const name = typeof model === 'string' ? model.trim() : '';
    if (!name || seen.has(name)) continue;
    seen.add(name);
    out.push(name);
  }
  return out;
}

// The matches for a typed query, the first `limit` of them and the full count.
//
// The query is trimmed and compared case-insensitively anywhere in the name, so
// "llama" finds `meta/llama-3.1-70b`. An empty query keeps every model in the
// provider's order; `total` is always the number of matches, so the caller can
// say how many were left out.
export function matchModels(models, query, limit = MAX_MATCHES) {
  const needle = String(query || '').trim().toLowerCase();
  const matches = (models || []).filter(
    (model) => !needle || String(model).toLowerCase().includes(needle),
  );
  const cap = Number.isFinite(limit) && limit > 0 ? Math.floor(limit) : matches.length;
  return { shown: matches.slice(0, cap), total: matches.length };
}
