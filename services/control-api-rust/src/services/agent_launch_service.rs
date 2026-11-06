//! The launcher inside a sandbox that starts each agent in its chosen sign-in
//! mode (ADR 0054).
//!
//! `install` writes `$HOME/.nestbox/bin/<agent>` (one script, dispatching on its
//! own name), `nestbox-agentctl`, `.nestbox/env.sh` (PATH, proxy and CA trust) and
//! the hook in `.bashrc` / `.profile`. `write_mode` flips one agent's mode file.
//! Nothing restarts, nothing rebuilds: the next process of that agent reads it.
//!
//! `backfill_launchers` gives a running sandbox the launcher it missed before this
//! feature existed, or when an install failed after the container had started. It
//! runs from the reconcile loop, so every running sandbox is checked at most every
//! ten minutes without a restart of the control plane (R04).
//!
//! A mode change is therefore cheap and reversible: the gateway credential never
//! leaves the container environment, the launcher only decides whether the agent
//! process inherits it, and a user who signs in with their own account still has
//! the same files on the same persistent home.

use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use uuid::Uuid;

use super::{ServiceContext, agent_auth_service, sandbox_service};
use crate::domain::agent_auth::{AgentAuthMode, AgentKind};
use crate::domain::pagination::{Cursor, ListParams};
use crate::error::{ApiError, ErrorCode};
use crate::store::TenantScope;
use crate::store::postgres::{login_rules, sandboxes as sandbox_store};

/// The script behind `$HOME/.nestbox/bin/claude`, `.../codex` and `.../opencode`.
///
/// One text installed under three names, because the three agents differ only in
/// where their configuration lives and in which environment keys carry the
/// gateway credential. It finds the real binary by walking `PATH` and skipping its
/// own directory, so `claude` typed in a shell still reaches the vendor binary.
const LAUNCHER: &str = r#"#!/bin/sh
# Nestbox launcher: starts the real agent with the sign-in mode chosen in the console.
# Written by Nestbox on every change; edit the console, not this file.
[ -f "$HOME/.nestbox/env.sh" ] && . "$HOME/.nestbox/env.sh"
# A gateway sandbox's proxy credential lives in a loopback relay, because Chrome
# (and most tools) cannot take one from --proxy-server. Ensure it is up; the same
# relay serves the browser in a desktop sandbox (ADR 0075).
relay="$HOME/.nestbox/bin/nestbox-proxy-relay"
if [ -x "$relay" ] && command -v python3 >/dev/null 2>&1; then
  pidfile="$HOME/.nestbox/proxy-relay.pid"
  if ! kill -0 "$(cat "$pidfile" 2>/dev/null)" 2>/dev/null; then
    python3 "$relay" >/dev/null 2>&1 &
    echo $! > "$pidfile"
    sleep 0.1
  fi
fi
agent="$(basename "$0")"
mode="$(cat "$HOME/.nestbox/mode/$agent" 2>/dev/null || echo gateway)"
self_dir="$HOME/.nestbox/bin"
real=""
old_ifs="$IFS"; IFS=:
for dir in $PATH; do
  [ "$dir" = "$self_dir" ] && continue
  if [ -x "$dir/$agent" ]; then real="$dir/$agent"; break; fi
done
IFS="$old_ifs"
if [ -z "$real" ]; then echo "nestbox: $agent is not installed in this sandbox" >&2; exit 127; fi
state="$HOME/.agent-state"
case "$agent" in
  claude) [ -d "$state" ] && export CLAUDE_CONFIG_DIR="$state/claude" ;;
  codex) if [ -d "$state" ]; then export CODEX_HOME="$state/codex"; mkdir -p "$CODEX_HOME"; fi ;;
  opencode)
    if [ -d "$state" ]; then
      export XDG_DATA_HOME="$state/xdg-data"
      if [ ! -d "$XDG_DATA_HOME/opencode" ] && [ -d "$HOME/.local/share/opencode" ]; then
        mkdir -p "$XDG_DATA_HOME" && cp -a "$HOME/.local/share/opencode" "$XDG_DATA_HOME/opencode"
      fi
    fi ;;
esac
if [ "$mode" = subscription ]; then
  exec env -u ANTHROPIC_AUTH_TOKEN -u ANTHROPIC_API_KEY -u ANTHROPIC_BASE_URL -u ANTHROPIC_MODEL \
    -u ANTHROPIC_SMALL_FAST_MODEL -u OPENAI_API_KEY -u OPENAI_BASE_URL -u OPENAI_API_BASE \
    -u OPENAI_MODEL "$real" "$@"
fi
# nestbox: gateway-origin
exec "$real" "$@"
"#;

/// The line in [`LAUNCHER`] that [`install`] replaces with the gateway endpoint this
/// runtime can reach, or with nothing when the deploy-wide address is already right.
const ORIGIN_MARKER: &str = "# nestbox: gateway-origin\n";

/// `$HOME/.nestbox/bin/nestbox-agentctl`: look at the supervised agents, restart one.
///
/// The status comes from the PID files the supervisor loop writes, not from a
/// process scan, so it names the agents Nestbox knows about and nothing else.
const AGENTCTL: &str = r#"#!/bin/sh
# Nestbox agent control: status of supervised agents, and restart one of them.
dir=/tmp/nestbox-agents
case "${1:-}" in
  status)
    for f in "$dir"/*.pid; do
      [ -e "$f" ] || continue
      name="$(basename "$f" .pid)"; pid="$(cat "$f")"
      if kill -0 "$pid" 2>/dev/null; then echo "$name running $pid"; else echo "$name stopped"; fi
    done ;;
  restart)
    [ -n "${2:-}" ] || { echo "usage: nestbox-agentctl restart <name>" >&2; exit 2; }
    f="$dir/$2.pid"
    [ -s "$f" ] || { echo "nestbox: no supervised agent named $2" >&2; exit 1; }
    kill -TERM "$(cat "$f")" ;;
  *) echo "usage: nestbox-agentctl status | restart <name>" >&2; exit 2 ;;
esac
"#;

/// The loopback relay a gateway sandbox's proxy credential is presented through.
///
/// Chrome does not take credentials from `--proxy-server`; a browser asks a proxy
/// for a challenge and expects an interactive answer. The relay is the answer: it
/// listens on loopback inside the sandbox, adds this sandbox's
/// `Proxy-Authorization` to every request and tunnel, and forwards to the
/// published proxy. The credential is read per connection, so a rotate takes
/// effect on the next request without restarting anything (ADR 0075).
const PROXY_RELAY: &str = r#"#!/usr/bin/env python3
"""A loopback forwarder that adds this sandbox's proxy credential."""

import os
import socket
import sys
import threading

STATE = os.path.join(os.path.expanduser("~"), ".nestbox")
CREDENTIAL = os.path.join(STATE, "proxy-credential")
UPSTREAM = os.path.join(STATE, "proxy-upstream")
LISTEN_HOST = "127.0.0.1"
LISTEN_PORT = 18087


def read_text(path):
    with open(path, "r", encoding="utf-8") as handle:
        return handle.read().strip()


def parse_upstream(value):
    rest = value.split("://", 1)[-1].split("/", 1)[0]
    host, _, port = rest.rpartition(":")
    if not host:
        return rest, 80
    return host, int(port)


def pump(source, target, closed):
    try:
        while not closed.is_set():
            data = source.recv(65536)
            if not data:
                break
            target.sendall(data)
    except OSError:
        pass
    finally:
        closed.set()
        try:
            target.shutdown(socket.SHUT_WR)
        except OSError:
            pass


def handle(client):
    upstream = None
    try:
        credential = read_text(CREDENTIAL)
        host, port = parse_upstream(read_text(UPSTREAM))
        upstream = socket.create_connection((host, port), 10)
        client.settimeout(30)
        buffer = b""
        while b"\r\n\r\n" not in buffer:
            chunk = client.recv(65536)
            if not chunk:
                return
            buffer += chunk
        head, _, rest = buffer.partition(b"\r\n\r\n")
        lines = head.split(b"\r\n")
        method = lines[0].split(b" ", 1)[0].upper()
        kept = [lines[0]]
        for line in lines[1:]:
            name = line.split(b":", 1)[0].strip().lower()
            if name in (b"proxy-authorization", b"proxy-connection", b"connection"):
                continue
            kept.append(line)
        kept.append(b"Proxy-Authorization: " + credential.encode())
        if method != b"CONNECT":
            # One request per upstream connection: the header is added once, and
            # a keep-alive stream would let the next request leave without it.
            kept.append(b"Connection: close")
        upstream.sendall(b"\r\n".join(kept) + b"\r\n\r\n" + rest)
        client.settimeout(None)
        closed = threading.Event()
        back = threading.Thread(target=pump, args=(upstream, client, closed), daemon=True)
        back.start()
        pump(client, upstream, closed)
        back.join(timeout=5)
    except OSError:
        pass
    finally:
        for sock in (client, upstream):
            if sock is not None:
                try:
                    sock.close()
                except OSError:
                    pass


def main():
    server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        server.bind((LISTEN_HOST, LISTEN_PORT))
        server.listen(128)
    except OSError:
        # Another relay already holds the port: this sandbox has one, which is
        # the whole point.
        return 0
    while True:
        try:
            client, _ = server.accept()
        except OSError:
            return 0
        threading.Thread(target=handle, args=(client,), daemon=True).start()


if __name__ == "__main__":
    sys.exit(main())
"#;

/// The install script: writes the three files, the mode files, the CA bundle and
/// the shell hook. Every write goes through a `.new` file and a `mv`, so a reader
/// never sees half a script.
const INSTALL: &str = r#"set -eu
d="$HOME/.nestbox"
mkdir -p "$d/bin" "$d/mode"
printf %s "$1" | base64 -d > "$d/bin/.launcher.new"
for a in claude codex opencode; do
  cp "$d/bin/.launcher.new" "$d/bin/$a.new"; chmod 755 "$d/bin/$a.new"; mv "$d/bin/$a.new" "$d/bin/$a"
done
rm -f "$d/bin/.launcher.new"
printf %s "$2" | base64 -d > "$d/bin/nestbox-agentctl.new"
chmod 755 "$d/bin/nestbox-agentctl.new"; mv "$d/bin/nestbox-agentctl.new" "$d/bin/nestbox-agentctl"
printf %s "$3" | base64 -d > "$d/env.sh.new"; mv "$d/env.sh.new" "$d/env.sh"
if [ -n "${4:-}" ] && command -v python3 >/dev/null 2>&1; then
  printf %s "$4" | base64 -d > "$d/bin/nestbox-proxy-relay.new"
  chmod 755 "$d/bin/nestbox-proxy-relay.new"; mv "$d/bin/nestbox-proxy-relay.new" "$d/bin/nestbox-proxy-relay"
  cat > "$d/proxy-credential.new"
  chmod 600 "$d/proxy-credential.new"; mv "$d/proxy-credential.new" "$d/proxy-credential"
  printf '%s\n' "$5" > "$d/proxy-upstream.new"; mv "$d/proxy-upstream.new" "$d/proxy-upstream"
  if ! kill -0 "$(cat "$d/proxy-relay.pid" 2>/dev/null)" 2>/dev/null; then
    python3 "$d/bin/nestbox-proxy-relay" >/dev/null 2>&1 &
    echo $! > "$d/proxy-relay.pid"
  fi
fi
shift 5
for pair in "$@"; do
  printf '%s\n' "${pair#*=}" > "$d/mode/${pair%%=*}"
done
if [ -s /run/secrets/egress-ca.crt ]; then
  src="${SSL_CERT_FILE:-/etc/ssl/certs/ca-certificates.crt}"
  [ "$src" = "$d/ca-bundle.crt" ] && src=/etc/ssl/certs/ca-certificates.crt
  [ -s "$src" ] || src=/etc/ssl/certs/ca-certificates.crt
  if cat "$src" /run/secrets/egress-ca.crt > "$d/ca-bundle.crt.new" 2>/dev/null; then
    mv "$d/ca-bundle.crt.new" "$d/ca-bundle.crt"
  fi
fi
for rc in "$HOME/.bashrc" "$HOME/.profile"; do
  [ -f "$rc" ] || : > "$rc"
  if ! grep -q '# >>> nestbox >>>' "$rc"; then
    printf '\n# >>> nestbox >>>\n[ -f "$HOME/.nestbox/env.sh" ] && . "$HOME/.nestbox/env.sh"\n# <<< nestbox <<<\n' >> "$rc"
  fi
done
# A shell that was already open when the launcher arrived has its own PATH, and a
# new pane inherits the tmux server's. Put the launcher first there too, once:
# without this the terminal keeps starting the vendor binary and the mode switch
# silently does nothing in that pane (R04).
if command -v tmux >/dev/null 2>&1 && tmux ls >/dev/null 2>&1; then
  old_path="$(tmux show-environment -g PATH 2>/dev/null | sed 's/^PATH=//' || true)"
  case "${old_path:-$PATH}" in
    *"$HOME/.nestbox/bin"*) ;;
    *) tmux set-environment -g PATH "$HOME/.nestbox/bin:${old_path:-$PATH}" ;;
  esac
fi
"#;

/// The one-line script that flips a single agent's mode. Small on purpose: it runs
/// on every switch and must not depend on anything `install` left behind.
const WRITE_MODE: &str = r#"set -eu
mkdir -p "$HOME/.nestbox/mode"
printf '%s\n' "$2" > "$HOME/.nestbox/mode/$1"
"#;

/// Quote a value for a POSIX shell: wrap in single quotes, escape single quotes.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// The text of `.nestbox/env.sh` for the given proxy environment.
///
/// The launcher and every login shell source this, so the sandbox's own tools and
/// the agents agree about where the proxy is and which CA bundle to trust. The
/// proxy values are quoted: they are operator input, not shell code.
fn render_env_sh(egress_env: &BTreeMap<String, String>) -> String {
    let mut out = String::from(
        "# Written by Nestbox on every change; edit the console, not this file.\n\
         case \":$PATH:\" in *\":$HOME/.nestbox/bin:\"*) ;; *) export PATH=\"$HOME/.nestbox/bin:$PATH\" ;; esac\n\
         if [ -s \"$HOME/.nestbox/ca-bundle.crt\" ]; then\n\
         \x20 for v in SSL_CERT_FILE REQUESTS_CA_BUNDLE CURL_CA_BUNDLE GIT_SSL_CAINFO AWS_CA_BUNDLE; do export \"$v=$HOME/.nestbox/ca-bundle.crt\"; done\n\
         \x20 [ -s /run/secrets/egress-ca.crt ] && export NODE_EXTRA_CA_CERTS=/run/secrets/egress-ca.crt\n\
         fi\n",
    );
    for key in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "NESTBOX_PROXY_UPSTREAM",
    ] {
        if let Some(value) = egress_env.get(key) {
            out.push_str(&format!("export {key}={}\n", shell_quote(value)));
        }
    }
    // No model endpoint here. `env.sh` is sourced by every login shell and holds
    // what is true in both modes — PATH, the proxy, the trust bundle (ADR 0055).
    // The gateway address belongs to the mode, so the launcher sets it, and only
    // in `gateway`; a sourced file cannot follow the mode.
    out
}

/// The accounting proxy on the runtime network, where a Docker sandbox reaches
/// it by its compose name (ADR 0058 lists the services on that network).
const DOCKER_ACCOUNTING_ORIGIN: &str = "http://accounting-proxy:8099";

/// The shell block that moves a Docker sandbox's model base URLs to the accounting
/// proxy's compose address, or `None` when the deploy-wide address is already right.
///
/// `NESTBOX_ACCOUNTING_PROXY_URL` names one address for the whole deployment, and on
/// an OpenShell deployment that is `host.openshell.internal`, a name that exists only
/// inside a gateway sandbox. A container then sends its completion to a name it
/// cannot resolve and the accounting proxy sees no request (ADR 0069 states the same
/// rule for the egress proxy). Only the origin changes: the path stays, because the
/// path names the sandbox the proxy attributes the request to. No credential is
/// written here; those stay in the container environment and the launcher decides
/// per mode whether the agent inherits them (ADR 0055).
fn docker_accounting_rewrite_for(
    egress_env: &BTreeMap<String, String>,
    origin: Option<&str>,
) -> Option<String> {
    if !docker_egress(egress_env) {
        return None;
    }
    let origin = origin?.trim().trim_end_matches('/');
    if origin.is_empty() || origin == DOCKER_ACCOUNTING_ORIGIN {
        return None;
    }
    let old = shell_quote(origin);
    let new = shell_quote(DOCKER_ACCOUNTING_ORIGIN);
    let mut block = String::from(
        "# The accounting proxy answers at a compose name on this runtime; the deploy-wide\n\
         # name does not resolve in a container (ADR 0069). Only each origin changes.\n",
    );
    for key in ["ANTHROPIC_BASE_URL", "OPENAI_BASE_URL", "OPENAI_API_BASE"] {
        block.push_str(&format!(
            "case \"${key}\" in\n  {old}/*) export {key}={new}\"${{{key}#{old}}}\" ;;\nesac\n"
        ));
    }
    Some(block)
}

/// Whether this sandbox's proxy environment is the Docker runtime's.
///
/// The egress proxy is the one value `write_agent_files` derives from the sandbox's
/// runtime (ADR 0069), so it also tells this function which runtime the container
/// is on. An environment without a proxy answers no, and keeps the deploy-wide
/// address: a wrong guess here would break a working gateway sandbox.
fn docker_egress(egress_env: &BTreeMap<String, String>) -> bool {
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Some(value) = egress_env.get(key) {
            return !value.contains("host.openshell.internal");
        }
    }
    false
}

/// The launcher text with the model endpoint this runtime can reach.
///
/// The block is placed after the `subscription` branch, so it only runs in `gateway`
/// mode. That is where a gateway address belongs: `env.sh` is sourced by every login
/// shell and holds what is true in both modes — PATH, the proxy, the trust bundle —
/// so an address that only `gateway` may use cannot live there (ADR 0055). Nothing
/// is written when the deploy-wide address already resolves, and no credential is
/// written at all.
fn launcher_with_origin(egress_env: &BTreeMap<String, String>) -> String {
    launcher_with_origin_for(
        egress_env,
        super::provider_service::accounting_proxy_url().as_deref(),
    )
}

/// [`launcher_with_origin`] with the deploy-wide origin passed in, so the text can be
/// tested without the process environment.
fn launcher_with_origin_for(egress_env: &BTreeMap<String, String>, origin: Option<&str>) -> String {
    let block = docker_accounting_rewrite_for(egress_env, origin).unwrap_or_default();
    LAUNCHER.replace(ORIGIN_MARKER, &block)
}

/// The argv that runs [`INSTALL`], with the mode pairs appended.
///
/// Pure so that a test can assert what is *not* in it: the credential is never
/// an element, because `ps` shows a process's argv to every user of the sandbox
/// (ADR 0075). It travels on stdin.
fn install_command(
    egress_env: &BTreeMap<String, String>,
    modes: &[(AgentKind, AgentAuthMode)],
    credential: Option<&str>,
    upstream: Option<&str>,
) -> Vec<String> {
    let engine = base64::engine::general_purpose::STANDARD;
    let mut command = vec![
        "sh".to_string(),
        "-c".to_string(),
        INSTALL.to_string(),
        "sh".to_string(),
        engine.encode(launcher_with_origin(egress_env)),
        engine.encode(AGENTCTL),
        engine.encode(render_env_sh(egress_env)),
        credential.map(|_| engine.encode(PROXY_RELAY)).unwrap_or_default(),
        upstream.map(str::to_string).unwrap_or_default(),
    ];
    for (agent, mode) in modes {
        command.push(format!("{}={}", agent.as_str(), mode.as_str()));
    }
    command
}

/// Install or refresh the launcher, agentctl and environment in a sandbox.
///
/// Runs inside the container because only the container knows where the vendor
/// binaries are and which CA bundle it has; the control plane only supplies the
/// text. A sandbox that cannot be reached is a 503 rather than a silent success,
/// so a mode change never claims to have taken effect when it did not.
///
/// `credential` and `upstream` are present only for a gateway sandbox: the relay
/// script, the `Proxy-Authorization` header and the address it dials are written
/// as files. The credential reaches the script on stdin, never in its argument
/// vector, and never as an environment variable that a process list or a stored
/// spec would expose (ADR 0075).
pub async fn install(
    ctx: &ServiceContext,
    sandbox_name: &str,
    modes: &[(AgentKind, AgentAuthMode)],
    egress_env: &BTreeMap<String, String>,
    credential: Option<&str>,
    upstream: Option<&str>,
) -> Result<(), ApiError> {
    let command = install_command(egress_env, modes, credential, upstream);
    // The credential is the one value that never becomes an argument: `ps` shows
    // a process's argv to every user of the box. It arrives on stdin instead,
    // which the install script writes into its 0600 file (ADR 0075).
    let result = match credential {
        Some(value) => {
            ctx.runtime
                .exec_with_stdin(sandbox_name, &command, value, 30)
                .await
        }
        None => ctx.runtime.exec(sandbox_name, &command, 30).await,
    };
    match result {
        Ok(result) if result.exit_code == Some(0) => Ok(()),
        Ok(result) => Err(ApiError::unavailable(
            ErrorCode::NODE_RUNTIME_UNAVAILABLE,
            format!(
                "The agent launcher could not be installed (exit {:?}): {}",
                result.exit_code,
                result.output.chars().take(300).collect::<String>()
            ),
        )),
        Err(error) => Err(ApiError::unavailable(
            ErrorCode::NODE_RUNTIME_UNAVAILABLE,
            error.to_string(),
        )),
    }
}

/// Write one agent's mode file.
///
/// Deliberately does not reinstall the launcher: the launcher reads the mode file
/// on every start, so a switch is one small write and cannot fail on an unrelated
/// file. A running process is restarted by `agent_auth_service`, not here.
pub async fn write_mode(
    ctx: &ServiceContext,
    sandbox_name: &str,
    agent: AgentKind,
    mode: AgentAuthMode,
) -> Result<(), ApiError> {
    let command = vec![
        "sh".to_string(),
        "-c".to_string(),
        WRITE_MODE.to_string(),
        "sh".to_string(),
        agent.as_str().to_string(),
        mode.as_str().to_string(),
    ];
    match ctx.runtime.exec(sandbox_name, &command, 15).await {
        Ok(result) if result.exit_code == Some(0) => Ok(()),
        Ok(result) => Err(ApiError::unavailable(
            ErrorCode::NODE_RUNTIME_UNAVAILABLE,
            format!(
                "The sign-in mode of {} could not be written (exit {:?}): {}",
                agent.as_str(),
                result.exit_code,
                result.output.chars().take(300).collect::<String>()
            ),
        )),
        Err(error) => Err(ApiError::unavailable(
            ErrorCode::NODE_RUNTIME_UNAVAILABLE,
            error.to_string(),
        )),
    }
}

/// How long a sandbox is trusted to have a launcher before it is checked again.
///
/// The reconcile loop runs every 30 s. A check reaches a running container, so a
/// sandbox that is healthy should not pay for one on every pass; ten minutes is
/// short enough that a failed install is repaired while an operator is still
/// looking at the console (R04).
const LAUNCHER_RECHECK: Duration = Duration::from_secs(10 * 60);

/// Sandboxes already checked in this process, with the time of the check.
///
/// Process-wide because the reconcile loop is one task and every sandbox is
/// checked independently; a restart costs one extra check per sandbox, nothing
/// more.
fn launcher_checks() -> &'static Mutex<std::collections::HashMap<Uuid, Instant>> {
    static CHECKED: OnceLock<Mutex<std::collections::HashMap<Uuid, Instant>>> = OnceLock::new();
    CHECKED.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// True when this sandbox is due for a launcher check; marks it checked.
fn due_for_launcher_check(sandbox_id: Uuid) -> bool {
    let mut checked = launcher_checks()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = Instant::now();
    if let Some(previous) = checked.get(&sandbox_id)
        && now.duration_since(*previous) < LAUNCHER_RECHECK
    {
        return false;
    }
    checked.insert(sandbox_id, now);
    true
}

/// True when every switchable agent has an executable launcher in the sandbox.
///
/// A missing launcher is not an error here: it is the condition this function
/// repairs. A runner that does not answer also counts as missing, so the next
/// pass tries the install rather than assuming the old container is fine.
async fn launcher_present(
    ctx: &ServiceContext,
    sandbox_name: &str,
    modes: &[(AgentKind, AgentAuthMode)],
) -> bool {
    for (agent, _) in modes {
        let command = vec![
            "sh".to_string(),
            "-c".to_string(),
            format!("test -x \"$HOME/.nestbox/bin/{}\"", agent.as_str()),
        ];
        match ctx.runtime.exec(sandbox_name, &command, 5).await {
            Ok(result) if result.exit_code == Some(0) => {}
            _ => return false,
        }
    }
    true
}

/// Give every running sandbox with a switchable agent the launcher it lacks.
///
/// A sandbox created before the launcher existed, or one whose install failed
/// after the container had started, would otherwise report a mode it cannot
/// apply. Unlike a mode change this is not a request: it walks every data center
/// on the reconcile tick and returns how many sandboxes it repaired. The caller
/// logs the count; a single broken sandbox must not stop the others (R04).
pub async fn backfill_launchers(ctx: &ServiceContext) -> Result<u64, ApiError> {
    let environments = login_rules::environment_ids(&ctx.pool)
        .await
        .map_err(ApiError::from)?;
    let mut installed = 0;
    for environment_id in environments {
        let mut cursor: Option<Cursor> = None;
        loop {
            let mut params = ListParams {
                limit: ListParams::MAX_LIMIT,
                ..ListParams::default()
            };
            params
                .filters
                .insert("status".to_string(), "running".to_string());
            params.cursor = cursor.clone();
            // `params` is reused for the next page; only the cursor moves.
            let page = {
                let mut scope = TenantScope::begin(&ctx.pool, environment_id)
                    .await
                    .map_err(ApiError::from)?;
                let page = sandbox_store::list(&mut scope, &params)
                    .await
                    .map_err(ApiError::from)?;
                scope.commit().await.map_err(ApiError::from)?;
                page
            };
            for sandbox in &page.items {
                if !due_for_launcher_check(sandbox.id) {
                    continue;
                }
                let modes =
                    match agent_auth_service::modes_for(ctx, environment_id, sandbox.id).await {
                        Ok(modes) => modes,
                        Err(error) => {
                            tracing::warn!(
                                sandbox = %sandbox.name,
                                code = error.code.0,
                                "launcher backfill could not read the modes"
                            );
                            continue;
                        }
                    };
                if modes.is_empty() || launcher_present(ctx, &sandbox.name, &modes).await {
                    continue;
                }
                match sandbox_service::write_agent_files(ctx, environment_id, sandbox.id).await {
                    Ok(_) => installed += 1,
                    Err(error) => tracing::warn!(
                        sandbox = %sandbox.name,
                        code = error.code.0,
                        "launcher backfill could not write the agent files"
                    ),
                }
            }
            cursor = page.next_cursor.as_deref().and_then(Cursor::decode);
            if cursor.is_none() {
                break;
            }
        }
    }
    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxy_env() -> BTreeMap<String, String> {
        let mut environment = BTreeMap::new();
        environment.insert("HTTPS_PROXY".into(), "http://egress-proxy:3128".into());
        environment.insert("NO_PROXY".into(), "localhost,egress-proxy".into());
        environment
    }

    /// Write a script to a throw-away file and ask the shell whether it parses.
    fn parses(script: &str, name: &str) -> bool {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "nestbox-b01-{}-{name}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        if std::fs::write(&path, script).is_err() {
            return false;
        }
        let status = std::process::Command::new("sh")
            .arg("-n")
            .arg(&path)
            .status();
        let _ = std::fs::remove_file(&path);
        status.map(|status| status.success()).unwrap_or(false)
    }

    #[test]
    fn a_value_with_a_quote_survives_the_shell() {
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn the_environment_names_the_proxy_in_both_spellings() {
        let mut environment = proxy_env();
        environment.insert("http_proxy".into(), "http://egress-proxy:3128".into());
        let text = render_env_sh(&environment);
        assert!(text.contains("export HTTPS_PROXY='http://egress-proxy:3128'"));
        assert!(text.contains("export http_proxy='http://egress-proxy:3128'"));
        assert!(
            !text.contains("export ALL_PROXY="),
            "only what the sandbox was given"
        );
    }

    #[test]
    fn a_docker_sandbox_moves_the_accounting_origin_and_keeps_the_path() {
        let origin = "http://host.openshell.internal:18099";
        let block = docker_accounting_rewrite_for(&proxy_env(), Some(origin))
            .expect("a Docker sandbox gets the rewrite");
        assert!(block.contains("export ANTHROPIC_BASE_URL='http://accounting-proxy:8099'"));
        let script = format!(
            "ANTHROPIC_BASE_URL={origin}/s/claude-01/u/http/10.90.92.30:20128\n\
             export ANTHROPIC_BASE_URL\n{block}\
             printf '%s\\n' \"$ANTHROPIC_BASE_URL\"\n"
        );
        let done = std::process::Command::new("sh")
            .arg("-c")
            .arg(&script)
            .output()
            .expect("the shell runs");
        assert_eq!(
            String::from_utf8_lossy(&done.stdout).trim(),
            "http://accounting-proxy:8099/s/claude-01/u/http/10.90.92.30:20128"
        );
    }

    #[test]
    fn the_gateway_origin_lives_in_the_launcher_and_not_in_env_sh() {
        let origin = "http://host.openshell.internal:18099";
        let launcher = launcher_with_origin_for(&proxy_env(), Some(origin));
        assert!(launcher.contains("export ANTHROPIC_BASE_URL='http://accounting-proxy:8099'"));
        // The gateway branch only: a subscription start never reaches the block.
        let block_at = launcher
            .find("# The accounting proxy answers")
            .expect("the block is written");
        let branch_at = launcher
            .find("if [ \"$mode\" = subscription ]")
            .expect("the branch exists");
        assert!(
            block_at > branch_at,
            "the block must sit after the subscription branch"
        );
        assert!(
            !launcher.contains("nestbox: gateway-origin"),
            "the marker is replaced"
        );
        assert!(parses(&launcher, "launcher-docker"));
        // `env.sh` is sourced by every login shell, so no gateway address there
        // (ADR 0055); a sandbox with nothing to correct gets no block at all.
        assert!(!render_env_sh(&proxy_env()).contains("ANTHROPIC_BASE_URL"));
        let plain = launcher_with_origin_for(&proxy_env(), None);
        assert!(!plain.contains("export ANTHROPIC_BASE_URL"));
    }

    #[test]
    fn a_gateway_sandbox_keeps_the_accounting_address() {
        let mut environment = BTreeMap::new();
        environment.insert(
            "HTTPS_PROXY".into(),
            "http://host.openshell.internal:18087".into(),
        );
        let gateway = Some("http://host.openshell.internal:18099");
        assert!(docker_accounting_rewrite_for(&environment, gateway).is_none());
        assert!(docker_accounting_rewrite_for(&BTreeMap::new(), gateway).is_none());
        assert!(
            docker_accounting_rewrite_for(&proxy_env(), Some(DOCKER_ACCOUNTING_ORIGIN)).is_none()
        );
    }

    #[test]
    fn the_environment_puts_the_launcher_first_on_the_path() {
        let text = render_env_sh(&proxy_env());
        assert!(text.contains(".nestbox/bin"));
        assert!(text.contains("ca-bundle.crt"));
    }

    #[test]
    fn the_launcher_strips_the_gateway_credential_in_subscription_mode() {
        assert!(LAUNCHER.contains("env -u ANTHROPIC_AUTH_TOKEN"));
        assert!(LAUNCHER.contains("exec \"$real\" \"$@\""));
        assert!(LAUNCHER.contains("$HOME/.agent-state"));
    }

    #[test]
    fn every_script_the_service_writes_parses_in_a_posix_shell() {
        assert!(parses(LAUNCHER, "launcher"));
        assert!(parses(
            &launcher_with_origin_for(&proxy_env(), Some("http://host.openshell.internal:18099")),
            "launcher-docker"
        ));
        assert!(parses(AGENTCTL, "agentctl"));
        assert!(parses(INSTALL, "install"));
        assert!(parses(WRITE_MODE, "write-mode"));
        assert!(parses(&render_env_sh(&proxy_env()), "env.sh"));
    }

    #[test]
    fn the_credential_to_the_proxy_is_not_an_argument() {
        let credential = "bmVzdGJveDpzZWNyZXQ=";
        let command = install_command(
            &proxy_env(),
            &[(AgentKind::Claude, AgentAuthMode::Gateway)],
            Some(credential),
            Some("http://host.openshell.internal:18099"),
        );
        assert!(command.iter().all(|part| part != credential));
        let engine = base64::engine::general_purpose::STANDARD;
        assert!(command.iter().any(|part| part == &engine.encode(PROXY_RELAY)));
        assert!(INSTALL.contains("cat > \"$d/proxy-credential.new\""));
    }

    #[test]
    fn the_agentctl_reports_and_restarts_by_pid_file() {
        assert!(AGENTCTL.contains("/tmp/nestbox-agents"));
        assert!(AGENTCTL.contains("kill -TERM"));
    }
}
