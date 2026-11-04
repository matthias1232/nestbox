// Which guide explains the screen I am on.
//
// The answer is a map, not a guess: a screen without an entry opens the index
// rather than a wrong guide. Keeping it here means the topbar's "?" and a test
// agree about where a person lands.

/** Menu route → the guide that explains it. */
export const ROUTE_DOC = {
  home: 'getting-started',
  live: 'end-users',
  traffic: 'policies',
  logs: 'troubleshooting',
  alerts: 'troubleshooting',
  my: 'end-users',
  sandboxes: 'first-sandbox',
  models: 'fourfold-deepseek',
  moves: 'first-sandbox',
  persistent: 'persistent-data',
  operations: 'first-sandbox',
  tenants: 'administration',
  nodes: 'twenty-nodes',
  hosting: 'twenty-nodes',
  cluster: 'twenty-nodes',
  images: 'first-sandbox',
  providers: 'fourfold-deepseek',
  mcp: 'end-users',
  media: 'end-users',
  skills: 'first-sandbox',
  cudax: 'fourfold-deepseek',
  builder: 'first-sandbox',
  recipes: 'first-sandbox',
  proxies: 'policies',
  policies: 'policies',
  privacy: 'privacy',
  master: 'privacy',
  usage: 'administration',
  users: 'administration',
  system: 'administration',
  docs: 'getting-started',
  shortcuts: 'getting-started',
};

/** Addressed screens: the kind decides the guide, not the menu route. */
export const KIND_DOC = {
  box: 'end-users',
  my: 'end-users',
  admin: 'first-sandbox',
  node: 'twenty-nodes',
  model: 'fourfold-deepseek',
  cluster: 'twenty-nodes',
  dc: 'administration',
  site: 'administration',
  docs: 'getting-started',
};

/** The slug to open for a screen, or `null` for the documentation index. */
export function docForScreen({ route, kind }) {
  if (kind && KIND_DOC[kind]) return KIND_DOC[kind];
  return ROUTE_DOC[route] || null;
}
