# 0064 — The console has a shell, a six-group menu, and guides that ship with it

## Context

The console grew screen by screen. Each page rendered its own heading, the menu
was five flat groups, and the only explanation of a screen was the public
website in another repository. Two costs followed. A new screen had to copy the
frame, so the frame drifted; and a person who did not already know the product
could not learn it from the product.

The public site is the product specification, but a guide that lives only there
is read in a different tab while the operator is looking at a finding.

## Decision

**One shell.** `features/shell/` owns the sidebar, the topbar, the breadcrumb, the
page header, the command palette, and the density preference. A screen renders
its content inside it. The menu is data in `navigation.js`, grouped into six
headings that each answer one question: Overview, Operate, Setup, Security,
Administration, Help.

**Addresses are parsed, not routed by a library.** `routing.js` recognises the
screens that benefit from an address — the Admin Center, the Workbox, a node, a
model, a cluster, a data center, a site, and `/docs/<slug>` — and `App.jsx`
renders the result. A router library would add a dependency and a second concept
for a console that has one origin and no nested layouts.

**The guides are data in the console.** `features/docs/content.js` holds the
guides; `docsSearch.js` filters them; `/docs/<slug>` is an address. The search
is local because a server search over eleven guides would be a round trip for
data the bundle already has.

**The palette is a jump list, not a search engine.** `Ctrl/Cmd+K` lists the menu
and the guides a role may see. It does not promise to find a sandbox; that needs
a server endpoint and would make the palette claim more than it can keep.

**The palette's density is one document-level switch.** `comfort` and `compact`
live in `localStorage` because losing a display preference on reload is an
annoyance, not a security event. No credential goes there.

## Alternatives rejected

- *A router library.* Rejected for now: the addressed views are few, and the
  parse is small enough to unit-test.
- *Documentation generated from the Markdown in `docs/`.* Rejected: that tree is
  the public site and the ADRs, not operator help. A guide that names a screen
  has to change when the screen changes, so it belongs beside the code.
- *A permanent live lamp in the topbar.* Rejected: the shell does not own a
  stream, and a lamp it cannot verify is a claim that is sometimes false. A
  screen that streams owns its own pulse.
- *Per-page headings.* Rejected: the frame is the product; a page that draws its
  own is a page that will disagree about spacing.

## Consequences

- A new screen is one line in `navigation.js`, one entry in `App.jsx`, and a
  folder with an `AGENTS.md`. It gets the frame for free.
- A new guide is a data entry and an address, with no component work.
- The menu is testable without a DOM (`navigation.test.js`), as is routing and
  the guide search.
- The palette will feel incomplete to someone who expects record search. That is
  the known limit, written down rather than hidden.

## What would invalidate this

- Deep links multiply into nested layouts, or the back button needs to restore
  scroll and form state per screen. Then a router library earns its dependency.
- The guides grow past a few dozen pages and need versioning per release. Then
  they move to a generated artifact with a build step.
- The palette gains record search from a server endpoint; it becomes a search
  surface, and this ADR's "jump list" promise is superseded.
