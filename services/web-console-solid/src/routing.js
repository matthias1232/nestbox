// Path-based navigation without a router library.
//
// The console keeps its view in a signal, but some views have a real address:
// the Admin Center (`/sandboxes/<id>`), the Workbox with its pop-outs
// (`/box/<id>`, `/box/<id>/terminal/<tab>`, `/box/<id>/desktop`), a node, a
// model, a data center, a site, and the documentation (`/docs/<slug>`). Parsing
// the path here means one place decides what a URL means, and a unit test
// proves it.

/** The address of one sandbox's Workbox. */
export const boxPath = (id) => `/box/${id}`;
/** The address of the list of my sandboxes. */
export const myPath = () => '/my';
/** The address of one terminal tab in its own window. */
export const terminalPath = (id, tab) => `/box/${id}/terminal/${tab}`;
/** The address of the desktop in its own window. */
export const desktopPath = (id) => `/box/${id}/desktop`;
/** The address of one node's detail. */
export const nodePath = (id) => `/node/${id}`;
/** The address of one model's detail. A key may contain a slash, so it is encoded. */
export const modelPath = (key) => `/models/${encodeURIComponent(key)}`;
/** The address of one cluster. */
export const clusterPath = (id) => `/clusters/${id}`;
/** The address of one data center. */
export const dcPath = (id) => `/dc/${id}`;
/** The address of one site. */
export const sitePath = (id) => `/site/${id}`;
/** Decode one path segment; a malformed escape is returned as it came. */
export function decodeSegment(value) {
  if (!value) return null;
  try {
    return decodeURIComponent(value);
  } catch {
    return value;
  }
}

/** The address of a documentation page, or of the index when no slug is given. */
export const docsPath = (slug) => (slug ? `/docs/${slug}` : '/docs');

/** Push a path and let the shell re-read it, like a link followed. */
export function navigate(path) {
  if (window.location.pathname === path) return;
  window.history.pushState({}, '', path);
  window.dispatchEvent(new PopStateEvent('popstate'));
}

const UUID = '([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})';
const SLUG = '([A-Za-z0-9_-]{1,64})';

const PATTERNS = [
  { kind: 'terminal', re: new RegExp(`^/box/${UUID}/terminal/([A-Za-z0-9_-]{1,64})/?$`) },
  { kind: 'desktop', re: new RegExp(`^/box/${UUID}/desktop/?$`) },
  { kind: 'box', re: new RegExp(`^/box/${UUID}/?$`) },
  { kind: 'my', re: /^\/my\/?$/ },
  { kind: 'admin', re: new RegExp(`^/sandboxes/${UUID}/?$`) },
  { kind: 'node', re: new RegExp(`^/node/${SLUG}/?$`) },
  { kind: 'model', re: /^\/models\/([A-Za-z0-9_./%~-]{1,200})\/?$/ },
  { kind: 'cluster', re: new RegExp(`^/clusters/${SLUG}/?$`) },
  { kind: 'dc', re: new RegExp(`^/dc/${SLUG}/?$`) },
  { kind: 'site', re: new RegExp(`^/site/${SLUG}/?$`) },
  { kind: 'docs', re: /^\/docs\/?$/ },
  { kind: 'docs', re: new RegExp(`^/docs/${SLUG}/?$`) },
];

/**
 * What a path asks for: `{ kind, id, tab, slug }`.
 *
 * `kind` is `null` for every other path, which the shell reads as "a menu view".
 * For a documentation path the id is the slug, because both name one record.
 */
export function parsePath(pathname) {
  for (const pattern of PATTERNS) {
    const match = pattern.re.exec(pathname);
    if (match) {
      const id = match[1] || null;
      return {
        kind: pattern.kind,
        id,
        tab: match[2] || null,
        slug: pattern.kind === 'docs' ? id : null,
      };
    }
  }
  return { kind: null, id: null, tab: null, slug: null };
}
