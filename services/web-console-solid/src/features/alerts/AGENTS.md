# alerts/ — the denied-request pop-ups

## Purpose

A blocked request is the one event an operator must see without asking. This
feature listens to the telemetry stream and shows the newest denials as a small
stack with the two honest actions: allow one destination for a while, or open
the traffic screen and look.

## Files

| File | Responsibility |
|---|---|
| `denied.js` | Turn a telemetry frame into an alert; deduplicate and cap the stack; pure and tested |
| `useDeniedAlerts.js` | Owns the stream, the quick-allow call, and the dismiss/mute state |
| `AlertStack.jsx` | The cards and their actions |
| `alerts.css` | The stack's position and colour |

## Rules

1. The stack only shows `deny`. An allow is not news, and a popup for every
   request would make the console unusable.
2. The maximum is three. A storm of denials is a policy problem; a wall of
   popups is a second problem.
3. "Allow 15 minutes" calls `quickAllow` and nothing else. It never edits a
   policy; a permanent rule is the Traffic screen's reviewed draft.
4. Every action says what happened. A quick-allow that failed must not disappear
   as if it worked.
5. A dismissal is undoable for ten seconds. Hiding a card is a view decision;
   the denial is still recorded and still on the Alerts screen.
5. Muting is a display preference in `localStorage`; it is not an authorization.
   The server still decides every request.
