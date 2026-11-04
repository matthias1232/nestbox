# src/ — the console

## Purpose

A SolidJS console for the Nestbox control API. It reads and writes through
`api/`, holds screen logic in `features/*/use*.js`, and renders with components
that know nothing about the domain.

## Layers

| Folder | Holds | Must not contain |
|---|---|---|
| `api/` | One file per backend resource | components, state |
| `components/` | Reusable UI | fetching, domain rules |
| `features/` | One folder per screen | cross-feature imports |
| `state/` | Session and environment | screen logic |
| `styles/` | Design tokens and layout | component-specific hacks |

## The menu

`navigation.js` is the menu as data: six groups (Overview, Operate, Setup,
Security, Administration, Help) and the route list with a minimum role per entry.
`App.jsx` only renders it. A new screen is one line there. `navigation.test.js`
(`node --test src/navigation.test.js`) checks that every route is in exactly one
group and that a role never sees an entry above it. Hiding is convenience; the
API enforces the same rule.

The shell (`features/shell/`) owns the sidebar, the topbar, the breadcrumb, the
page header, the command palette, and the density preference. A screen renders
inside it and does not redraw the frame.

## Rules

1. No `fetch` outside `api/client.js`.
2. No URL string in a component; call an `api/` function.
3. A screen's logic lives in its `use*.js` so it can be tested without a DOM.
4. Loading, empty, and error states are explicit — otherwise "nothing" and "not
   yet" look identical, which is how a broken screen looks healthy.
5. The CSRF token lives in memory only. `localStorage` is not used for
   credentials, because anything in storage is readable by an injected script.

## Adding a screen

1. Create `features/<name>/` and write its `AGENTS.md`.
2. Write `use<Name>.js` with the state and the calls.
3. Write `<Name>Page.jsx` with markup only.
4. Add the route in `App.jsx` and a row to the table in `features/AGENTS.md`.
   The Admin Center (`/sandboxes/<id>`), the Workbox (`/box/<id>`), a node
   (`/node/<id>`), a model (`/models/<key>`), a cluster, a data center, a site,
   and the documentation (`/docs/<slug>`) have real addresses, so a link
   survives a reload; the remaining menu views stay a signal.

`routing.js` says what a URL means; `App.jsx` only renders it.
A pop-out window shares the opener's CSRF token (`adoptOpenerCsrf`) instead of rotating it.
