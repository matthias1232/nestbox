//! The launcher inside a sandbox that starts each agent in its chosen sign-in
//! mode (ADR 0054).
//!
//! `install` writes `$HOME/.nestbox/bin/<agent>` (one script, dispatching on its
//! own name), `nestbox-agentctl`, `.nestbox/env.sh` (PATH, proxy and CA trust) and
//! the hook in `.bashrc` / `.profile`. `write_mode` flips one agent's mode file.
//! Nothing restarts, nothing rebuilds: the next process of that agent reads it.
//!
//! A mode change is therefore cheap and reversible: the gateway credential never
//! leaves the container environment, the launcher only decides whether the agent
//! process inherits it, and a user who signs in with their own account still has
//! the same files on the same persistent home.

use std::collections::BTreeMap;

use base64::Engine;
use uuid::Uuid;

use super::ServiceContext;
use crate::domain::agent_auth::{AgentAuthMode, AgentKind};
use crate::error::{ApiError, ErrorCode};
use crate::store::postgres::model_grants as store;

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
shift 3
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
        None,
    )
}

/// [`launcher_with_origin`] with the deploy-wide origin — and the sandbox's mac —
/// passed in, so the text can be tested without the process environment.
fn launcher_with_origin_for(
    egress_env: &BTreeMap<String, String>,
    origin: Option<&str>,
    mac: Option<(&str, &str)>,
) -> String {
    let mut block = docker_accounting_rewrite_for(egress_env, origin).unwrap_or_default();
    if let Some((sandbox_name, mac)) = mac {
        block.push_str(&mac_rewrite_for(sandbox_name, mac));
    }
    LAUNCHER.replace(ORIGIN_MARKER, &block)
}

/// The block that puts the sandbox's mac into the model base URLs it starts with.
///
/// The container environment is written once, when the sandbox is created. A
/// sandbox that was created before the proof existed — or before the deployment's
/// key was replaced — would otherwise keep a base URL the accounting proxy answers
/// `401` to until it is rebuilt. The launcher runs on every agent start, so this is
/// where the value can be repaired without a new container.
///
/// Nothing is emitted for a name or mac that is not the shape the proxy accepts, and
/// nothing is rewritten when the base URL carries no `/s/<name>/` at all (a
/// deployment that does not route model traffic). The mac is not a credential: it is
/// derived on every use, never stored, and it stays out of `env.sh` because the model
/// endpoint is only used in `gateway` mode (ADR 0055, ADR 0073).
fn mac_rewrite_for(sandbox_name: &str, mac: &str) -> String {
    let plain = format!("/s/{sandbox_name}/");
    if sandbox_name.is_empty()
        || !sandbox_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        || !crate::domain::agent_config::is_sandbox_mac(mac)
    {
        return String::new();
    }
    let proven = format!("/s/{sandbox_name}.{mac}/");
    let mut block = String::from(
        "# The accounting proxy needs to know which sandbox asks, and a name in a path is\n\
         # not a proof (ADR 0073). The mac is derived, never stored, and not a credential.\n",
    );
    for key in ["ANTHROPIC_BASE_URL", "OPENAI_BASE_URL", "OPENAI_API_BASE"] {
        block.push_str(&format!(
            "case \"${{{key}-}}\" in\n  *{plain}*) export {key}=\"${{{key}%%{plain}*}}{proven}${{{key}#*{plain}}}\" ;;\nesac\n"
        ));
    }
    block
}

/// Install or refresh the launcher, agentctl and environment in a sandbox.
///
/// Runs inside the container because only the container knows where the vendor
/// binaries are and which CA bundle it has; the control plane only supplies the
/// text. A sandbox that cannot be reached is a 503 rather than a silent success,
/// so a mode change never claims to have taken effect when it did not.
pub async fn install(
    ctx: &ServiceContext,
    sandbox_name: &str,
    modes: &[(AgentKind, AgentAuthMode)],
    egress_env: &BTreeMap<String, String>,
) -> Result<(), ApiError> {
    let engine = base64::engine::general_purpose::STANDARD;
    let origin = super::provider_service::accounting_proxy_url();
    let mac = if origin.is_some() {
        sandbox_mac_by_name(ctx, sandbox_name).await
    } else {
        None
    };
    let launcher = launcher_with_origin_for(
        egress_env,
        origin.as_deref(),
        mac.as_deref().map(|mac| (sandbox_name, mac)),
    );
    let mut command = vec![
        "sh".to_string(),
        "-c".to_string(),
        INSTALL.to_string(),
        "sh".to_string(),
        engine.encode(launcher),
        engine.encode(AGENTCTL),
        engine.encode(render_env_sh(egress_env)),
    ];
    for (agent, mode) in modes {
        command.push(format!("{}={}", agent.as_str(), mode.as_str()));
    }
    match ctx.runtime.exec(sandbox_name, &command, 30).await {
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

// -- what the accounting proxy may relay, and for whom ----------------------

/// The key a sandbox's accounting mac is derived under.
///
/// The appliance's own secret master key (`vault_key`, 64 hex characters) is the
/// only long-lived secret every deployment already has: `init-data` generates it
/// once, the database never holds it, and it cannot be replaced without
/// re-encrypting the store. Deriving the mac from it means a deployment has no new
/// file to provision, and the mac itself is computed on every use, never stored
/// (ADR 0073).
fn accounting_key(ctx: &ServiceContext) -> Option<[u8; 32]> {
    crate::security::vault::master_key(&ctx.secret_dir).ok()
}

/// The mac that proves one sandbox in the accounting proxy's path.
///
/// The HMAC is over the sandbox id under a domain separator, so a value the proxy
/// accepts for one sandbox cannot be produced for another. `None` when the
/// deployment has no key, has no such sandbox, or the lookup failed: a caller that
/// receives `None` writes no mac at all, because an absent mac is a refusal and a
/// guessed one would be a hole.
pub async fn sandbox_mac(
    ctx: &ServiceContext,
    environment_id: Uuid,
    sandbox_name: &str,
) -> Option<String> {
    let key = accounting_key(ctx)?;
    let sandbox = sandbox_by_name(ctx, environment_id, sandbox_name).await?;
    Some(mac_of(&key, sandbox.id))
}

/// [`sandbox_mac`] for a sandbox that is only known by name.
async fn sandbox_mac_by_name(ctx: &ServiceContext, sandbox_name: &str) -> Option<String> {
    let environment_id = crate::services::media_service::sandbox_environment(ctx, sandbox_name)
        .await
        .ok()?;
    sandbox_mac(ctx, environment_id, sandbox_name).await
}

/// The mac of one sandbox id under the accounting key, truncated to what a path
/// carries.
fn mac_of(key: &[u8], sandbox_id: Uuid) -> String {
    let message = format!(
        "{}{sandbox_id}",
        crate::domain::agent_config::SANDBOX_MAC_DOMAIN
    );
    let digest = crate::services::privacy_service::fingerprint_with(Some(key), &message);
    digest
        .chars()
        .take(crate::domain::agent_config::SANDBOX_MAC_CHARS)
        .collect()
}

/// One sandbox of a data center, by name, or `None` when it does not exist.
async fn sandbox_by_name(
    ctx: &ServiceContext,
    environment_id: Uuid,
    sandbox_name: &str,
) -> Option<store::SandboxRef> {
    let mut scope = crate::store::TenantScope::begin(&ctx.pool, environment_id)
        .await
        .ok()?;
    let found = store::sandbox_ref_by_name(&mut scope, sandbox_name)
        .await
        .ok()
        .flatten();
    if let Err(error) = scope.commit().await {
        tracing::warn!(sandbox = %sandbox_name, reason = %error, "the sandbox lookup could not be committed");
    }
    found
}

/// The upstream bases the control plane configured for one sandbox, for the
/// accounting proxy's allow list (ADR 0073).
///
/// Two sources, because a sandbox's model traffic has two shapes: every provider
/// profile of its environment (the gateway an agent is configured for, and the
/// model servers of this deployment) and the endpoints of its effective model
/// grants (the router picks one per request). A profile list is used rather than
/// the one profile a pack happens to select, because the same environment serves
/// several packs and the answer must not depend on which one asked. Both are
/// reduced to scheme, host and port, which is the only part a destination can be
/// matched on. The list can be empty — a sandbox with no profile and no grant may
/// reach nothing — and an empty list refuses everything, which is the answer the
/// proxy acts on.
///
/// A wrong or missing mac is `401` here, before a single base is read: the answer
/// names the sandbox, so it may only be given to a caller that proves it.
pub async fn accounting_upstreams(
    ctx: &ServiceContext,
    sandbox_name: &str,
    mac: Option<&str>,
) -> Result<serde_json::Value, ApiError> {
    let environment_id =
        crate::services::media_service::sandbox_environment(ctx, sandbox_name).await?;
    let expected = sandbox_mac(ctx, environment_id, sandbox_name)
        .await
        .ok_or_else(|| {
            ApiError::unavailable(
                ErrorCode::INTERNAL,
                "The accounting mac cannot be derived: the secret master key or the sandbox is missing.",
            )
        })?;
    if !mac_matches(&expected, mac.unwrap_or_default()) {
        return Err(ApiError::unauthenticated(
            "The sandbox mac does not match this sandbox.",
        ));
    }

    let mut bases: Vec<String> = Vec::new();
    // Every provider profile of the environment: the gateway a coding agent is
    // pointed at and the model servers of this deployment. A profile that is only
    // pending adds a host that answers nothing, which is harmless; a missing one
    // would be a refusal the operator did not ask for.
    if let Ok(mut scope) = crate::store::TenantScope::begin(&ctx.pool, environment_id).await {
        if let Ok(profiles) = crate::store::postgres::providers::list(&mut scope).await {
            for profile in profiles {
                if let Some(origin) = origin_of(&profile.endpoint) {
                    bases.push(origin);
                }
            }
        }
        if let Err(error) = scope.commit().await {
            tracing::warn!(sandbox = %sandbox_name, reason = %error, "the profile list could not be committed");
        }
    }
    match crate::services::model_grant_service::routes_for_accounting(ctx, sandbox_name).await {
        Ok(routes) => {
            if let Some(models) = routes.get("models").and_then(|value| value.as_array()) {
                for model in models {
                    if let Some(base) = model.get("upstream_base").and_then(|value| value.as_str())
                    {
                        if let Some(origin) = origin_of(base) {
                            bases.push(origin);
                        }
                    }
                }
            }
        }
        Err(error) => {
            // The gateway is still worth answering with: a grant read that failed
            // must not shut a working `/u/` path. The empty half of the list is
            // visible to the proxy as "nothing granted", never as "anything".
            tracing::warn!(sandbox = %sandbox_name, reason = %error.message, "the grant list could not be read");
        }
    }
    bases.sort_unstable();
    bases.dedup();
    Ok(serde_json::json!({ "sandbox": sandbox_name, "upstreams": bases }))
}

/// Whether a presented mac is the expected one, compared without an early exit.
fn mac_matches(expected: &str, presented: &str) -> bool {
    use sha2::{Digest, Sha256};
    use subtle::ConstantTimeEq;

    let presented = presented.trim();
    if presented.is_empty() {
        return false;
    }
    let expected_hash = Sha256::digest(expected.as_bytes());
    let presented_hash = Sha256::digest(presented.as_bytes());
    expected_hash.ct_eq(&presented_hash).unwrap_u8() == 1
}

/// The scheme, host and port of a URL, with the port always named.
///
/// A destination is matched on exactly this triple, so both sides have to agree on
/// the spelling: lowercase scheme and host, no userinfo, no path, and the default
/// port written out (`https://x` is `https://x:443`). `None` for anything that is
/// not http(s), because nothing else can be relayed.
fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port))
            if !host.is_empty() && !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) =>
        {
            (host.to_string(), Some(port.to_string()))
        }
        _ => (authority.to_string(), None),
    };
    if host.is_empty() {
        return None;
    }
    let port = port.unwrap_or_else(|| {
        if scheme == "https" {
            "443".into()
        } else {
            "80".into()
        }
    });
    if !port.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(format!("{scheme}://{}:{port}", host.to_ascii_lowercase()))
}

/// Report one refused relay as a `network` deny event, channel `accounting`.
///
/// A refusal an operator cannot see is a refusal nobody can answer: the event goes
/// through the same ingest as every other denial, so it reaches `GET /alerts` with
/// the sandbox, the destination and the reason. A name that no sandbox has cannot
/// be attributed and is therefore not stored — the proxy logs that case itself.
pub async fn record_refusal(
    ctx: &ServiceContext,
    sandbox_name: &str,
    host: &str,
    port: Option<i32>,
    protocol: &str,
) -> Result<(), ApiError> {
    use crate::domain::telemetry::{Decision, Direction, NetworkEvent, TelemetryEvent};

    let environment_id =
        match crate::services::media_service::sandbox_environment(ctx, sandbox_name).await {
            Ok(id) => id,
            Err(error) => return Err(error),
        };
    let Some(sandbox) = sandbox_by_name(ctx, environment_id, sandbox_name).await else {
        return Ok(());
    };
    let event = TelemetryEvent::Network(NetworkEvent {
        id: Uuid::new_v4(),
        environment_id,
        sandbox_id: Some(sandbox.id),
        gateway_id: None,
        ts: chrono::Utc::now(),
        direction: Direction::Outbound,
        protocol: protocol.to_string(),
        source: sandbox_name.to_string(),
        destination: host.to_string(),
        port,
        binary: None,
        decision: Decision::Deny,
        rule_id: None,
        rule_name: Some("accounting.upstream_not_allowed".to_string()),
        latency_ms: None,
        correlation_id: None,
        enforcement: Some("enforced".to_string()),
        channel: Some("accounting".to_string()),
        sni: None,
        listener: Some("accounting".to_string()),
        app_protocol: None,
    });
    crate::services::telemetry_service::ingest(ctx, event).await?;
    Ok(())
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
        let path = std::env::temp_dir().join(format!("nestbox-b01-{}-{name}", std::process::id()));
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
        let launcher = launcher_with_origin_for(&proxy_env(), Some(origin), None);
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
        let plain = launcher_with_origin_for(&proxy_env(), None, None);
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
            &launcher_with_origin_for(
                &proxy_env(),
                Some("http://host.openshell.internal:18099"),
                None
            ),
            "launcher-docker"
        ));
        assert!(parses(AGENTCTL, "agentctl"));
        assert!(parses(INSTALL, "install"));
        assert!(parses(WRITE_MODE, "write-mode"));
        assert!(parses(&render_env_sh(&proxy_env()), "env.sh"));
    }

    #[test]
    fn the_launcher_adds_the_mac_to_a_base_url_written_before_it_existed() {
        let block = mac_rewrite_for("sbx-01", "0123456789abcdef");
        assert!(block.contains("/s/sbx-01.0123456789abcdef/"));
        assert!(
            mac_rewrite_for("sbx-01", "not-a-mac").is_empty(),
            "a malformed mac writes nothing"
        );
        assert!(
            mac_rewrite_for("sbx/../etc", "0123456789abcdef").is_empty(),
            "a name that is not a name writes nothing"
        );

        // Run the block the way the launcher does: one gateway base and one that
        // already carries the proof.
        let script = format!(
            "ANTHROPIC_BASE_URL='http://accounting-proxy:8099/s/sbx-01/u/http/gw'\n\
             OPENAI_BASE_URL='http://accounting-proxy:8099/s/sbx-01.0123456789abcdef/r/v1'\n\
             export ANTHROPIC_BASE_URL OPENAI_BASE_URL\n{block}\n\
             printf '%s\\n%s\\n' \"$ANTHROPIC_BASE_URL\" \"$OPENAI_BASE_URL\""
        );
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .output()
            .expect("sh runs");
        let printed = String::from_utf8_lossy(&output.stdout);
        let mut lines = printed.lines();
        assert_eq!(
            lines.next(),
            Some("http://accounting-proxy:8099/s/sbx-01.0123456789abcdef/u/http/gw"),
            "the plain form gains the mac"
        );
        assert_eq!(
            lines.next(),
            Some("http://accounting-proxy:8099/s/sbx-01.0123456789abcdef/r/v1"),
            "a base that already carries it is left alone"
        );
    }

    #[test]
    fn the_agentctl_reports_and_restarts_by_pid_file() {
        assert!(AGENTCTL.contains("/tmp/nestbox-agents"));
        assert!(AGENTCTL.contains("kill -TERM"));
    }

    #[test]
    fn the_mac_of_one_sandbox_id_is_stable_and_never_another_ones() {
        let key = [7u8; 32];
        let sandbox = Uuid::parse_str("11111111-1111-1111-1111-111111111111").expect("uuid");
        let other = Uuid::parse_str("22222222-2222-2222-2222-222222222222").expect("uuid");
        let first = mac_of(&key, sandbox);
        assert_eq!(
            first,
            mac_of(&key, sandbox),
            "the same sandbox, the same mac"
        );
        assert_eq!(first.len(), 16);
        assert!(
            first
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_ne!(first, mac_of(&key, other), "another sandbox, another mac");
        assert_ne!(
            first,
            mac_of(&[8u8; 32], sandbox),
            "another key, another mac"
        );
    }

    #[test]
    fn a_mac_is_compared_as_a_whole_and_an_empty_one_never_matches() {
        let expected = mac_of(&[7u8; 32], Uuid::nil());
        assert!(mac_matches(&expected, &expected));
        assert!(
            mac_matches(&expected, &format!(" {expected} ")),
            "the path may carry padding"
        );
        assert!(!mac_matches(&expected, ""));
        assert!(!mac_matches(&expected, &expected[..15]));
        let mut last = expected.clone();
        last.pop();
        assert!(!mac_matches(&expected, &format!("{last}0")));
    }

    #[test]
    fn a_destination_names_its_scheme_host_and_port() {
        assert_eq!(
            origin_of("http://10.90.92.30:20128/v1").as_deref(),
            Some("http://10.90.92.30:20128")
        );
        assert_eq!(
            origin_of("https://api.example.com/v1/").as_deref(),
            Some("https://api.example.com:443")
        );
        assert_eq!(
            origin_of("http://Example.COM:8080").as_deref(),
            Some("http://example.com:8080")
        );
        assert_eq!(
            origin_of("https://example.com?").as_deref(),
            Some("https://example.com:443")
        );
        assert_eq!(origin_of("ftp://example.com").as_deref(), None);
        assert_eq!(origin_of("example.com").as_deref(), None);
        assert_eq!(origin_of("http://").as_deref(), None);
    }
}
