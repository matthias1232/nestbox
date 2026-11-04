# Egress: from a click to a page that loads

What breaks a sandbox's internet access, in the order it fails, and what to check
when a release looks like it did nothing. Every step here has cost a session
before it was written down (ADR 0069).

## The chain

1. **The proxy address in the sandbox.** `write_agent_files` writes
   `$HOME/.nestbox/env.sh` from `sandbox_proxy_url(mode, exit)`, which asks the
   sandbox's *runtime*: a container gets `http://egress-proxy:3128`, a gateway
   sandbox gets `http://host.openshell.internal:18087`. The launcher re-reads the
   file on every agent start, and a start rewrites it. A container told about the
   gateway address resolves nothing: Chrome says "proxy error", no request reaches
   Envoy, no decision exists, no alert exists.
2. **Chrome's own configuration.** `nestbox-desktop` passes `--proxy-server` from
   that environment plus a loopback bypass list, so a Chrome that ignores the
   variables does not go direct.
3. **The CA in Chrome's store.** In `transparent` and `hybrid` the broker re-signs
   every connection. Chrome ignores `SSL_CERT_FILE`, so `nestbox-desktop` imports
   `/run/secrets/egress-ca.crt` into `~/.pki/nssdb` and verifies it; the outcome is
   in `~/.nestbox/ca-state` (`trusted` / `failed` / `missing`). An untrusted CA
   looks like a block but the proxy logged `allow`, so no alert appears.
4. **The decision.** Envoy asks `GET /api/v1/internal/policy/check/` with the
   sandbox's source IP. Order: a DNS deny beats everything except `off_allow_all`;
   then a covering window; then the first matching rule by priority; otherwise
   default deny. `deny` → 403, `allow` → the request proceeds, and in an inspecting
   mode the broker terminates and re-encrypts.
5. **The answer.** A stored rule answers the alert when it matches the host exactly
   or through its `*.site` pattern and was created after the first refusal; a
   window answers it when its channel is `all`, the alert's channel, or the
   `proxy`/`tunnel`/`inspected` family. A `CONNECT` is logged as `tunnel`, which is
   why a window opened on `proxy` alone used to leave the alert standing.

## What a release covers

`POST /sandboxes/{id}/allow` defaults to `cover: "site"`: `*.host`, every port,
every protocol. That is deliberate — `google.com` redirects to `www.google.com`, a
speed test talks to CDN and test hosts, and each missed host was a new refusal. A
caller that wants the narrow rule sends `cover: "host"`.

## Known limits

- `desktop-os` on the OpenShell runtime cannot hold `transparent`: OpenShell 0.1.6
  rejects `CONNECT` to an upstream proxy (ADR 0052). Its forward-proxy denies name
  the proxy host itself and are noise, not destinations to allow.
- The inspected hop has no `upgrade_configs`, so a WebSocket in `transparent`
  fails even when its host is allowed. Relevant for speed tests and some editors.

## Check it on the box

```sh
# what the sandbox was told
docker exec nestbox-sandbox-desktop-01 sh -c 'env | grep -i proxy; cat ~/.nestbox/ca-state'
# what Chrome does with the page
docker exec nestbox-sandbox-desktop-01 curl -s http://127.0.0.1:9222/json
# what the proxy decided
docker logs --since 5m nestbox-egress-proxy-1 2>&1 | grep -E 'decision|listener'
```
