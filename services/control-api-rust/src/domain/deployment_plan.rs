//! A deployment plan: what would be created, in what order, before anything is.
//!
//! The plan is pure data and pure validation. The service resolves images, tools
//! and ports; this module turns those resolved values into an ordered list and
//! refuses a plan that cannot run. It writes nothing and calls nothing, so a
//! plan request leaves the database and the runtime exactly as they were.
//!
//! The data shapes here are the contract between the console, `POST
//! /deployments/plan`, and the job that executes the plan (ADR 0071).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// What a sandbox in a plan does: the gateway others go through, or an agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanRole {
    /// The sandbox an agent's traffic goes through. At most one per plan.
    Gateway,
    /// A workload. Created after the gateway is healthy.
    Agent,
}

impl PlanRole {
    /// The database and wire representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gateway => "gateway",
            Self::Agent => "agent",
        }
    }

    /// Parse a role from a request body.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "gateway" => Self::Gateway,
            "agent" => Self::Agent,
            _ => return None,
        })
    }
}

/// One published port in a plan.
///
/// `host` is `None` when the plan leaves the node's pool to assign the published
/// port at create. A fixed host port is what a plan can clash over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PlanPort {
    /// The port inside the sandbox.
    pub container: i32,
    /// The port on the node, when the plan fixes one.
    #[serde(default)]
    pub host: Option<i32>,
    /// `tcp` or `udp`; `tcp` unless the request says otherwise.
    #[serde(default = "default_protocol")]
    pub protocol: String,
    /// A short name for the console, such as `gateway` or `web`.
    #[serde(default)]
    pub label: Option<String>,
}

/// The protocol a port gets when the request does not name one.
fn default_protocol() -> String {
    "tcp".into()
}

/// A binding from one sandbox to another.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PlanBinding {
    /// The sandbox whose configuration is written.
    pub from: String,
    /// The sandbox it points at.
    pub to: String,
    /// What kind of binding this is, such as `gateway` or `env`.
    #[serde(default)]
    pub kind: String,
    /// The environment slot the value goes into.
    #[serde(default)]
    pub env: Option<String>,
    /// The value, when the plan knows it. Never a secret.
    #[serde(default)]
    pub value: Option<String>,
}

/// The create parameters a plan carries so the job can create without re-reading
/// the request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PlanSpec {
    /// The memory limit in Docker's format, for example `2Gi`.
    pub memory_limit: String,
    /// CPU cores.
    pub cpu_limit: f64,
    /// Process limit.
    pub pids_limit: i64,
    /// GPUs to hand to the container.
    pub gpu_count: u32,
    /// The node, by name; `None` leaves placement to the create.
    pub node: Option<String>,
    /// `gateway` or `own_account`.
    pub login: String,
    /// The policy module's egress mode.
    pub egress_mode: String,
}

/// One sandbox as the service resolved it, before the plan is validated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PlanSandboxInput {
    /// The runtime name.
    pub name: String,
    /// What the sandbox does in this plan.
    pub role: PlanRole,
    /// The agent pack it runs.
    pub pack_key: String,
    /// The image reference without a digest.
    pub image: String,
    /// The pin, when the service resolved one.
    pub digest: Option<String>,
    /// Tools the image is expected to carry.
    pub tools: Vec<String>,
    /// Published ports, with `host` only where the plan fixes one.
    pub ports: Vec<PlanPort>,
    /// The create parameters carried through.
    pub spec: PlanSpec,
}

/// Everything a plan is validated against.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PlanInput {
    /// The sandboxes, in request order.
    pub sandboxes: Vec<PlanSandboxInput>,
    /// The bindings, in request order.
    pub bindings: Vec<PlanBinding>,
}

/// One sandbox in a validated plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct PlannedSandbox {
    /// 1-based position in creation order. Gateways come first.
    pub order: u32,
    /// What the sandbox does.
    pub role: PlanRole,
    /// The runtime name.
    pub name: String,
    /// The agent pack.
    pub pack_key: String,
    /// The image reference without its digest.
    pub image: String,
    /// The digest the image is pinned to.
    pub digest: String,
    /// `image@digest`, the reference the runtime pulls.
    pub image_ref: String,
    /// The tools the image is expected to carry.
    pub tools: Vec<String>,
    /// The published ports.
    pub ports: Vec<PlanPort>,
    /// The bindings that leave this sandbox, in request order.
    pub bindings: Vec<PlanBinding>,
    /// The sandbox that must be healthy first, or `None`.
    pub after: Option<String>,
    /// The create parameters.
    pub spec: PlanSpec,
}

/// Why a plan was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PlanError {
    /// A stable machine name, such as `image_not_pinned` or `port_clash`.
    pub code: String,
    /// One sentence an operator can act on.
    pub message: String,
    /// The sandbox the problem belongs to, when there is one.
    pub sandbox: Option<String>,
}

/// A plan that passed validation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DeploymentPlan {
    /// Always true here; the API sets false on a refused plan.
    pub valid: bool,
    /// The problems found. Empty on a valid plan.
    pub errors: Vec<PlanError>,
    /// The sandboxes, in creation order.
    pub sandboxes: Vec<PlannedSandbox>,
}

impl DeploymentPlan {
    /// The answer for a refused plan: no sandbox is offered, every problem is.
    pub fn refused(errors: Vec<PlanError>) -> Self {
        Self {
            valid: false,
            errors,
            sandboxes: Vec::new(),
        }
    }
}

/// Validate and order a deployment plan.
///
/// Every problem is collected, not just the first, so the console can show the
/// complete list. `Ok` means every sandbox has a digest, no fixed host port is
/// claimed twice, and every binding names a sandbox in the plan — which is also
/// the guarantee that a plan request created nothing.
pub fn plan(input: &PlanInput) -> Result<DeploymentPlan, Vec<PlanError>> {
    let mut errors = Vec::new();

    if input.sandboxes.is_empty() {
        errors.push(problem(
            "empty_plan",
            "A deployment needs at least one sandbox.",
            None,
        ));
    }

    // Trimmed names are what the runtime and the bindings use.
    let named: Vec<(String, &PlanSandboxInput)> = input
        .sandboxes
        .iter()
        .map(|sandbox| (sandbox.name.trim().to_string(), sandbox))
        .collect();

    let mut seen_names = std::collections::BTreeSet::new();
    let mut gateways = 0usize;
    for (name, sandbox) in &named {
        if name.is_empty() {
            errors.push(problem(
                "missing_name",
                "A plan sandbox needs a name.",
                None,
            ));
        } else if !seen_names.insert(name.clone()) {
            errors.push(problem(
                "duplicate_name",
                format!("The name '{name}' is used by more than one sandbox in the plan."),
                Some(name.clone()),
            ));
        }
        if sandbox.role == PlanRole::Gateway {
            gateways += 1;
        }
        validate_image(name, sandbox, &mut errors);
        validate_ports(name, sandbox, &mut errors);
    }

    if gateways > 1 {
        errors.push(problem(
            "multiple_gateways",
            "A plan has at most one gateway; the agents would not know which one to use.",
            None,
        ));
    }

    // A fixed host port belongs to one sandbox on the node.
    let mut claimed: std::collections::BTreeMap<(String, i32), &str> =
        std::collections::BTreeMap::new();
    for (name, sandbox) in &named {
        for port in &sandbox.ports {
            let Some(host) = port.host else { continue };
            let protocol = port.protocol.to_ascii_lowercase();
            if let Some(other) = claimed.insert((protocol.clone(), host), name.as_str()) {
                if other != name.as_str() {
                    errors.push(problem(
                        "port_clash",
                        format!(
                            "Host port {host}/{protocol} is fixed by both '{other}' and '{name}'."
                        ),
                        Some(name.clone()),
                    ));
                }
            }
        }
    }

    for binding in &input.bindings {
        let from_known = named.iter().any(|(name, _)| name == &binding.from.trim());
        let to_known = named.iter().any(|(name, _)| name == &binding.to.trim());
        if !from_known || !to_known {
            let missing = if !from_known {
                binding.from.as_str()
            } else {
                binding.to.as_str()
            };
            errors.push(problem(
                "unknown_binding_target",
                format!(
                    "The binding '{}' -> '{}' names '{missing}', which is not in the plan.",
                    binding.from, binding.to
                ),
                Some(binding.from.clone()),
            ));
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    // Gateways first, then agents; request order inside a role.
    let gateway_name = named
        .iter()
        .find(|(_, sandbox)| sandbox.role == PlanRole::Gateway)
        .map(|(name, _)| name.clone());

    let mut ordered: Vec<&PlanSandboxInput> = named.iter().map(|(_, sandbox)| *sandbox).collect();
    ordered.sort_by_key(|sandbox| match sandbox.role {
        PlanRole::Gateway => 0u8,
        PlanRole::Agent => 1u8,
    });

    let sandboxes = ordered
        .into_iter()
        .enumerate()
        .map(|(index, sandbox)| {
            let name = sandbox.name.trim().to_string();
            let digest = sandbox
                .digest
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .to_string();
            let image = sandbox.image.trim().to_string();
            PlannedSandbox {
                order: index as u32 + 1,
                role: sandbox.role,
                bindings: input
                    .bindings
                    .iter()
                    .filter(|binding| binding.from.trim() == name)
                    .cloned()
                    .collect(),
                after: match sandbox.role {
                    PlanRole::Agent => gateway_name.clone(),
                    PlanRole::Gateway => None,
                },
                image_ref: format!("{image}@{digest}"),
                name,
                pack_key: sandbox.pack_key.clone(),
                image,
                digest,
                tools: sandbox.tools.clone(),
                ports: sandbox.ports.clone(),
                spec: sandbox.spec.clone(),
            }
        })
        .collect();

    Ok(DeploymentPlan {
        valid: true,
        errors: Vec::new(),
        sandboxes,
    })
}

/// A plan error with the standard shape.
fn problem(code: &str, message: impl Into<String>, sandbox: Option<String>) -> PlanError {
    PlanError {
        code: code.to_string(),
        message: message.into(),
        sandbox,
    }
}

/// Whether a digest is `sha256:` plus 64 hexadecimal characters.
fn is_digest(value: &str) -> bool {
    match value.strip_prefix("sha256:") {
        Some(hex) => hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()),
        None => false,
    }
}

/// Whether the image's tag is `latest` (Docker's floating default).
fn is_latest(image: &str) -> bool {
    let without_digest = image.split('@').next().unwrap_or(image);
    let last = without_digest.rsplit('/').next().unwrap_or(without_digest);
    last.rsplit_once(':')
        .map(|(_, tag)| tag == "latest")
        .unwrap_or(false)
}

/// Refuse an image that is missing, floats on `latest`, or has no digest.
fn validate_image(name: &str, sandbox: &PlanSandboxInput, errors: &mut Vec<PlanError>) {
    let image = sandbox.image.trim();
    if image.is_empty() {
        errors.push(problem(
            "missing_image",
            format!("Sandbox '{name}' has no image reference."),
            Some(name.to_string()),
        ));
    } else if is_latest(image) {
        errors.push(problem(
            "image_latest",
            format!("Sandbox '{name}' asks for 'latest'; pin a digest instead."),
            Some(name.to_string()),
        ));
    }
    match sandbox.digest.as_deref().map(str::trim) {
        Some(digest) if is_digest(digest) => {}
        Some(_) => errors.push(problem(
            "image_not_pinned",
            format!(
                "Sandbox '{name}' has a digest that is not sha256: followed by 64 hex characters."
            ),
            Some(name.to_string()),
        )),
        None => errors.push(problem(
            "image_not_pinned",
            format!("Sandbox '{name}' has no digest; pin one with image_digest or @sha256:."),
            Some(name.to_string()),
        )),
    }
}

/// Refuse an impossible port or a container port listed twice in one sandbox.
fn validate_ports(name: &str, sandbox: &PlanSandboxInput, errors: &mut Vec<PlanError>) {
    let valid = |port: i32| (1..=65535).contains(&port);
    let mut seen = std::collections::BTreeSet::new();
    for port in &sandbox.ports {
        if !valid(port.container) {
            errors.push(problem(
                "invalid_port",
                format!(
                    "Sandbox '{name}' lists container port {} which is out of range.",
                    port.container
                ),
                Some(name.to_string()),
            ));
        }
        if let Some(host) = port.host {
            if !valid(host) {
                errors.push(problem(
                    "invalid_port",
                    format!("Sandbox '{name}' fixes host port {host} which is out of range."),
                    Some(name.to_string()),
                ));
            }
        }
        if !seen.insert(port.container) {
            errors.push(problem(
                "port_clash",
                format!(
                    "Sandbox '{name}' lists container port {} twice.",
                    port.container
                ),
                Some(name.to_string()),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn digest() -> String {
        format!("sha256:{}", "a".repeat(64))
    }

    fn sandbox(name: &str, role: PlanRole) -> PlanSandboxInput {
        PlanSandboxInput {
            name: name.into(),
            role,
            pack_key: "hermes".into(),
            image: "ghcr.io/nestbox/hermes".into(),
            digest: Some(digest()),
            tools: vec!["git".into()],
            ports: vec![PlanPort {
                container: 8080,
                host: None,
                protocol: "tcp".into(),
                label: None,
            }],
            spec: PlanSpec {
                memory_limit: "2Gi".into(),
                cpu_limit: 1.0,
                pids_limit: 512,
                gpu_count: 0,
                node: None,
                login: "gateway".into(),
                egress_mode: "forward_proxy".into(),
            },
        }
    }

    #[test]
    fn a_gateway_is_created_before_an_agent_and_the_agent_names_it() {
        let input = PlanInput {
            sandboxes: vec![
                sandbox("agent-01", PlanRole::Agent),
                sandbox("gateway-01", PlanRole::Gateway),
            ],
            bindings: vec![PlanBinding {
                from: "agent-01".into(),
                to: "gateway-01".into(),
                kind: "gateway".into(),
                env: Some("OPENAI_BASE_URL".into()),
                value: None,
            }],
        };
        let plan = plan(&input).expect("plan");
        assert_eq!(plan.sandboxes[0].name, "gateway-01");
        assert_eq!(plan.sandboxes[0].order, 1);
        assert_eq!(plan.sandboxes[0].after, None);
        assert_eq!(plan.sandboxes[1].name, "agent-01");
        assert_eq!(plan.sandboxes[1].order, 2);
        assert_eq!(plan.sandboxes[1].after.as_deref(), Some("gateway-01"));
        assert_eq!(plan.sandboxes[1].bindings.len(), 1);
        assert_eq!(
            plan.sandboxes[1].image_ref,
            format!("ghcr.io/nestbox/hermes@{}", digest())
        );
    }

    #[test]
    fn latest_is_refused() {
        let mut entry = sandbox("box", PlanRole::Agent);
        entry.image = "ghcr.io/nestbox/hermes:latest".into();
        let errors = plan(&PlanInput {
            sandboxes: vec![entry],
            bindings: vec![],
        })
        .unwrap_err();
        assert!(errors.iter().any(|error| error.code == "image_latest"));
    }

    #[test]
    fn an_image_without_a_digest_is_refused() {
        let mut entry = sandbox("box", PlanRole::Agent);
        entry.digest = None;
        let errors = plan(&PlanInput {
            sandboxes: vec![entry],
            bindings: vec![],
        })
        .unwrap_err();
        assert!(errors.iter().any(|error| error.code == "image_not_pinned"));
    }

    #[test]
    fn a_malformed_digest_is_refused() {
        let mut entry = sandbox("box", PlanRole::Agent);
        entry.digest = Some("sha256:abc".into());
        let errors = plan(&PlanInput {
            sandboxes: vec![entry],
            bindings: vec![],
        })
        .unwrap_err();
        assert!(errors.iter().any(|error| error.code == "image_not_pinned"));
    }

    #[test]
    fn two_sandboxes_may_not_fix_the_same_host_port() {
        let mut first = sandbox("first", PlanRole::Agent);
        first.ports[0].host = Some(8080);
        let mut second = sandbox("second", PlanRole::Agent);
        second.ports[0].host = Some(8080);
        let errors = plan(&PlanInput {
            sandboxes: vec![first, second],
            bindings: vec![],
        })
        .unwrap_err();
        assert!(errors.iter().any(|error| error.code == "port_clash"));
    }

    #[test]
    fn one_sandbox_may_not_list_a_container_port_twice() {
        let mut entry = sandbox("box", PlanRole::Agent);
        entry.ports.push(entry.ports[0].clone());
        let errors = plan(&PlanInput {
            sandboxes: vec![entry],
            bindings: vec![],
        })
        .unwrap_err();
        assert!(errors.iter().any(|error| error.code == "port_clash"));
    }

    #[test]
    fn a_binding_to_a_sandbox_outside_the_plan_is_refused() {
        let input = PlanInput {
            sandboxes: vec![sandbox("box", PlanRole::Agent)],
            bindings: vec![PlanBinding {
                from: "box".into(),
                to: "gateway-01".into(),
                kind: "gateway".into(),
                env: None,
                value: None,
            }],
        };
        let errors = plan(&input).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.code == "unknown_binding_target")
        );
    }

    #[test]
    fn an_empty_plan_and_two_gateways_are_refused() {
        let empty = plan(&PlanInput {
            sandboxes: vec![],
            bindings: vec![],
        })
        .unwrap_err();
        assert!(empty.iter().any(|error| error.code == "empty_plan"));

        let input = PlanInput {
            sandboxes: vec![
                sandbox("gateway-01", PlanRole::Gateway),
                sandbox("gateway-02", PlanRole::Gateway),
            ],
            bindings: vec![],
        };
        let errors = plan(&input).unwrap_err();
        assert!(errors.iter().any(|error| error.code == "multiple_gateways"));
    }

    #[test]
    fn a_duplicate_name_is_refused() {
        let input = PlanInput {
            sandboxes: vec![
                sandbox("box", PlanRole::Agent),
                sandbox("box", PlanRole::Agent),
            ],
            bindings: vec![],
        };
        let errors = plan(&input).unwrap_err();
        assert!(errors.iter().any(|error| error.code == "duplicate_name"));
    }

    #[test]
    fn a_plan_without_a_gateway_has_no_dependency() {
        let plan = plan(&PlanInput {
            sandboxes: vec![sandbox("box", PlanRole::Agent)],
            bindings: vec![],
        })
        .expect("plan");
        assert_eq!(plan.sandboxes[0].after, None);
        assert_eq!(plan.sandboxes[0].order, 1);
    }
}
