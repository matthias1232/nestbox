//! Planning a deployment before anything is created (ADR 0071).
//!
//! The service resolves what the request leaves open: a pack's default image,
//! that image's digest on the runtime, the tools of the baseline, and the pack's
//! ports. The pure function in `domain::deployment_plan` then validates and
//! orders the result. There is no write on this path — the transaction is
//! opened for the reads and committed without a change.

use serde::Deserialize;
use utoipa::ToSchema;

use super::{pack_service, require, ServiceContext};
use crate::domain::auth::{Permission, Principal};
use crate::domain::deployment_plan::{
    self, DeploymentPlan, PlanBinding, PlanInput, PlanPort, PlanRole, PlanSandboxInput, PlanSpec,
};
use crate::error::ApiError;
use crate::store::TenantScope;
use crate::store::postgres::agent_packs as pack_store;

/// One sandbox in a plan request.
///
/// The fields match `CreateSandbox`, so a console that can create a sandbox can
/// also ask what creating it would produce.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct PlanSandboxRequest {
    /// The runtime name. An empty name is a plan error, not a parse error.
    #[serde(default)]
    pub name: String,
    /// `gateway` or `agent`; an agent unless the request says otherwise.
    #[serde(default = "default_role")]
    pub role: String,
    /// The agent pack. Empty is allowed only with an explicit image.
    #[serde(default)]
    pub pack_key: String,
    /// The image reference. Empty means the pack's default image.
    #[serde(default)]
    pub image: String,
    /// The pin, as `sha256:` plus 64 hex characters.
    #[serde(default)]
    pub image_digest: Option<String>,
    /// A baseline whose `default_tools` fill an empty `tools` list.
    #[serde(default)]
    pub baseline_key: Option<String>,
    /// Tools the image is expected to carry.
    #[serde(default)]
    pub tools: Vec<String>,
    /// Published ports. Empty means the pack's container ports.
    #[serde(default)]
    pub ports: Vec<PlanPort>,
    /// The memory limit in Docker's format.
    #[serde(default = "default_memory")]
    pub memory_limit: String,
    /// CPU cores.
    #[serde(default = "default_cpu")]
    pub cpu_limit: f64,
    /// Process limit.
    #[serde(default = "default_pids")]
    pub pids_limit: i64,
    /// GPUs to hand to the container.
    #[serde(default)]
    pub gpu_count: u32,
    /// The node, by name.
    #[serde(default)]
    pub node: Option<String>,
    /// `gateway` or `own_account`.
    #[serde(default = "default_login")]
    pub login: String,
    /// The policy module's egress mode.
    #[serde(default = "default_egress")]
    pub egress_mode: String,
}

/// The body of `POST /deployments/plan`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct PlanRequest {
    /// The sandboxes to plan, in request order.
    #[serde(default)]
    pub sandboxes: Vec<PlanSandboxRequest>,
    /// The bindings between them.
    #[serde(default)]
    pub bindings: Vec<PlanBinding>,
}

fn default_role() -> String {
    "agent".into()
}

fn default_memory() -> String {
    "2Gi".into()
}

fn default_cpu() -> f64 {
    1.0
}

fn default_pids() -> i64 {
    512
}

fn default_login() -> String {
    "gateway".into()
}

fn default_egress() -> String {
    "forward_proxy".into()
}

/// Plan a deployment: resolve, validate and order, and write nothing.
///
/// An unknown pack is the existing `404 pack.not_found`. A plan defect — a
/// missing digest, a port clash, a binding outside the plan — is an answer with
/// `valid: false` and every error, so the console can show it and keep Create
/// disabled.
pub async fn plan(
    ctx: &ServiceContext,
    principal: &Principal,
    request: PlanRequest,
) -> Result<DeploymentPlan, ApiError> {
    require(principal, Permission::SandboxWrite)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;

    // One read of the node's image list, used to pin a local tag to the image id
    // the runtime actually holds. A runtime that cannot report images is not an
    // error here: the plan then has no digest for an unpinned image and refuses.
    let images = ctx.runtime.images().await.unwrap_or_default();

    let mut resolved = Vec::with_capacity(request.sandboxes.len());
    for entry in &request.sandboxes {
        let role = PlanRole::parse(entry.role.trim()).ok_or_else(|| {
            ApiError::validation("role is 'gateway' or 'agent'.")
        })?;
        let baseline = entry
            .baseline_key
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let pack_key = entry.pack_key.trim();

        let defaults = if pack_key.is_empty() {
            None
        } else {
            Some(pack_service::pack_defaults(&mut scope, pack_key, baseline).await?)
        };

        let requested_image = entry.image.trim();
        let reference = if requested_image.is_empty() {
            defaults
                .as_ref()
                .map(|defaults| defaults.image.clone())
                .unwrap_or_default()
        } else {
            requested_image.to_string()
        };
        let (image, reference_digest) = split_digest(&reference);
        let digest = reference_digest
            .or_else(|| entry.image_digest.as_deref().map(str::trim).filter(|value| !value.is_empty()).map(str::to_string))
            .or_else(|| digest_on_node(&images, &image));

        let tools = if !entry.tools.is_empty() {
            entry.tools.clone()
        } else if let Some(key) = baseline {
            pack_store::get_baseline(&mut scope, key)
                .await
                .map_err(ApiError::from)?
                .default_tools
        } else {
            Vec::new()
        };

        let ports = if !entry.ports.is_empty() {
            entry.ports.clone()
        } else {
            defaults
                .as_ref()
                .map(|defaults| {
                    defaults
                        .ports
                        .iter()
                        .map(|container| PlanPort {
                            container: *container,
                            host: None,
                            protocol: "tcp".into(),
                            label: None,
                        })
                        .collect()
                })
                .unwrap_or_default()
        };

        resolved.push(PlanSandboxInput {
            name: entry.name.trim().to_string(),
            role,
            pack_key: pack_key.to_string(),
            image,
            digest,
            tools,
            ports,
            spec: PlanSpec {
                memory_limit: entry.memory_limit.clone(),
                cpu_limit: entry.cpu_limit,
                pids_limit: entry.pids_limit,
                gpu_count: entry.gpu_count,
                node: entry.node.clone(),
                login: entry.login.clone(),
                egress_mode: entry.egress_mode.clone(),
            },
        });
    }

    // Read-only: the commit ends the transaction and changes nothing.
    scope.commit().await.map_err(ApiError::from)?;

    let input = PlanInput {
        sandboxes: resolved,
        bindings: request.bindings,
    };
    Ok(match deployment_plan::plan(&input) {
        Ok(plan) => plan,
        Err(errors) => DeploymentPlan::refused(errors),
    })
}

/// Split `name@sha256:…` into the reference and its digest.
fn split_digest(reference: &str) -> (String, Option<String>) {
    match reference.split_once('@') {
        Some((name, digest)) if !digest.trim().is_empty() => {
            (name.trim().to_string(), Some(digest.trim().to_string()))
        }
        _ => (reference.trim().to_string(), None),
    }
}

/// The digest the runtime reports for a tag, when it reports one.
fn digest_on_node(images: &[crate::domain::runtime::NodeImageFact], image: &str) -> Option<String> {
    images
        .iter()
        .find(|fact| fact.image == image)
        .map(|fact| fact.id.trim().to_string())
        .filter(|id| id.starts_with("sha256:"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_may_carry_its_digest() {
        let digest = format!("sha256:{}", "b".repeat(64));
        let (image, pin) = split_digest(&format!("ghcr.io/nestbox/hermes@{digest}"));
        assert_eq!(image, "ghcr.io/nestbox/hermes");
        assert_eq!(pin.as_deref(), Some(digest.as_str()));
    }

    #[test]
    fn a_plain_tag_has_no_digest() {
        let (image, pin) = split_digest("nestbox-hermes:local");
        assert_eq!(image, "nestbox-hermes:local");
        assert_eq!(pin, None);
    }

    #[test]
    fn a_node_image_id_pins_its_tag() {
        let fact = crate::domain::runtime::NodeImageFact {
            image: "nestbox-hermes:local".into(),
            id: format!("sha256:{}", "c".repeat(64)),
            size: 0,
        };
        assert!(digest_on_node(&[fact], "nestbox-hermes:local").is_some());
        assert!(digest_on_node(&[], "nestbox-hermes:local").is_none());
    }
}
