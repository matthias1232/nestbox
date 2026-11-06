//! Who is signed in where: the login of each running sandbox, and who is connected.
//!
//! One read for the whole overview. Each running sandbox is asked, in parallel and with
//! a short limit, what its agent is signed in with: the agent's own status command
//! (`claude auth status`, `codex login status`, `opencode auth list`) with the
//! launcher's configuration directory and without a gateway key, and only when no such
//! command can answer, the files it would have written. A gateway key counts only where
//! the launcher hands it to the agent: a sandbox switched to subscription keeps the key
//! in its container environment (ADR 0053). A sandbox that does not answer is reported
//! as unknown rather than slowing the page. Open SSH and terminal sessions come from
//! the session audit.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{ServiceContext, require};
use crate::domain::agent_auth::{self, AgentKind};
use crate::domain::auth::{Permission, Principal};
use crate::domain::login::{self, Account, LoginState, Probe};
use crate::error::{ApiError, ErrorCode, StoreError};
use crate::store::TenantScope;
use crate::store::postgres::agent_auth::{self as agent_auth_store, AgentAuthRow};

/// How long the sandbox may take for the whole probe, and how long the runner gives it.
///
/// The probe asks up to three CLIs, each with its own five-second limit, so the worst
/// case that still produces an answer is about fifteen seconds. Only a sandbox with
/// every agent installed reaches that; the usual answer is one command in a second.
const PROBE_SECONDS: u32 = 20;

/// What runs inside the sandbox. python3 is in the agent images; its absence is an
/// "unknown", not a failure.
///
/// The probe does not decide whether a login holds: it reports the agents' own answers
/// and the facts of their files, and [`apply_decisions`] decides here, in Rust, where a
/// unit test can prove it. That split is what stops a leftover credentials file from
/// being read as a login.
const PROBE: &str = r#"python3 - <<'PY'
import json, os, subprocess
home = os.path.expanduser("~")
state = home + "/.agent-state"
# The keys the launcher strips in subscription mode (ADR 0055). The sign-in question
# is asked without them, so a gateway key cannot pass for the user's own login.
gateway = ("ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY", "ANTHROPIC_BASE_URL",
           "ANTHROPIC_MODEL", "ANTHROPIC_SMALL_FAST_MODEL",
           "OPENAI_API_KEY", "OPENAI_BASE_URL", "OPENAI_API_BASE", "OPENAI_MODEL")
persistent = os.path.isdir(state)
def setting(name, fallback):
    return os.environ.get(name) or fallback
# The same directories the launcher exports (ADR 0055), so the probe reads the files
# the agent reads, not a second copy from before .agent-state existed.
claude_dir = setting("CLAUDE_CONFIG_DIR", state + "/claude" if persistent else home + "/.claude")
codex_dir = setting("CODEX_HOME", state + "/codex" if persistent else home + "/.codex")
data_dir = setting("XDG_DATA_HOME", state + "/xdg-data" if persistent else home + "/.local/share")
def load(path):
    try:
        with open(path) as handle:
            return json.load(handle)
    except Exception:
        return None
files = {}
oauth = load(claude_dir + "/.credentials.json")
oauth = oauth.get("claudeAiOauth") if isinstance(oauth, dict) else None
if isinstance(oauth, dict):
    profile = load(claude_dir + "/.claude.json")
    who = profile.get("oauthAccount") if isinstance(profile, dict) else None
    expiry = oauth.get("expiresAt")
    files["claude"] = {"refresh": bool(oauth.get("refreshToken")),
                       "expires_at_ms": int(expiry) if isinstance(expiry, (int, float)) else None,
                       "email": who.get("emailAddress") if isinstance(who, dict) else None}
codex = load(codex_dir + "/auth.json")
if isinstance(codex, dict):
    tokens = codex.get("tokens") if isinstance(codex.get("tokens"), dict) else {}
    files["codex"] = {"refresh": bool(tokens.get("refresh_token") or codex.get("OPENAI_API_KEY"))}
opencode = load(data_dir + "/opencode/auth.json")
if isinstance(opencode, dict):
    providers = []
    for name, value in opencode.items():
        if isinstance(value, dict) and (value.get("refresh") or value.get("access") or value.get("key")):
            providers.append(name)
    files["opencode"] = {"providers": providers}
launcher = home + "/.nestbox/bin"
def binary(agent, env):
    for directory in env.get("PATH", "").split(":"):
        if not directory or os.path.abspath(directory) == launcher:
            continue
        candidate = os.path.join(directory, agent)
        if os.path.isfile(candidate) and os.access(candidate, os.X_OK):
            return candidate
    return None
def ask(agent, arguments, extra):
    env = {key: value for key, value in os.environ.items() if key not in gateway}
    env.update(extra)
    real = binary(agent, env)
    if real is None:
        return {"ok": False, "status": None, "output": "not installed"}
    try:
        done = subprocess.run([real] + arguments, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, cwd=home, timeout=5, env=env)
        return {"ok": True, "status": done.returncode,
                "output": done.stdout.decode("utf-8", "replace")[-1600:]}
    except subprocess.TimeoutExpired:
        return {"ok": False, "status": None, "output": "no answer within 5 s"}
    except Exception as error:
        return {"ok": False, "status": None, "output": "could not run: " + str(error)[:160]}
cli = {"claude": ask("claude", ["auth", "status"], {"CLAUDE_CONFIG_DIR": claude_dir}),
       "codex": ask("codex", ["login", "status"], {"CODEX_HOME": codex_dir}),
       "opencode": ask("opencode", ["auth", "list"], {"XDG_DATA_HOME": data_dir})}
def agent_mode(agent):
    try:
        with open(home + "/.nestbox/mode/" + agent) as handle:
            return handle.read().strip()
    except Exception:
        return ""
# A key the launcher strips for its agent does not sign that agent in: the container
# environment keeps it after a switch to subscription (ADR 0053). The field means "in
# the agent's environment", which is the one the launcher hands it.
keyed = ((os.environ.get("ANTHROPIC_AUTH_TOKEN") and agent_mode("claude") != "subscription")
         or (os.environ.get("OPENAI_API_KEY") and agent_mode("opencode") != "subscription"))
print(json.dumps({"gateway_key": bool(keyed), "accounts": {}, "cli": cli, "files": files}))
PY"#;

/// One agent's answer to its own status question, as the probe took it down.
#[derive(Debug, Clone, Default, Deserialize)]
struct CliAnswer {
    /// Whether the command ran at all: installed, finished, inside its limit.
    #[serde(default)]
    ok: bool,
    /// stdout and stderr together, cut to the last 1600 bytes by the probe.
    #[serde(default)]
    output: String,
}

/// What the probe read from one agent's stored login, for the fallback when no
/// status command can answer.
#[derive(Debug, Clone, Default, Deserialize)]
struct FileAnswer {
    /// A refresh token (Claude, Codex) or a stored key (OpenCode) is present.
    #[serde(default)]
    refresh: bool,
    /// The stored expiry in Unix milliseconds, when the file names one.
    #[serde(default)]
    expires_at_ms: Option<i64>,
    /// The address the account is known by, when a profile file names one.
    #[serde(default)]
    email: Option<String>,
    /// The providers OpenCode holds a credential for.
    #[serde(default)]
    providers: Vec<String>,
}

/// The probe's evidence beyond [`Probe`]: the CLIs' answers and the files'.
///
/// The probe prints these as siblings of the probe fields, which [`Probe`] ignores;
/// reading the same line twice keeps the domain type unchanged.
#[derive(Debug, Clone, Default, Deserialize)]
struct ProbeFacts {
    /// One answer per agent that the probe managed to ask, keyed by agent name.
    #[serde(default)]
    cli: BTreeMap<String, CliAnswer>,
    /// What each agent's stored login looked like, keyed by agent name.
    #[serde(default)]
    files: BTreeMap<String, FileAnswer>,
}

/// What the evidence says about one agent's login.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Decided {
    /// True only when the evidence says the agent can reach its model provider.
    signed_in: bool,
    /// What the user would recognise the login by; "signed in" when it names none.
    label: String,
}

/// Decide one agent's login, preferring the agent's own status command.
///
/// The file is consulted only when no command answered usefully, and then only a
/// refreshable or unexpired login counts. A lone `accessToken` is exactly what the
/// stale fixture in `claude-01` held; reading it as a login is what made the console
/// claim a sign-in the agent did not have (R2-F6).
fn decide(agent: AgentKind, facts: &ProbeFacts, now_ms: i64) -> Decided {
    let answered = facts
        .cli
        .get(agent.as_str())
        .and_then(|answer| match agent {
            AgentKind::Claude => claude_answer(answer),
            AgentKind::Codex => codex_answer(answer),
            AgentKind::Opencode => opencode_answer(answer),
        });
    let file = facts.files.get(agent.as_str());
    Decided {
        signed_in: answered.unwrap_or_else(|| file_login(agent, file, now_ms)),
        label: login_label(agent, file),
    }
}

/// Replace the probe's claims about logins with what the commands and files support.
fn apply_decisions(probe: &mut Probe, facts: &ProbeFacts, now_ms: i64) {
    probe.accounts.clear();
    for agent in AgentKind::ALL {
        let decided = decide(agent, facts, now_ms);
        if decided.signed_in {
            probe
                .accounts
                .insert(agent.as_str().to_string(), decided.label);
        }
    }
    probe.account = account_of(facts, &probe.accounts, now_ms);
}

/// The own account the overview names: the first switchable agent with a login.
///
/// Claude contributes its address and its expiry; the others only name their
/// provider, because their files carry no address the console could show.
fn account_of(
    facts: &ProbeFacts,
    signed: &BTreeMap<String, String>,
    now_ms: i64,
) -> Option<Account> {
    let agent = AgentKind::ALL
        .into_iter()
        .find(|agent| signed.contains_key(agent.as_str()))?;
    let file = facts.files.get(agent.as_str());
    Some(Account {
        provider: agent.as_str().to_string(),
        email: file.and_then(|file| file.email.clone()),
        expires_at_ms: future_expiry(file, now_ms),
    })
}

/// The expiry to report: only one still ahead, so a working login is never called
/// expired because an access token needs a refresh.
fn future_expiry(file: Option<&FileAnswer>, now_ms: i64) -> Option<i64> {
    file.and_then(|file| file.expires_at_ms)
        .filter(|at| *at > now_ms)
}

/// Whether a stored file is a usable login on its own.
fn file_login(agent: AgentKind, file: Option<&FileAnswer>, now_ms: i64) -> bool {
    let Some(file) = file else {
        return false;
    };
    match agent {
        AgentKind::Claude => file.refresh || file.expires_at_ms.is_some_and(|at| at > now_ms),
        AgentKind::Codex => file.refresh,
        AgentKind::Opencode => !file.providers.is_empty(),
    }
}

/// What the agent's login is called in a list: an address where one is known, the
/// providers for OpenCode, "signed in" otherwise.
fn login_label(agent: AgentKind, file: Option<&FileAnswer>) -> String {
    match agent {
        AgentKind::Claude => file
            .and_then(|file| file.email.clone())
            .filter(|email| !email.is_empty())
            .unwrap_or_else(|| "signed in".to_string()),
        AgentKind::Opencode => match file {
            Some(file) if !file.providers.is_empty() => {
                format!("providers: {}", file.providers.join(","))
            }
            _ => "signed in".to_string(),
        },
        AgentKind::Codex => "signed in".to_string(),
    }
}

/// `claude auth status`: JSON with a boolean `loggedIn`, or words in older builds.
fn claude_answer(answer: &CliAnswer) -> Option<bool> {
    if !answer.ok {
        return None;
    }
    let text = plain(&answer.output);
    if let Some(logged_in) = logged_in_field(text.trim()) {
        return Some(logged_in);
    }
    // stderr is merged into the answer, and Claude Code writes token-refresh notices
    // there, so the JSON may not be the whole text; it is still on its own line.
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('{') {
            if let Some(logged_in) = logged_in_field(line) {
                return Some(logged_in);
            }
        }
    }
    words_only(&text)
}

/// The `loggedIn` field of one JSON object, when it is an object and names it.
fn logged_in_field(text: &str) -> Option<bool> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()?
        .get("loggedIn")
        .and_then(|value| value.as_bool())
}

/// `codex login status`: "Not logged in" or "Logged in using …".
fn codex_answer(answer: &CliAnswer) -> Option<bool> {
    if !answer.ok {
        return None;
    }
    words_only(&plain(&answer.output))
}

/// `opencode auth list`: names its credentials file and then how many it holds.
fn opencode_answer(answer: &CliAnswer) -> Option<bool> {
    if !answer.ok {
        return None;
    }
    let text = plain(&answer.output);
    if let Some(count) = credential_count(&text) {
        return Some(count > 0);
    }
    let lower = text.to_lowercase();
    if lower.contains("no stored credentials") || lower.contains("no credentials") {
        return Some(false);
    }
    None
}

/// The two wordings both CLIs use, taken as they are: a status line, not a guess at
/// an exit code that a token-refresh warning can also set.
fn words_only(text: &str) -> Option<bool> {
    let lower = text.to_lowercase();
    if lower.contains("not logged in") {
        return Some(false);
    }
    if lower.contains("logged in") {
        return Some(true);
    }
    None
}

/// The number in `opencode auth list`'s "… 2 credentials" line, when it prints one.
fn credential_count(text: &str) -> Option<usize> {
    let tokens: Vec<String> = text
        .split_whitespace()
        .map(|token| {
            token
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_string()
        })
        .collect();
    tokens.windows(2).find_map(|pair| {
        let word = pair[1].as_str();
        if word != "credentials" && word != "credential" {
            return None;
        }
        pair[0].parse::<usize>().ok()
    })
}

/// Strip ANSI colour so a styled terminal answer reads as words.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(character) = chars.next() {
        if character != '\u{1b}' {
            out.push(character);
            continue;
        }
        match chars.next() {
            Some('[') => {
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(_) => {}
            None => break,
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SandboxLogin {
    pub sandbox_id: Uuid,
    pub sandbox_name: String,
    pub pack_key: String,
    pub login: LoginState,
    /// The switchable agents of the sandbox, each with the chosen sign-in mode
    /// and whether an own login was found: `{"agent", "mode", "signed_in"}`.
    /// `signed_in` is `null` when the sandbox did not answer the probe.
    pub agents: Vec<serde_json::Value>,
    /// The supervisor is connected to the gateway, so the sandbox is mediated by OpenShell.
    pub openshell_connected: bool,
    pub ssh_sessions: i64,
    pub terminal_sessions: i64,
}

/// The switchable agents of one sandbox, for the overview: which agents it has,
/// the stored modes and the old create-time login that decides the default.
struct SandboxAgents {
    agents: Vec<AgentKind>,
    rows: Vec<AgentAuthRow>,
    login: Option<String>,
}

impl SandboxAgents {
    /// One item per switchable agent: the mode it uses and whether the probe
    /// found a login of the user's own (`null` when the probe did not run).
    fn items(&self, probe: Option<&Probe>) -> Vec<serde_json::Value> {
        let default = agent_auth::default_mode(self.login.as_deref());
        let mut out = Vec::new();
        for agent in AgentKind::ALL {
            if !self.agents.contains(&agent) {
                continue;
            }
            let mode = self
                .rows
                .iter()
                .find(|row| row.agent == agent)
                .map_or(default, |row| row.mode);
            let signed_in = match probe {
                Some(probe) => serde_json::Value::Bool(probe.accounts.contains_key(agent.as_str())),
                None => serde_json::Value::Null,
            };
            out.push(serde_json::json!({
                "agent": agent.as_str(),
                "mode": mode.as_str(),
                "signed_in": signed_in,
            }));
        }
        out
    }
}

/// The login overview: one row per running sandbox, with the login state of its
/// agent and now also the chosen mode of every switchable agent.
pub async fn overview(
    ctx: &ServiceContext,
    principal: &Principal,
) -> Result<Vec<SandboxLogin>, ApiError> {
    require(principal, Permission::SandboxRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let db = |error: sqlx::Error| ApiError::from(StoreError::Database(error));
    let rows: Vec<(Uuid, String, String, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT s.id, s.name, s.pack_key, v.status, s.spec->>'login'
           FROM sandboxes s LEFT JOIN supervisors v ON v.id = s.supervisor_id
          WHERE s.status = 'running' ORDER BY s.name",
    )
    .fetch_all(scope.connection())
    .await
    .map_err(db)?;
    let sessions: Vec<(Uuid, String, i64)> = sqlx::query_as(
        "SELECT sandbox_id, kind, count(*) FROM sandbox_sessions WHERE closed_at IS NULL GROUP BY sandbox_id, kind",
    )
    .fetch_all(scope.connection())
    .await
    .map_err(db)?;
    let gateway_reachable: bool = sqlx::query_scalar(
        "SELECT COALESCE(bool_or(status = 'reachable'), false) FROM provider_profiles WHERE kind = 'omniroute'",
    )
    .fetch_one(scope.connection())
    .await
    .map_err(db)?;
    let mut agents = Vec::with_capacity(rows.len());
    for (id, _, pack_key, _, login) in &rows {
        agents.push(agents_of(&mut scope, *id, pack_key, login.clone()).await?);
    }
    scope.commit().await.map_err(ApiError::from)?;

    let now_ms = chrono::Utc::now().timestamp_millis();
    let probes = rows
        .iter()
        .map(|(_, name, ..)| async move { probe_once(ctx, name).await.ok() });
    let probed = futures::future::join_all(probes).await;

    let count = |id: Uuid, kind: &str| {
        sessions
            .iter()
            .find(|(sandbox, k, _)| *sandbox == id && k == kind)
            .map_or(0, |(_, _, n)| *n)
    };
    Ok(rows
        .into_iter()
        .zip(probed)
        .zip(agents)
        .map(
            |(((id, name, pack_key, supervisor_status, _), probe), agents)| SandboxLogin {
                sandbox_id: id,
                sandbox_name: name,
                pack_key,
                login: login::assess(probe.as_ref(), now_ms, gateway_reachable),
                agents: agents.items(probe.as_ref()),
                openshell_connected: supervisor_status.as_deref() == Some("running"),
                ssh_sessions: count(id, "ssh"),
                terminal_sessions: count(id, "terminal"),
            },
        )
        .collect())
}

/// The switchable agents of one sandbox: the agents its pack can sign in, plus
/// those of the packs its recipes were made from, and the stored modes.
async fn agents_of(
    scope: &mut TenantScope<'_>,
    sandbox_id: Uuid,
    pack_key: &str,
    login: Option<String>,
) -> Result<SandboxAgents, ApiError> {
    let mut list = agent_auth_store::pack_agents(scope, pack_key)
        .await
        .map_err(ApiError::from)?;
    let recipes = agent_auth_store::sandbox_agent_packs(scope, sandbox_id)
        .await
        .map_err(ApiError::from)?;
    for pack in recipes {
        for agent in agent_auth_store::pack_agents(scope, &pack)
            .await
            .map_err(ApiError::from)?
        {
            if !list.contains(&agent) {
                list.push(agent);
            }
        }
    }
    let rows = agent_auth_store::list(scope, sandbox_id)
        .await
        .map_err(ApiError::from)?;
    Ok(SandboxAgents {
        agents: list,
        rows,
        login,
    })
}

/// Ask one sandbox what its agents are signed in with. `Err` means the probe
/// could not run at all (no container, no python3, no answer in time).
async fn probe_once(ctx: &ServiceContext, sandbox_name: &str) -> Result<Probe, ApiError> {
    let command = vec!["sh".to_string(), "-c".to_string(), PROBE.to_string()];
    let answer = tokio::time::timeout(
        Duration::from_secs(u64::from(PROBE_SECONDS) + 2),
        ctx.runtime.exec(sandbox_name, &command, PROBE_SECONDS),
    )
    .await;
    match answer {
        Ok(Ok(result)) if result.exit_code == Some(0) => {
            let now_ms = chrono::Utc::now().timestamp_millis();
            let parsed = result.output.lines().rev().find_map(|line| {
                let trimmed = line.trim();
                let mut probe: Probe = serde_json::from_str(trimmed).ok()?;
                // The same line again, for the fields `Probe` has no room for.
                let facts: ProbeFacts = serde_json::from_str(trimmed).unwrap_or_default();
                apply_decisions(&mut probe, &facts, now_ms);
                Some(probe)
            });
            parsed.ok_or_else(|| {
                ApiError::unavailable(
                    ErrorCode::NODE_RUNTIME_UNAVAILABLE,
                    "The sandbox answered the login probe with no readable result.",
                )
                .with_internal(result.output.clone())
            })
        }
        Ok(Ok(result)) => Err(ApiError::unavailable(
            ErrorCode::NODE_RUNTIME_UNAVAILABLE,
            "The sandbox could not run the login probe.",
        )
        .with_internal(format!("the probe exited with {:?}", result.exit_code))),
        Ok(Err(error)) => Err(ApiError::unavailable(
            ErrorCode::NODE_RUNTIME_UNAVAILABLE,
            "The node did not answer the login probe.",
        )
        .with_internal(error.to_string())),
        Err(_) => Err(ApiError::unavailable(
            ErrorCode::NODE_RUNTIME_UNAVAILABLE,
            "The sandbox did not answer the login probe in time.",
        )),
    }
}

/// The account label of each switchable agent inside one sandbox, when there is
/// a login of the user's own; `None` means no own login was found.
///
/// The map always has the keys `claude`, `codex` and `opencode`, so a caller can
/// tell "no own login" from "an agent this build does not know".
pub async fn agent_accounts(
    ctx: &ServiceContext,
    sandbox_name: &str,
) -> Result<BTreeMap<String, Option<String>>, ApiError> {
    let probe = probe_once(ctx, sandbox_name).await?;
    let mut out = BTreeMap::new();
    for agent in AgentKind::ALL {
        out.insert(
            agent.as_str().to_string(),
            probe.accounts.get(agent.as_str()).cloned(),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One answer as the probe would hand it over.
    fn answer(output: &str) -> CliAnswer {
        CliAnswer {
            ok: true,
            output: output.to_string(),
        }
    }

    #[test]
    fn the_claude_status_answer_says_whether_the_login_holds() {
        // The JSON of `claude auth status`, as the CLI prints it without a TTY.
        let signed_in =
            r#"{"loggedIn": true, "authMethod": "claude.ai", "subscriptionType": "max"}"#;
        let signed_out = r#"{"loggedIn": false, "authMethod": "none"}"#;
        assert_eq!(claude_answer(&answer(signed_in)), Some(true));
        assert_eq!(claude_answer(&answer(signed_out)), Some(false));
        // stderr is merged into the answer; a token-refresh notice comes first.
        let with_notice = format!("Warning: token refresh deferred\n{signed_out}\n");
        assert_eq!(claude_answer(&answer(&with_notice)), Some(false));
        // Older builds print words; the words are the answer, not the exit code.
        assert_eq!(
            claude_answer(&answer("You are not logged in.")),
            Some(false)
        );
        assert_eq!(claude_answer(&answer("")), None);
        assert_eq!(claude_answer(&answer("not installed")), None);
    }

    #[test]
    fn the_codex_status_answer_is_its_status_line() {
        assert_eq!(codex_answer(&answer("Not logged in\n")), Some(false));
        assert_eq!(
            codex_answer(&answer("Logged in using ChatGPT\n")),
            Some(true)
        );
        assert_eq!(
            codex_answer(&answer("Logged in using an API key - sk-ab…\n")),
            Some(true)
        );
        assert_eq!(codex_answer(&answer("")), None);
    }

    #[test]
    fn the_opencode_list_answer_counts_its_credentials() {
        let empty =
            "Credentials /home/nestbox/.local/share/opencode/auth.json\n\n  — 0 credentials\n";
        let one = "Credentials /home/nestbox/.local/share/opencode/auth.json\n\n  • Anthropic oauth\n\n  — 1 credentials\n";
        assert_eq!(opencode_answer(&answer(empty)), Some(false));
        assert_eq!(opencode_answer(&answer(one)), Some(true));
        // A styled answer must read the same as a plain one.
        assert_eq!(
            opencode_answer(&answer("\u{1b}[90m2 credentials\u{1b}[0m")),
            Some(true)
        );
        assert_eq!(
            opencode_answer(&answer("No stored credentials found")),
            Some(false)
        );
        assert_eq!(opencode_answer(&answer("")), None);
    }

    #[test]
    fn a_credentials_file_without_a_usable_login_is_not_signed_in() {
        // The fixture measured in `claude-01`: an access token and nothing else.
        let stale = FileAnswer {
            refresh: false,
            expires_at_ms: None,
            ..FileAnswer::default()
        };
        let now = 1_000_000;
        assert!(!file_login(AgentKind::Claude, Some(&stale), now));
        assert!(file_login(
            AgentKind::Claude,
            Some(&FileAnswer {
                refresh: true,
                ..FileAnswer::default()
            }),
            now
        ));
        assert!(file_login(
            AgentKind::Claude,
            Some(&FileAnswer {
                expires_at_ms: Some(now + 1),
                ..FileAnswer::default()
            }),
            now
        ));
        assert!(!file_login(
            AgentKind::Claude,
            Some(&FileAnswer {
                expires_at_ms: Some(now),
                ..FileAnswer::default()
            }),
            now
        ));
        assert!(!file_login(AgentKind::Claude, None, now));
    }

    #[test]
    fn the_command_answer_wins_over_a_file_that_looks_signed_in() {
        let facts = ProbeFacts {
            cli: BTreeMap::from([(
                "claude".to_string(),
                answer(r#"{"loggedIn": false, "authMethod": "none"}"#),
            )]),
            files: BTreeMap::from([(
                "claude".to_string(),
                FileAnswer {
                    refresh: true,
                    email: Some("me@example.test".to_string()),
                    ..FileAnswer::default()
                },
            )]),
        };
        let mut probe = Probe::default();
        apply_decisions(&mut probe, &facts, 2_000);
        assert!(!probe.accounts.contains_key("claude"));
        assert!(probe.account.is_none());
    }

    #[test]
    fn a_signed_in_agent_is_named_by_what_it_knows_and_an_expiry_is_reported_only_ahead() {
        let facts = ProbeFacts {
            cli: BTreeMap::from([(
                "claude".to_string(),
                answer(r#"{"loggedIn": true, "authMethod": "claude.ai"}"#),
            )]),
            files: BTreeMap::from([
                (
                    "claude".to_string(),
                    FileAnswer {
                        refresh: true,
                        expires_at_ms: Some(1_800_000),
                        email: Some("me@example.test".to_string()),
                        providers: Vec::new(),
                    },
                ),
                (
                    "opencode".to_string(),
                    FileAnswer {
                        providers: vec!["anthropic".to_string(), "openai".to_string()],
                        ..FileAnswer::default()
                    },
                ),
            ]),
        };
        let mut probe = Probe::default();
        apply_decisions(&mut probe, &facts, 1_000_000);
        assert_eq!(
            probe.accounts.get("claude").map(String::as_str),
            Some("me@example.test")
        );
        assert_eq!(
            probe.accounts.get("opencode").map(String::as_str),
            Some("providers: anthropic,openai")
        );
        assert!(!probe.accounts.contains_key("codex"));
        let account = probe.account.as_ref().expect("claude holds the login");
        assert_eq!(account.provider, "claude");
        assert_eq!(account.expires_at_ms, Some(1_800_000));

        // A passed expiry is not shown, so a refreshable login is not called expired.
        apply_decisions(&mut probe, &facts, 2_000_000);
        assert_eq!(
            probe.account.and_then(|account| account.expires_at_ms),
            None
        );
    }

    #[test]
    fn the_probe_asks_each_agent_its_own_status_command_without_a_gateway_key() {
        assert!(PROBE.contains(r#"ask("claude", ["auth", "status"]"#));
        assert!(PROBE.contains(r#"ask("codex", ["login", "status"]"#));
        assert!(PROBE.contains(r#"ask("opencode", ["auth", "list"]"#));
        assert!(PROBE.contains("if key not in gateway"));
        assert!(PROBE.contains("CLAUDE_CONFIG_DIR"));
        assert!(PROBE.contains("CODEX_HOME"));
        assert!(PROBE.contains("XDG_DATA_HOME"));
        // The key counts only in the mode whose launcher hands it over.
        assert!(PROBE.contains(".nestbox/mode/"));
    }
}
