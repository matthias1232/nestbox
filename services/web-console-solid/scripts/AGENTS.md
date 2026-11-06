# web-console-solid/scripts — dev tools that are not part of the bundle

Developer scripts: they check the documentation, copy vendor assets, and drive one real
headless Chromium against a running console. Nothing here is imported by `src/` or shipped.

| File | What it does |
|---|---|
| `smoke.mjs` | The clicking smoke suite: signs in once, opens the `default` data center, runs the scenarios over CDP, and reports PASS/FAIL per step plus a screenshot under `/tmp/cc-smoke/`. A console error is printed one line each with its scenario and stack, in the scenario it appeared in, because the count alone does not say what broke. A page dialog (`confirm` before a destructive action) is accepted and printed as `DIALOG`, because the renderer is blocked until somebody answers. A click on an SVG element (a topology card) dispatches a `MouseEvent`, since SVG elements have no `click()`. `expectPopout` waits for a window the page opened, checks one selector in it and closes it again. |
| `smoke-scenarios.json` | The scenarios `smoke.mjs` runs: `{ name, path, wait?, login?, note?, steps }`, one step per action or assertion. `note` is a comment for a reader and is ignored by the runner. A scenario that needs a refusal creates it with an `eval` against `POST /api/v1/telemetry/ingest` (session cookie + CSRF token), because no console page refuses a destination on demand; scenarios 21, 22 and 24 do that with a random host per run. Scenario 22 proves the three inventory views, 23 grants and revokes a model in the workbox Models card and checks the sandbox's effective list, 24 proves a topology card click, a card counter that follows the alert stream and the panel's Policies button, and 25 opens both console pop-outs and closes them. Scenario 05 drives one terminal through the whole contract: a full-screen `top` (which clears the screen rather than using an alternate buffer, so the marker is read from `tmux capture-pane -p -S -200`, not from the visible rows), a frame resize checked against `stty size` and the size xterm published on `.terminal-host`, copy and paste through the right-click menu (the inline box, since the appliance is plain HTTP), a second tab counted through `GET /terminal-tabs` rather than `.terminal-tab` (the strip also shows everybody else's tabs), then a real `location.reload()` that must bring both tabs and the pane's history back, and a close-for-everyone of the tab the run created. The ten-minute idle check is *not* here, because no smoke run may take ten minutes: it is `deploy/scripts/terminal-idle-check.py`. |
| `shot.mjs` | One page as a PNG, with its visible text, requests, exceptions and console errors. |
| `perf-probe.mjs` | The numbers for four routes (`/`, `/sandboxes/{desktop01}`, `/models`, `/traffic`): `domContentLoaded`, `load`, the largest JS chunk by bytes on the wire (gzip) and `performance.memory.usedJSHeapSize` after `PERF_IDLE_MS` (default 60 s) in a fresh tab with the cache disabled. Prints one Markdown table, writes JSON to `PERF_OUT`, and takes the 1440×900 login, home and public-site screenshots in `PERF_SHOTS`. It prints numbers and grades nothing: thresholds belong to the report, so a run never hides that a figure got worse. |
| `check-help.mjs` | Validates `public/help/*.md` (front matter has title, slug, tags; the slug equals the file name; every `/docs/<slug>` link and every image path resolves) and writes `public/help/index.json`. Exits 1 with one line per problem. |
| `copy-docs.mjs` | Copies the Swagger UI and ReDoc bundles into `dist/`. |

Step kinds: `click`, `type`, `key`, `wait`, `expectText`, `expectNoText`, `expectSelector`, `eval`
and `waitEval` (`{ expr, timeout, interval }`, default 15000 ms / 250 ms), which samples `expr`
until it is true and, when it never turns true, fails with the last value it returned — the right
step for a canvas that paints its first frame late, where a single `eval` only samples noise.

Rules: a scenario asserts what the contract says (route, visible label, selector), never repairs
a page, and runs before `20-member`, which keeps the member session it signs in with.
