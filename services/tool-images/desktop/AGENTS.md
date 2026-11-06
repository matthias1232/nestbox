# desktop — the sandbox's own screen

## Purpose

The `desktop` agent pack: a VNC server, XFCE, Google Chrome, and the tools an
agent needs to see and operate that screen. A sandbox with this pack is the one
a person opens in the console's desktop tab and an agent drives at the same
time; both look at the same framebuffer.

## Files

| File | Responsibility |
|---|---|
| `install.sh` | apt packages, Chrome, the managed policy `/etc/opt/chrome/policies/managed/nestbox.json` that turns the first-run prompts off, Node 22, `chrome-devtools-mcp`, `graphify` |
| `nestbox-desktop` | starts Xtigervnc, re-applies the saved monitor layout, imports the egress CA into Chrome's NSS store, clears the previous Chrome session, then XFCE and Chrome with the proxy as a flag; sources `~/.nestbox/env.sh` first and starts the loopback credential relay, because Chrome cannot take a proxy credential from `--proxy-server` (ADR 0075) |
| `nestbox-display` | monitor layouts: `get`, `set`, `add`, `remove`, `resize`, `move`, `mode`, `span`, `place`. The screen is the truth: a client that resized the framebuffer itself (noVNC's SetDesktopSize) is believed, and the state file only wins at start (`fit_monitors`, `state_describes`) |
| `test_nestbox_display.py` | the layout arithmetic and validation, against captured `xrandr` output |
| `nestbox-desktop-mcp` | the `desktop-control` MCP server: 19 tools over stdio |
| `test_nestbox_desktop_mcp.py` | the coordinate rule, the parsers, and a JSON-RPC round trip |
| `idfix.c` | the preload shim a gateway sandbox needs before the X server starts |

## A fresh Chrome shows no prompts

A sandbox is created for a task and then deleted, so nothing may ask the user a
question it cannot answer: no "set as default browser", no sign-in/sync bubble,
no translate bar, no "restore pages?" after a restart. Two mechanisms, because
neither covers the other:

- `/etc/opt/chrome/policies/managed/nestbox.json`, written by `install.sh` (root,
  at build time; Chrome's documented Linux path for mandatory policy). It carries
  `DefaultBrowserSettingEnabled`, `BrowserSignin`, `SyncDisabled`,
  `TranslateEnabled`, `RestoreOnStartup` and
  `CommandLineFlagSecurityWarningsEnabled` — the last one is the only way to
  suppress the "unsupported command-line flag: --no-sandbox" banner a container
  needs, because that warning has no flag. A policy survives a fresh profile.
- Flags in `nestbox-desktop` (`--no-first-run`, `--disable-sync`, `--noerrdialogs`,
  `--hide-crash-restore-bubble`), which also cover a Chrome started before a
  policy is read.

`nestbox-desktop` also removes `Default/Sessions` before every start, not only
after a clean exit: a container restart kills Chrome, so a crashed session is
exactly the case that would otherwise offer the old tabs back.

`deploy/scripts/acceptance-desktop.py` asserts this policy on a fresh sandbox and
repeats it after a restart; the checks it runs are the checklist when changing
the start script.

## The two MCP servers

They answer different questions, and an agent should pick by the question:

| Server | Scope | Use it for |
|---|---|---|
| `chrome-browser` (`chrome-devtools-mcp`) | one Chrome | pages, the DOM, console logs, clicking an element by selector |
| `desktop-control` (`nestbox-desktop-mcp`) | the whole screen | screenshots of any monitor, clicks and typing in any window, moving windows, changing the monitor layout |

`desktop-control` is registered by the control plane (migration
`0089_desktop_control_mcp.sql`, stdio, `packs = {desktop}`) and installed to
`/usr/local/bin/nestbox-desktop-mcp` by the generated Dockerfile. It speaks
line-delimited JSON-RPC 2.0 on stdin/stdout, protocol `2025-03-26`, and
implements `initialize`, `notifications/initialized`, `ping`, `tools/list` and
`tools/call`.

## The coordinate rule

A monitor is addressed by `monitor`:

- `m1` … `m8` — the id in the layout;
- `1` … `8` — the 1-based position in the layout;
- `Monitor 2` — the name, case-insensitively;
- `all` — the whole framebuffer (the default for `desktop_screenshot` and for
  `desktop_set_layout`'s counterpart, `desktop_layout`).

`x` and `y` are pixels **from that monitor's top-left corner**. The answer always
echoes `absolute`, the framebuffer point, so an agent can chain a screenshot of
`m2` with a click on `m2` without doing arithmetic on offsets. A point outside
the monitor is clamped to its last pixel — a click meant for an edge must never
land on the neighbour. `desktop_windows` reports the monitor each window starts
on (or `null` for the black corner of an L shape).

## Rules

1. **No shell.** Every command is an argument vector. A window class, a title or
   a typed string comes from a model, so a shell string would be a second command.
2. **The layout belongs to `nestbox-display`.** This server never calls `xrandr`
   itself; a change goes through `nestbox-display`, which validates it, applies
   it and writes the state file the console and the control API read. That file is
   a start-time record, not an authority: a VNC viewer can resize the framebuffer
   with SetDesktopSize, and `get` then reports what the screen has, with no stamp,
   so the console writes the new size instead of reading the old one back.
3. **Only allowlisted programs start.** `desktop_launch` knows `chrome`,
   `terminal`, `files` and `text-editor`. Nothing else, so a model cannot start a
   shell of its own choosing.
4. **Attribution is honest.** `NESTBOX_DISPLAY_ACTOR` defaults to `agent`, so the
   console can say who moved a monitor. The control API passes the operator's
   name for a change made in the UI.
5. **Failures are tool results, not crashes.** A missing binary, a refused
   layout or a timeout becomes `isError: true` with one sentence; the server
   keeps serving.
6. **Standard library only.** No install step beyond copying the file, so a
   rebuild cannot depend on a package index.
7. **Chrome trusts the egress CA or the desktop says so.** `nestbox-desktop`
   imports `/run/secrets/egress-ca.crt` into `~/.pki/nssdb` and then *verifies*
   it with `certutil -L -n nestbox-egress`; the outcome goes to
   `~/.nestbox/ca-state` (`trusted` / `failed` / `missing`). Without that file the
   failure is invisible: the proxy logs the request as allowed, Chrome shows a
   certificate error, and nothing explains it (ADR 0069).
8. **A stale X lock is cleared only when the display is dead.** A container restart can
   leave `/tmp/.X1-lock` behind while `Xtigervnc` is gone; without the check the desktop
   refuses to start, exits, and crash-loops under the supervisor with no Chrome at all.
9. **The proxy is a flag, not only an inherited variable.** Chrome gets
   `--proxy-server` from `env.sh` — for a gateway sandbox the loopback relay,
   which adds the sandbox's credential and is started here (ADR 0075) — plus a
   loopback bypass list. A Chrome that ignored the variables would otherwise go
   direct and bypass every decision.

## Limits

Same as U09's: 1–8 monitors, each side 320–7680 px, positions ≥ 0, no overlap, a
monitor must touch another at an edge, bounding box ≤ 16384 × 8640 and total area
≤ 36 000 000 px. Screenshot `scale` is 0.25–1 (default 0.5); scrot's crop is the
monitor rectangle in the framebuffer.

## Live proof

The commands run inside the running sandbox, not on the host:

```bash
BOX 'docker exec -i nestbox-sandbox-desktop-01 nestbox-desktop-mcp' < requests.jsonl
BOX 'docker exec nestbox-sandbox-desktop-01 nestbox-display get'
```
