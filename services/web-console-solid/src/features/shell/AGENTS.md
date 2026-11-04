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
| `Topbar.jsx` | Breadcrumb, live-event status, help for the current screen, palette trigger, density toggle, mobile menu |
| `Breadcrumb.jsx` | The path from the platform to the current screen |
| `PageHeader.jsx` | A page's title, subtitle, and primary actions |
| `CommandPalette.jsx` | Jump to a screen, a guide, or a record with `Ctrl/Cmd+K`; kind and state filters combine |
| `useRecordSearch.js` | One debounced `GET /search` per typed word; a kind filter of "screens" never calls the server |
| `paletteEntries.js` | Turns a search hit into an entry with the action for its kind; pure and tested |
| `density.js` | Comfort/compact preference, remembered in `localStorage` |
| `ShortcutsPage.jsx` | The keys the console actually implements, as a Help page |
| `ShortcutsSheet.jsx` | The same list as a sheet, opened with `?` |
| `shortcuts.js` | The one list both the page and the sheet render |

## Rules

1. The menu is data from `navigation.js`, never a list written in JSX.
2. `localStorage` holds the density preference only. It never holds a
   credential or a token.
3. The topbar does not fetch. A screen that needs live state owns its stream and
   passes a status up when the shell has something true to show.
4. The palette is a jump list, not a search engine. It sends a fragment to
   `/search`, which returns only what the caller may open; a hit is always a
   screen the console knows.
5. The palette does not decide which kinds exist. The server names the kind and
   the id; `paletteEntries.js` maps a kind to an action.
