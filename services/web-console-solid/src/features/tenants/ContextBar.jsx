// Where am I working: organisation, data center and site, as one breadcrumb-like control.
//
// Reads the organisation tree the API returns for the caller, so it lists only data centers the
// caller can open. Switching remounts the page area (see App.jsx), because every screen reads
// the active data center when it loads.
//
// It reads like the mockup's `Platform ▸ Berlin`: the organisation in the eyebrow face, an arrow,
// then the data center as a borderless select. The words "Data center" are the select's
// accessible name only, never a visible label.
//
// The site is the third scope. It is a UI preference (remembered per data center, in the browser
// only, never a token), and the screens that add or place a machine start from it — the add-node
// wizard opens on the site chosen here and writes the site it used back, so the two cannot
// disagree about where a new node goes.

import { For, Show, createEffect, createSignal, onCleanup, onMount } from 'solid-js';
import { useSession } from '../../state/session.jsx';
import * as api from '../../api/tenancy.js';

// The key and event the add-node wizard writes (`features/nodes/nodeWizard.js`). A local copy
// on purpose: a feature does not import from another feature, and this is the whole contract.
const SCOPE_KEY = 'nestbox:site-scope';
const SCOPE_EVENT = 'nestbox:site-scope-changed';
const scopeKey = (environmentId) => `${SCOPE_KEY}:${environmentId || ''}`;

// The remembered site of one data center, or '' for "all sites".
function readScope(environmentId) {
  try {
    if (typeof localStorage === 'undefined') return '';
    return localStorage.getItem(scopeKey(environmentId)) || '';
  } catch {
    return '';
  }
}

// Remember one site choice. A browser that refuses storage still works, it only forgets.
function writeScope(environmentId, siteId) {
  try {
    if (typeof localStorage === 'undefined') return;
    localStorage.setItem(scopeKey(environmentId), siteId || '');
  } catch {
    /* storage is optional; the switcher works without it */
  }
}

export default function ContextBar() {
  const session = useSession();
  const [tree, setTree] = createSignal([]);
  const [sites, setSites] = createSignal([]);
  const [siteId, setSiteId] = createSignal('');
  // Which site list is the current one; a slow answer for an old data center is dropped.
  let loadToken = 0;

  onMount(async () => {
    try {
      setTree((await api.organizations()).items || []);
    } catch {
      /* the bar is a convenience; the page still works without it */
    }
  });

  // The sites of the active data center; another data center has another list.
  createEffect(() => {
    const environmentId = session.activeEnvironment();
    const token = ++loadToken;
    setSites([]);
    setSiteId(readScope(environmentId));
    if (!environmentId) return;
    api.sites()
      .then((answer) => {
        if (token !== loadToken) return;
        const list = answer?.items || [];
        setSites(list);
        // A remembered site that no longer exists is not a scope.
        if (siteId() && !list.some((site) => site.id === siteId())) setSiteId('');
      })
      .catch(() => {
        if (token === loadToken) setSites([]);
      });
  });

  // The add-node wizard writes the site it just used; the switcher is already mounted, so it
  // listens instead of waiting for the next reload.
  onMount(() => {
    const onScope = (event) => {
      const detail = event?.detail || {};
      if (detail.environmentId && detail.environmentId !== session.activeEnvironment()) return;
      setSiteId(detail.siteId || '');
    };
    if (typeof window !== 'undefined') window.addEventListener(SCOPE_EVENT, onScope);
    onCleanup(() => {
      if (typeof window !== 'undefined') window.removeEventListener(SCOPE_EVENT, onScope);
    });
  });

  const total = () => tree().reduce((n, org) => n + org.environments.length, 0);
  // The organisation that holds the active data center, so the breadcrumb starts with it.
  const currentOrg = () => tree().find((org) => (org.environments || []).some((env) => env.id === session.activeEnvironment()));

  function pickSite(value) {
    setSiteId(value);
    writeScope(session.activeEnvironment(), value);
  }

  return (
    <Show when={total() > 0}>
      <div class="cc-context-bar">
        <Show when={currentOrg()}>
          <span class="eyebrow cc-context-org">{currentOrg().name}</span>
          <span class="cc-context-sep" aria-hidden="true">▸</span>
        </Show>
        <select
          id="context"
          aria-label="Data center"
          value={session.activeEnvironment()}
          onChange={(event) => session.switchEnvironment(event.currentTarget.value)}
        >
          <For each={tree()}>
            {(org) => (
              <optgroup label={org.name}>
                <For each={org.environments}>
                  {(env) => <option value={env.id}>{env.name}</option>}
                </For>
              </optgroup>
            )}
          </For>
        </select>
        <Show when={sites().length > 0}>
          <span class="cc-context-sep" aria-hidden="true">▸</span>
          <select
            id="context-site"
            aria-label="Site"
            title="The site this console is scoped to. The add-node wizard starts here."
            value={siteId()}
            onChange={(event) => pickSite(event.currentTarget.value)}
          >
            <option value="">All sites</option>
            <For each={sites()}>{(site) => <option value={site.id}>{site.name}</option>}</For>
          </select>
        </Show>
      </div>
    </Show>
  );
}
