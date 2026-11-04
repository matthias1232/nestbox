# shell/ — the frame every screen renders inside

## Purpose

The shell owns what is the same on every page: the sidebar, the topbar, the
breadcrumb, and the page header. A screen renders its content; it does not
redraw the frame.

## Files

| File | Responsibility |
|---|---|
| `Shell.jsx` | The grid around the sidebar and the page area |
| `Sidebar.jsx` | Brand, scope switcher, grouped menu, signed-in user |
| `Topbar.jsx` | Breadcrumb, command palette trigger, density toggle |
| `Breadcrumb.jsx` | The path from the platform to the current screen |
| `PageHeader.jsx` | A page's title, subtitle, and primary actions |
| `CommandPalette.jsx` | Jump to a screen, a guide, or a sandbox with `Ctrl/Cmd+K`; type and state filters |
| `usePaletteSearch.js` | Reads sandboxes once when the palette opens, and filters them by name and state |
| `density.js` | Comfort/compact preference, remembered in `localStorage` |
| `ShortcutsPage.jsx` | The keys the console actually implements |

## Rules

1. The menu is data from `navigation.js`, never a list written in JSX.
2. `localStorage` holds the density preference only. It never holds a
   credential or a token.
3. The topbar does not fetch. A screen that needs live state owns its stream and
   passes a status up when the shell has something true to show.
