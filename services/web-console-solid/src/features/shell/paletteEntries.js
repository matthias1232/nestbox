// Turn a search hit into something the palette can run.
//
// The server names a kind and an id; the palette knows how to open each kind.
// Keeping this mapping here means a new hit kind is one branch and one test,
// not a change inside a component's markup.

/** The menu and guide entries are already in the bundle, so they need no kind. */
export function routeEntry(route) {
  return {
    kind: 'route',
    id: route.id,
    label: route.label,
    hint: route.group,
    run: (handlers) => handlers.openRoute(route.id),
  };
}

/** The palette's hint line: the kind, then the state when the record has one. */
export function hintFor(hit) {
  return hit.status ? `${hit.kind} · ${hit.status}` : hit.kind;
}

/** One hit as a runnable entry. */
export function hitEntry(hit) {
  return {
    kind: hit.kind,
    id: hit.id,
    label: hit.title,
    hint: hintFor(hit),
    run: (handlers) => {
      switch (hit.kind) {
        case 'sandbox':
          return handlers.openSandbox(hit.id);
        case 'node':
          return handlers.openNode(hit.id);
        case 'model':
          return handlers.openModel(hit.id);
        case 'policy':
          return handlers.openRoute('policies');
        default:
          return undefined;
      }
    },
  };
}

/** The entries for one palette state: screens first, then records. */
export function entriesFor({ routes, docs, hits, query, type }) {
  const needle = (query || '').trim().toLowerCase();
  const withScreens = type === 'all' || type === 'screens';
  const screens = withScreens
    ? [...routes, ...docs].filter(
      (entry) => !needle || `${entry.label} ${entry.hint}`.toLowerCase().includes(needle),
    )
    : [];

  if (type === 'screens') return screens;
  return [...screens, ...(hits || []).map(hitEntry)];
}
