// The shell: navigation, environment switcher, and the route switch.
//
// Routing is a signal for menu views and a parsed path for the few screens that
// have an address of their own. `routing.js` says what a URL means; this file
// only decides what to render, so a deep link and a menu click end in the same
// component.

import { Show, For, createSignal, createMemo, onMount, onCleanup } from 'solid-js';
import { useSession } from './state/session.jsx';
import * as auth from './api/auth.js';
import LoginPage from './features/auth/LoginPage.jsx';
import SandboxListPage from './features/sandboxes/SandboxListPage.jsx';
import TrafficPage from './features/traffic/TrafficPage.jsx';
import PoliciesPage from './features/policies/PoliciesPage.jsx';
import ClusterPage from './features/cluster/ClusterPage.jsx';
import ProvidersPage from './features/providers/ProvidersPage.jsx';
import ProxiesPage from './features/proxies/ProxiesPage.jsx';
import ModelsPage from './features/models/ModelsPage.jsx';
import NodesPage from './features/nodes/NodesPage.jsx';
import RecipesPage from './features/recipes/RecipesPage.jsx';
import PersistentPage from './features/persistent/PersistentPage.jsx';
import UsersPage from './features/users/UsersPage.jsx';
import LogsPage from './features/logs/LogsPage.jsx';
import McpPage from './features/mcp/McpPage.jsx';
import MediaPage from './features/media/MediaPage.jsx';
import PrivacyPage from './features/privacy/PrivacyPage.jsx';
import MasterControlPage from './features/master/MasterControlPage.jsx';
import UsagePage from './features/usage/UsagePage.jsx';
import LivePage from './features/live/LivePage.jsx';
import BuilderPage from './features/builder/BuilderPage.jsx';
import JobsPage from './features/jobs/JobsPage.jsx';
import SkillsPage from './features/skills/SkillsPage.jsx';
import CudaXPage from './features/cudax/CudaXPage.jsx';
import SystemPage from './features/system/SystemPage.jsx';
import AdminCenter from './features/sandboxes/AdminCenter.jsx';
import HostingPage from './features/hosting/HostingPage.jsx';
import MovesPage from './features/moves/MovesPage.jsx';
import ImagesPage from './features/images/ImagesPage.jsx';
import TenantsPage from './features/tenants/TenantsPage.jsx';
import WorkboxPage from './features/workbox/WorkboxPage.jsx';
import MyBoxesPage from './features/workbox/MyBoxesPage.jsx';
import TerminalPopout from './features/workbox/TerminalPopout.jsx';
import DesktopPopout from './features/workbox/DesktopPopout.jsx';
import HomePage from './features/home/HomePage.jsx';
import AlertsPage from './features/home/AlertsPage.jsx';
import DocsPage from './features/docs/DocsPage.jsx';
import Shell from './features/shell/Shell.jsx';
import Sidebar from './features/shell/Sidebar.jsx';
import Topbar from './features/shell/Topbar.jsx';
import ShortcutsPage from './features/shell/ShortcutsPage.jsx';
import CommandPalette from './features/shell/CommandPalette.jsx';
import AlertStack from './features/alerts/AlertStack.jsx';
import ShortcutsSheet from './features/shell/ShortcutsSheet.jsx';
import { applyDensity, readDensity, toggleDensity } from './features/shell/density.js';
import { findDoc } from './features/docs/docsSearch.js';
import { docForScreen } from './features/docs/routeDoc.js';
import { GROUPS, menuFor } from './navigation.js';
import { boxPath, decodeSegment, docsPath, modelPath, navigate, nodePath, parsePath } from './routing.js';
import { adoptOpenerCsrf } from './api/client.js';

// Some views have an address of their own: the Admin Center
// (`/sandboxes/<id>`), the Workbox (`/box/<id>`, `/my`), the pop-out windows
// (`/box/<id>/terminal/<tab>`, `/box/<id>/desktop`), a node, a model, a cluster,
// a data center, a site, and the documentation (`/docs/<slug>`).

export default function App() {
  const session = useSession();
  const [route, setRoute] = createSignal('home');
  const [checked, setChecked] = createSignal(false);
  const [place, setPlace] = createSignal(parsePath(window.location.pathname));
  const [paletteOpen, setPaletteOpen] = createSignal(false);
  const [density, setDensityChoice] = createSignal(readDensity());
  const [sidebarOpen, setSidebarOpen] = createSignal(false);
  const [shortcutsOpen, setShortcutsOpen] = createSignal(false);
  const [live, setLive] = createSignal({ connected: false, last: null });

  // The Admin Center is addressed by its path; a menu click leaves the path behind.
  const adminId = () => (place().kind === 'admin' ? place().id : null);
  const menu = createMemo(() => menuFor(session.identity()?.role));

  function openAdmin(id) {
    navigate(`/sandboxes/${id}`);
    setPlace(parsePath(`/sandboxes/${id}`));
    setRoute('sandboxes');
  }

  function closeAdmin() {
    navigate('/');
    setPlace(parsePath('/'));
  }

  /** Open a menu route, leaving any addressed screen behind first. */
  function openRoute(id) {
    if (id === 'my') {
      navigate('/my');
      setPlace(parsePath('/my'));
      return;
    }
    if (id === 'docs') {
      navigate('/docs');
      setPlace(parsePath('/docs'));
      return;
    }
    if (place().kind) {
      navigate('/');
      setPlace(parsePath('/'));
    }
    setRoute(id);
  }

  function openDocs(slug) {
    const path = docsPath(slug);
    navigate(path);
    setPlace(parsePath(path));
  }

  /** A deep link into one record; the screen owning it renders the list. */
  function openDeepPath(path) {
    navigate(path);
    setPlace(parsePath(path));
  }

  /** The guide for the screen I am on; the index when there is no better answer. */
  function openHelp() {
    openDocs(docForScreen({ route: route(), kind: place().kind }) || undefined);
  }

  function typingInAField(target) {
    if (!target) return false;
    const tag = String(target.tagName || '').toLowerCase();
    return tag === 'input' || tag === 'textarea' || tag === 'select' || target.isContentEditable;
  }

  function isActive(item) {
    if (item.id === 'my') return place().kind === 'my';
    if (item.id === 'docs') return place().kind === 'docs';
    return route() === item.id && !place().kind;
  }

  /** The path shown in the topbar. It names the screen, not the implementation. */
  const breadcrumb = createMemo(() => {
    const items = [{ label: 'Nestbox', onClick: () => openRoute('home') }];
    const current = place();
    if (current.kind === 'docs') {
      items.push({ label: 'Documentation', onClick: () => openDocs() });
      const doc = findDoc(current.slug);
      if (doc) items.push({ label: doc.title });
      return items;
    }
    if (current.kind === 'my') return [...items, { label: 'My sandboxes' }];
    if (current.kind === 'box') {
      return [...items, { label: 'My sandboxes', onClick: () => openRoute('my') }, { label: 'Workbox' }];
    }
    if (current.kind === 'admin') {
      return [...items, { label: 'Sandboxes', onClick: () => openRoute('sandboxes') }, { label: 'Sandbox' }];
    }
    if (current.kind === 'node') {
      return [...items, { label: 'Nodes', onClick: () => openRoute('nodes') }, { label: 'Node' }];
    }
    if (current.kind === 'model') {
      return [...items, { label: 'Models', onClick: () => openRoute('models') }, { label: 'Model' }];
    }
    if (current.kind === 'cluster') {
      return [...items, { label: 'Cluster health', onClick: () => openRoute('cluster') }, { label: 'Cluster' }];
    }
    if (current.kind === 'dc' || current.kind === 'site') {
      return [...items, { label: 'Data centers & sites', onClick: () => openRoute('tenants') }, { label: 'Placement' }];
    }
    const active = menu().flatMap((group) => group.routes).find((entry) => entry.id === route());
    if (!active) return items;
    const group = GROUPS.find((entry) => entry.id === active.group);
    if (group) items.push({ label: group.label });
    items.push({ label: active.label });
    return items;
  });

  // The back button must move the screen, otherwise the address bar and the
  // screen disagree.
  function onPop() {
    setPlace(parsePath(window.location.pathname));
  }
  window.addEventListener('popstate', onPop);
  onCleanup(() => window.removeEventListener('popstate', onPop));

  function onGlobalKey(event) {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') {
      event.preventDefault();
      setPaletteOpen((open) => !open);
      return;
    }
    // "?" is a shortcut key, not a literal in a search field.
    if (event.key === '?' && !typingInAField(event.target)) {
      event.preventDefault();
      setShortcutsOpen(true);
    }
  }
  window.addEventListener('keydown', onGlobalKey);
  onCleanup(() => window.removeEventListener('keydown', onGlobalKey));

  onMount(() => {
    applyDensity(density());
  });

  // A reload must not show the login form to someone who is still signed in.
  // The session cookie is HttpOnly, so the only way to know is to ask the
  // server; a 401 here is the normal "not signed in" answer, not a failure.
  onMount(async () => {
    try {
      const data = await auth.me();
      // A page reload loses the CSRF token, which is intentional: it lives in
      // memory only. The next login restores it.
      session.restore(data);
      // The token is memory-only and a reload loses it: ask for a new one, so changes keep
      // working without a second sign-in. A pop-out window shares its opener's token
      // instead: asking for a new one would invalidate the token the main window holds.
      const popout = place().kind === 'terminal' || place().kind === 'desktop';
      if (!(popout && adoptOpenerCsrf())) {
        await session.refreshCsrf();
      }
      // A member's day starts with their own sandboxes, not with the operator's list.
      if (session.identity()?.role === 'member' && window.location.pathname === '/') {
        navigate('/my');
        setPlace(parsePath(window.location.pathname));
      }
    } catch {
      /* not signed in */
    } finally {
      setChecked(true);
    }
  });

  return (
    <Show when={checked()} fallback={<div class="login"><p class="muted">Loading…</p></div>}>
      <Show when={session.identity()} fallback={<LoginPage />}>
        {/* A popped-out terminal or desktop owns its window: no sidebar, no menu. */}
        <Show when={place().kind === 'terminal' || place().kind === 'desktop'}>
          <Show when={place().kind === 'terminal'} fallback={<DesktopPopout sandboxId={place().id} />}>
            <TerminalPopout sandboxId={place().id} tab={place().tab} />
          </Show>
        </Show>
        <Show when={place().kind !== 'terminal' && place().kind !== 'desktop'}>
          <Shell
            sidebarOpen={sidebarOpen()}
            onCloseSidebar={() => setSidebarOpen(false)}
            sidebar={
              <Sidebar
                menu={menu()}
                isActive={isActive}
                onSelect={(item) => {
                  openRoute(item.id);
                  setSidebarOpen(false);
                }}
              />
            }
            topbar={
              <Topbar
                items={breadcrumb()}
                density={density()}
                onOpenPalette={() => setPaletteOpen(true)}
                onToggleDensity={() => setDensityChoice(toggleDensity(density()))}
                onToggleSidebar={() => setSidebarOpen((open) => !open)}
                onOpenHelp={openHelp}
                live={live()}
              />
            }
          >
            {/* Keyed: choosing another data center remounts the page, so every screen reloads its data. */}
            <Show when={session.activeEnvironment()} keyed>
              {() => (
                <Show
                  when={adminId()}
                  fallback={
                    <>
                      <Show when={place().kind === 'box'}>
                        <WorkboxPage sandboxId={place().id} />
                      </Show>
                      <Show when={place().kind === 'my'}>
                        <MyBoxesPage onOpenSandbox={openAdmin} />
                      </Show>
                      <Show when={place().kind === 'docs'}>
                        <DocsPage slug={place().slug} />
                      </Show>
                      {/* A deep link opens the screen that owns the record. The
                          screen highlights nothing yet; it is the list the
                          record lives in, and the id survives the reload. */}
                      <Show when={place().kind === 'node'}>
                        <NodesPage
                          focusId={place().kind === 'node' ? place().id : null}
                          onOpenSandbox={openAdmin}
                          role={session.identity()?.role}
                        />
                      </Show>
                      <Show when={place().kind === 'model'}><ModelsPage focusKey={place().kind === 'model' ? decodeSegment(place().id) : null} /></Show>
                      <Show when={place().kind === 'cluster'}><ClusterPage /></Show>
                      <Show when={place().kind === 'dc' || place().kind === 'site'}>
                        <TenantsPage role={session.identity()?.role} />
                      </Show>
                      <Show when={!place().kind}>
                        <Show when={route() === 'home'}>
                          <HomePage
                            onOpen={openRoute}
                            onOpenBox={(id) => openDeepPath(boxPath(id))}
                            role={session.identity()?.role}
                          />
                        </Show>
                        <Show when={route() === 'sandboxes'}>
                          <SandboxListPage
                            onOpenAdmin={openAdmin}
                            onOpenNode={() => setRoute('nodes')}
                          />
                        </Show>
                        <Show when={route() === 'traffic'}><TrafficPage /></Show>
                        <Show when={route() === 'policies'}><PoliciesPage /></Show>
                        <Show when={route() === 'cluster'}><ClusterPage /></Show>
                        <Show when={route() === 'system'}><SystemPage role={session.identity()?.role} /></Show>
                        <Show when={route() === 'nodes'}>
                          <NodesPage
                          focusId={place().kind === 'node' ? place().id : null}
                          onOpenSandbox={openAdmin}
                          role={session.identity()?.role}
                        />
                        </Show>
                        <Show when={route() === 'providers'}><ProvidersPage /></Show>
                        <Show when={route() === 'proxies'}><ProxiesPage role={session.identity()?.role} /></Show>
                        <Show when={route() === 'models'}><ModelsPage focusKey={place().kind === 'model' ? decodeSegment(place().id) : null} /></Show>
                        <Show when={route() === 'skills'}><SkillsPage /></Show>
                        <Show when={route() === 'cudax'}><CudaXPage /></Show>
                        <Show when={route() === 'builder'}><BuilderPage /></Show>
                        <Show when={route() === 'recipes'}><RecipesPage /></Show>
                        <Show when={route() === 'persistent'}><PersistentPage /></Show>
                        <Show when={route() === 'operations'}><JobsPage /></Show>
                        <Show when={route() === 'users'}><UsersPage /></Show>
                        <Show when={route() === 'hosting'}><HostingPage role={session.identity()?.role} /></Show>
                        <Show when={route() === 'moves'}><MovesPage /></Show>
                        <Show when={route() === 'images'}><ImagesPage role={session.identity()?.role} /></Show>
                        <Show when={route() === 'tenants'}><TenantsPage role={session.identity()?.role} /></Show>
                        <Show when={route() === 'mcp'}><McpPage role={session.identity()?.role} /></Show>
                        <Show when={route() === 'media'}><MediaPage role={session.identity()?.role} /></Show>
                        <Show when={route() === 'privacy'}><PrivacyPage role={session.identity()?.role} /></Show>
                        <Show when={route() === 'master'}><MasterControlPage role={session.identity()?.role} /></Show>
                        <Show when={route() === 'live'}><LivePage /></Show>
                        <Show when={route() === 'usage'}><UsagePage /></Show>
                        <Show when={route() === 'logs'}><LogsPage role={session.identity()?.role} /></Show>
                        <Show when={route() === 'alerts'}><AlertsPage role={session.identity()?.role} /></Show>
                        <Show when={route() === 'docs'}><DocsPage /></Show>
                        <Show when={route() === 'shortcuts'}><ShortcutsPage /></Show>
                      </Show>
                    </>
                  }
                >
                  <AdminCenter sandboxId={adminId()} onClose={closeAdmin} onFollow={openAdmin} />
                </Show>
              )}
            </Show>
          </Shell>

          <CommandPalette
            open={paletteOpen()}
            routes={menu().flatMap((group) => group.routes)}
            onClose={() => setPaletteOpen(false)}
            onPick={openRoute}
            onOpenDocs={openDocs}
            onOpenSandbox={openAdmin}
            onOpenNode={(id) => openDeepPath(nodePath(id))}
            onOpenModel={(key) => openDeepPath(modelPath(key))}
          />

          <AlertStack
            onOpenTraffic={() => openRoute('traffic')}
            onOpenSandbox={openAdmin}
            onStatus={setLive}
          />

          <ShortcutsSheet open={shortcutsOpen()} onClose={() => setShortcutsOpen(false)} />
        </Show>
      </Show>
    </Show>
  );
}
