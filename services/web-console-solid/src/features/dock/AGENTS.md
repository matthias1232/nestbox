# features/dock/ — the bottom dock (F13)

| File | Responsibility |
|---|---|
| `TasksTab.jsx` | Jobs with progress meter, status badge, last log line, Open (F13, F26 adds labels); hides jobs whose payload carries `source: "acceptance"` (an acceptance run is not the operator's work) |
| `LiveEventsTab.jsx` | The live event ticker: 200 lines, newest top, pause, tone filter |
<<<<<<< HEAD
| `AlertsTab.jsx` | Open refused destinations as one row per sandbox and destination with its attempts (`alertCards.js`), with inline answers; ignore all. Its head line names the pop-up state (`Pop-ups: on` / `on until 15:40` / `off`) with the toggle, and the list always shows every open alert, pop-ups or not (U05). While destinations are quiet it offers **Show pop-ups again · N**, which undoes "Hide all" before the ten minutes are up (A1) |
| `AlertStack.jsx` | Alert pop-ups top-right (max 3), mounted once by the Shell; starts the alert polling; imports `styles/dock.css`. **Pop-ups are off by default** — the bell counts and flashes once, and nothing covers the screen (P6). Renders nothing when they are off or on the work surfaces (`/sandboxes/…`, `/box/…`, desktop and terminal); one card per sandbox and destination with a `×N` counter (`alertCards.js`); skips destinations that are quiet; a **Hide all** button clears the whole stack; the card's × and the 12 s auto-hide make that destination quiet for ten minutes (`ui.alerts.quietOne`); the count is `open().length` and stays untouched (U05, A1) |
| `useAlerts.js` | Shared alert state: 15 s poll + live `alert` merge, `cards()` (grouped), `answer()`, `hideAll()`/`showAll()` for the pop-ups, `ignoreAll()`, bell count. Every answer — allow, deny, draft, ignore — makes that destination quiet for ten minutes |
=======
| `AlertsTab.jsx` | Open refused destinations as rows with inline answers; ignore all. It also counts what an open window let through although the policy would have refused
it (from `/traffic/decisions`, `observed_only`), so "allow all" does not read like
"nothing is blocked" (P5). Its head line names the pop-up state (`Pop-ups: on` / `on until 15:40` / `off`) with the toggle, and the list always shows every open alert, pop-ups or not (U05) |
| `AlertStack.jsx` | Alert pop-ups top-right (max 3), mounted once by the Shell; starts the alert polling; imports `styles/dock.css`. **Pop-ups are off by default** — the bell counts and flashes once, and nothing covers the screen (P6). Renders nothing when they are off or on the work surfaces (`/sandboxes/…`, `/box/…`, desktop and terminal), skips cards the operator hid, hides every card after 12 s, and the card's × calls `hide`; the count is `open().length` and stays untouched (U05) |
| `useAlerts.js` | Shared alert state: 15 s poll + live `alert` merge, `answer()`, bell count |
>>>>>>> 16f291d (Keep a sandbox's own proxy out of the alerts, and show what a window let through)
| `eventLines.js` | Pure `lineFor(name, payload)`, `pushLine`, `filterTone` for the ticker (tested in `eventLines.test.js`) |
| `alertCards.js` | Pure `groupAlerts(list)` for the stack and the tab: one card per sandbox and destination (key from `state/alertMute.js`), its attempts summed, the id and fields of the newest alert, the widest window, newest first; an alert without a destination is dropped (A1, tested in `alertCards.test.js`) |
| `alertCards.test.js` | Node tests for `alertCards`: one card per destination, the summed counter, the newest id, the widest window, the order, and a broken list (A1) |
