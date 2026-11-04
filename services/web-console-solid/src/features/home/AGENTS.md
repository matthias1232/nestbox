# home/ — the landing screen

## Purpose

One screen that answers "what is happening, what is wrong, and where do I go
next?". It is a summary, not a second copy of every list.

## Files

| File | Responsibility |
|---|---|
| `useHome.js` | One read of every source, composed into the numbers; keeps a failed source as an alert |
| `HomePage.jsx` | KPI row, alerts, quick actions, topology |
| `QuickActions.jsx` | The four most-used actions, as data, rendered for the home screen |
| `AlertsPage.jsx` | The whole alert list, filterable by severity, over the same `alertsFor` |
| `Onboarding.jsx` | A first-run card with the four first steps; a display preference, not a credential |

## Rules

1. The page shows the server's numbers. It never adds totals across sources; a
   total computed here would eventually disagree with the one the server can
   defend.
2. A source that failed is an alert, never a zero. "Unavailable" and "none" must
   not look the same.
3. The poll is 15 seconds. A faster loop would spend the operator's bandwidth to
   redraw numbers that did not change.
4. Navigation leaves through the `onOpen` callback, so the shell keeps one
   place that knows how a route is opened.
