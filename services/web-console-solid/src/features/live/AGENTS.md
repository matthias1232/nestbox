# live/ — the request stream the workbox mounts

## Purpose

One shared placeholder: the live request view the workbox embeds as "My models live".
It takes the sandbox id and draws what that sandbox's models are doing right now.

## What used to be here

The Agent situation page (`LivePage.jsx`, `useLiveAgents.js`, `AgentSituationMap.jsx`,
`AgentPanel.jsx`, `AllChats.jsx`, `kinds.js`, `layout.js`, `metrics.js`, `format.js`,
`live.css`) and its client `../../api/live.js` were removed in Q2: they called
`/api/v1/live/agents` and `/api/v1/live/agents/snapshot`, which the control API never
served (verified with a 404 next to a 401 on a route that exists), so the page could only
ever show "the live agents route is missing". The menu entry and the `/live` path went with
them. Do not add a page that explains a missing endpoint; build the endpoint first.

## Files

| File | What it does |
|---|---|
| `RequestStream.jsx` | The workbox's live request view. Still a placeholder: it renders one sentence and asks for no data, because no route reports per-sandbox model activity yet (`/api/v1/sandboxes/{id}/live/{kind}` serves `connections` and `commands`, not models). |

## Rules

- No `fetch` and no `EventSource` here; a caller injects or owns the stream.
- When the models-live feature lands, its API client belongs in `src/api/`, not inline.
