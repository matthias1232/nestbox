//! Planning a deployment before anything is created (ADR 0071).
//!
//! The service resolves what the request leaves open: a pack's default image,
//! that image's digest on the runtime, the tools of the baseline, and the pack's
//! ports. The pure function in `domain::deployment_plan` then validates and
//! orders the result. There is no write on this path — the transaction is
//! opened for the reads and committed without a change.
//!
//! The digest lookup is the one slow read on this path: the runner answers it
//! with one Docker call per image. It therefore runs beside the per-sandbox
//! database reads and under [`DIGEST_BUDGET`], and an image the node has not
//! named by then is planned as `unknown` rather than waited for.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{ServiceContext, pack_service, require, sandbox_service};
use crate::domain::auth::{Permission, Principal};
use crate::domain::deployment_plan::{
    self, DeploymentPlan, PlanBinding, PlanInput, PlanPort, PlanRole, PlanSandboxInput, PlanSpec,
    PlannedSandbox,
};
use crate::domain::job::{JobKind, TargetState};
use crate::domain::runtime::NodeImageFact;
use crate::domain::sandbox::{SandboxHealth, SandboxStatus};
use crate::error::{ApiError, ErrorCode};
use crate::runtime::RuntimeAdapter;
use crate::store::TenantScope;
use crate::store::postgres::agent_packs as pack_store;
use crate::store::postgres::jobs as job_store;
use crate::store::postgres::sandboxes as sandbox_store;

/// How long a plan waits for the node to name the digests of its images.
///
/// The answer has to arrive inside two seconds including the database reads that
/// run beside it, so the node gets this much of that budget. The runner needs one
/// Docker call per image — five seconds for fifty images on the test box — so a
/// plan that waited for the whole list would be slower than a person's patience
/// and would still not be a promise: the create path pins the digest itself.
const DIGEST_BUDGET: Duration = Duration::from_millis(1500);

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

    // The node's image list is what pins a local tag to the id the runtime really
    // holds. It is the slowest read here, so it starts first and is awaited last:
    // the per-sandbox reads below run while the runner works (ADR 0071).
    let lookup = named_images(ctx.runtime.clone(), DIGEST_BUDGET);

    let mut pending: Vec<(usize, String)> = Vec::new();
    let mut resolved = Vec::with_capacity(request.sandboxes.len());
    for entry in &request.sandboxes {
        let role = PlanRole::parse(entry.role.trim())
            .ok_or_else(|| ApiError::validation("role is 'gateway' or 'agent'."))?;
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
        let digest = reference_digest.or_else(|| {
            entry
                .image_digest
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        });
        if digest.is_none() {
            pending.push((resolved.len(), image.clone()));
        }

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

    // Whatever the node named by now; `None` means it did not answer inside the
    // budget, and every pending digest is planned as `unknown`.
    let images = lookup.await.ok().flatten();
    deployment_plan::pin_digests(&mut resolved, &pending, images.as_deref());

    let input = PlanInput {
        sandboxes: resolved,
        bindings: request.bindings,
    };
    Ok(match deployment_plan::plan(&input) {
        Ok(plan) => plan,
        Err(errors) => DeploymentPlan::refused(errors),
    })
}

/// Ask the node for its images, and give up after `budget`.
///
/// Spawned so the plan's database reads run while the runner works: the answer
/// costs the slower of the two instead of their sum. `None` is the honest answer
/// of a node that did not answer — a runtime that cannot report images returns it
/// immediately, which is why a plan on such a node still says `unknown` instead
/// of failing.
fn named_images(
    runtime: Arc<dyn RuntimeAdapter>,
    budget: Duration,
) -> tokio::task::JoinHandle<Option<Vec<NodeImageFact>>> {
    tokio::spawn(async move {
        match tokio::time::timeout(budget, runtime.images()).await {
            Ok(Ok(images)) => Some(images),
            Ok(Err(error)) => {
                tracing::debug!(%error, "the node did not report its images; digests stay unknown");
                None
            }
            Err(_) => {
                tracing::debug!(
                    budget_ms = budget.as_millis(),
                    "the node did not report its images in time; digests stay unknown"
                );
                None
            }
        }
    })
}

// --- Running a plan (ADR 0071, D3b) -------------------------------------------------------

/// The health wait a plan does not carry: how long a gateway may take.
pub const DEFAULT_HEALTH_TIMEOUT_SECONDS: u64 = 120;

/// How often a gateway is asked again while it is not healthy yet.
pub const DEFAULT_HEALTH_INTERVAL_SECONDS: u64 = 3;

/// The longest wait a caller may ask for, so a typo cannot pin a task for hours.
const MAX_HEALTH_TIMEOUT_SECONDS: u64 = 900;

/// The shortest interval, so a caller cannot turn the wait into a busy loop.
const MIN_HEALTH_INTERVAL_SECONDS: u64 = 1;

/// The body of `POST /deployments`: the plan the console holds, plus the wait.
///
/// The plan is the answer of `POST /deployments/plan`, sent back unchanged, so
/// what the review showed is what runs. It is validated again here: a body that
/// was edited on the way is refused, never executed.
#[derive(Debug, Clone, Deserialize)]
pub struct RunRequest {
    /// The validated plan, in its wire shape.
    #[serde(flatten)]
    pub plan: DeploymentPlan,
    /// How long a gateway may take to become healthy. Defaults to 120 seconds.
    #[serde(default)]
    pub health_timeout_seconds: Option<u64>,
    /// How often it is asked again. Defaults to 3 seconds.
    #[serde(default)]
    pub health_interval_seconds: Option<u64>,
}

/// One step of a queued deployment job.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeploymentStep {
    /// The 1-based position, which is also the position in the plan.
    order: u32,
    /// The runtime name of the sandbox this step creates.
    name: String,
    /// The job target this step belongs to.
    ///
    /// A sandbox has no id before it exists and the job needs its targets at
    /// create, so a target is a step; the job log names the sandbox it created.
    target_id: Uuid,
}

/// What a deployment job carries: the plan it executes, step by step, and the wait.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct DeploymentJob {
    /// The plan, validated again before it was queued.
    plan: DeploymentPlan,
    /// One target per step, in plan order.
    steps: Vec<DeploymentStep>,
    /// How long a gateway may take to become healthy.
    health_timeout_seconds: u64,
    /// How often it is asked again.
    health_interval_seconds: u64,
}

/// Queue one deployment job for a plan and answer with its id.
///
/// The plan is validated again before anything is written, so the job body never
/// has to decide whether it should run. The job then creates the gateway, waits
/// for it, creates the agent and writes its binding, and keeps what it created
/// when a step fails: a half-built deployment is a state an operator can see and
/// finish, where an automatic rollback would remove the evidence (ADR 0071).
pub async fn run(
    ctx: &ServiceContext,
    principal: &Principal,
    request: RunRequest,
) -> Result<serde_json::Value, ApiError> {
    require(principal, Permission::SandboxWrite)?;
    let sandboxes = checked_for_run(&request.plan)?;

    let timeout = request
        .health_timeout_seconds
        .unwrap_or(DEFAULT_HEALTH_TIMEOUT_SECONDS);
    if timeout > MAX_HEALTH_TIMEOUT_SECONDS {
        return Err(ApiError::validation(format!(
            "health_timeout_seconds is at most {MAX_HEALTH_TIMEOUT_SECONDS}."
        )));
    }
    let interval = request
        .health_interval_seconds
        .unwrap_or(DEFAULT_HEALTH_INTERVAL_SECONDS)
        .max(MIN_HEALTH_INTERVAL_SECONDS);

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;

    // A name that is taken cannot be created, and saying so here names the
    // sandbox instead of failing the job after the gateway is already up.
    let existing = sandbox_store::names(&mut scope)
        .await
        .map_err(ApiError::from)?;
    if let Some((_, clash)) = existing
        .iter()
        .find(|(_, name)| sandboxes.iter().any(|sandbox| &sandbox.name == name))
    {
        return Err(ApiError::conflict(
            ErrorCode::SANDBOX_NAME_TAKEN,
            format!("The name {clash} is already used in this data center."),
        ));
    }

    let steps: Vec<DeploymentStep> = sandboxes
        .iter()
        .map(|sandbox| DeploymentStep {
            order: sandbox.order,
            name: sandbox.name.clone(),
            target_id: Uuid::new_v4(),
        })
        .collect();
    let targets: Vec<Uuid> = steps.iter().map(|step| step.target_id).collect();
    let job_body = DeploymentJob {
        plan: DeploymentPlan {
            valid: true,
            errors: Vec::new(),
            sandboxes: sandboxes.clone(),
        },
        steps,
        health_timeout_seconds: timeout,
        health_interval_seconds: interval,
    };
    let payload = serde_json::to_value(&job_body).map_err(|error| {
        ApiError::internal("The deployment plan could not be queued.")
            .with_internal(error.to_string())
    })?;

    let job = job_store::create(
        &mut scope,
        JobKind::Deployment,
        &targets,
        &payload,
        None,
        Some(principal.user_id),
    )
    .await
    .map_err(ApiError::from)?;
    job_store::log(
        &mut scope,
        job.id,
        "info",
        &format!(
            "Deployment queued: {} sandbox(es), gateway health wait {} s every {} s.",
            job_body.steps.len(),
            timeout,
            interval
        ),
    )
    .await
    .map_err(ApiError::from)?;
    job_store::start(&mut scope, job.id)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;

    let worker = ctx.clone();
    let actor = principal.clone();
    let job_id = job.id;
    let body = job_body.clone();
    tokio::spawn(async move {
        if let Err(error) = execute(worker, actor, job_id, body).await {
            tracing::error!(
                code = error.code.0,
                job = %job_id,
                "the deployment job could not record its outcome"
            );
        }
    });

    Ok(serde_json::json!({
        "job_id": job.id,
        "status": "running",
        "steps": job_body.steps.len(),
    }))
}

/// Validate a plan again on the server before it is queued.
///
/// The pure function is the authority: the wire shape is turned back into the
/// input it validates, so a body the console edited — a swapped digest, a moved
/// binding, a reordered gateway — is refused with the same messages a plan
/// request would answer.
fn checked_for_run(plan: &DeploymentPlan) -> Result<Vec<PlannedSandbox>, ApiError> {
    if !plan.valid || !plan.errors.is_empty() {
        let messages: Vec<String> = plan
            .errors
            .iter()
            .map(|error| error.message.clone())
            .collect();
        return Err(ApiError::validation(if messages.is_empty() {
            "The plan is not valid.".to_string()
        } else {
            messages.join(" ")
        }));
    }
    if plan.sandboxes.is_empty() {
        return Err(ApiError::validation(
            "A deployment needs at least one sandbox.",
        ));
    }
    for sandbox in &plan.sandboxes {
        for binding in &sandbox.bindings {
            if binding.from != sandbox.name {
                return Err(ApiError::validation(format!(
                    "The binding from {} is listed under {}, not under its own sandbox.",
                    binding.from, sandbox.name
                )));
            }
        }
    }

    let input = PlanInput {
        sandboxes: plan
            .sandboxes
            .iter()
            .map(|sandbox| PlanSandboxInput {
                name: sandbox.name.clone(),
                role: sandbox.role,
                pack_key: sandbox.pack_key.clone(),
                image: sandbox.image.clone(),
                // Passed through unchanged, `unknown` included: the same rule
                // that accepted the plan decides again here, and `create_request`
                // sends no pin for the placeholder.
                digest: Some(sandbox.digest.clone()),
                tools: sandbox.tools.clone(),
                ports: sandbox.ports.clone(),
                spec: sandbox.spec.clone(),
            })
            .collect(),
        bindings: plan
            .sandboxes
            .iter()
            .flat_map(|sandbox| sandbox.bindings.clone())
            .collect(),
    };

    deployment_plan::plan(&input)
        .map(|checked| checked.sandboxes)
        .map_err(|errors| {
            ApiError::validation(
                errors
                    .iter()
                    .map(|error| error.message.clone())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        })
}

/// The create request a planned sandbox becomes.
///
/// The image is passed without its digest and the digest separately, which is
/// the only combination `sandbox_service::create` accepts for a pinned image.
fn create_request(sandbox: &PlannedSandbox) -> sandbox_service::CreateSandbox {
    sandbox_service::CreateSandbox {
        name: sandbox.name.clone(),
        pack_key: sandbox.pack_key.clone(),
        image: sandbox.image.clone(),
        image_digest: pin_of(sandbox),
        command: Vec::new(),
        memory_limit: sandbox.spec.memory_limit.clone(),
        cpu_limit: sandbox.spec.cpu_limit,
        pids_limit: sandbox.spec.pids_limit,
        gpu_count: Some(sandbox.spec.gpu_count),
        node: sandbox.spec.node.clone(),
        parent_id: None,
        login: Some(sandbox.spec.login.clone()),
        egress_mode: Some(sandbox.spec.egress_mode.clone()),
    }
}

/// The address a sandbox answers on, for a binding that names no value.
///
/// Sandboxes of one deployment share the runtime network, so the name resolves
/// and the first published TCP port is the one a gateway serves on. A plan that
/// carries an explicit value keeps it: this is a default, not a guess about
/// what the gateway serves.
fn address_of(sandbox: &PlannedSandbox) -> String {
    match sandbox
        .ports
        .iter()
        .find(|port| port.protocol == "tcp")
        .map(|port| port.container)
    {
        Some(port) => format!("http://{}:{port}", sandbox.name),
        None => format!("http://{}", sandbox.name),
    }
}

/// Run the steps in order and record every outcome on the job.
///
/// One failing step stops the sequence: the steps after it are marked skipped,
/// and what was created stays, because the error names it and an operator can
/// finish or remove it deliberately.
async fn execute(
    ctx: ServiceContext,
    principal: Principal,
    job_id: Uuid,
    job: DeploymentJob,
) -> Result<(), ApiError> {
    let environment_id = principal.environment_id;
    let timeout = Duration::from_secs(job.health_timeout_seconds);
    let interval = Duration::from_secs(job.health_interval_seconds);
    let mut created: Vec<serde_json::Value> = Vec::new();
    let mut stopped: Option<String> = None;

    for step in &job.steps {
        let sandbox = job
            .plan
            .sandboxes
            .iter()
            .find(|sandbox| sandbox.order == step.order && sandbox.name == step.name)
            .ok_or_else(|| ApiError::internal("The queued deployment plan lost a step."))?;

        if let Some(reason) = stopped.clone() {
            target_state(
                &ctx,
                environment_id,
                job_id,
                step.target_id,
                TargetState::Skipped,
                Some(&reason),
            )
            .await?;
            continue;
        }

        target_state(
            &ctx,
            environment_id,
            job_id,
            step.target_id,
            TargetState::Running,
            None,
        )
        .await?;
        note(
            &ctx,
            environment_id,
            job_id,
            "info",
            &format!(
                "Step {} of {}: creating the {} sandbox {}.",
                step.order,
                job.steps.len(),
                sandbox.role.as_str(),
                step.name
            ),
        )
        .await?;

        let created_row =
            match sandbox_service::create(&ctx, &principal, create_request(sandbox)).await {
                Ok(row) => row,
                Err(error) => {
                    let reason = format!(
                        "The {} sandbox {} could not be created: {}",
                        sandbox.role.as_str(),
                        step.name,
                        error.message
                    );
                    stop(&ctx, environment_id, job_id, step, &reason, &created).await?;
                    stopped = Some(format!("skipped: {} failed.", step.name));
                    continue;
                }
            };

        created.push(serde_json::json!({
            "name": created_row.name,
            "id": created_row.id,
            "role": sandbox.role.as_str(),
        }));

        if created_row.status != SandboxStatus::Running {
            let reason = format!(
                "The {} sandbox {} was created but did not start (status {}).",
                sandbox.role.as_str(),
                step.name,
                created_row.status.as_str()
            );
            stop(&ctx, environment_id, job_id, step, &reason, &created).await?;
            stopped = Some(format!("skipped: {} failed.", step.name));
            continue;
        }

        if sandbox.role == PlanRole::Gateway {
            match wait_for_healthy(&ctx, &step.name, timeout, interval).await {
                Ok(()) => {
                    note(
                        &ctx,
                        environment_id,
                        job_id,
                        "info",
                        &format!("Step {}: gateway {} is healthy.", step.order, step.name),
                    )
                    .await?;
                }
                Err(detail) => {
                    let reason = format!(
                        "The gateway sandbox {} did not become healthy within {} s ({}).",
                        step.name,
                        timeout.as_secs(),
                        detail
                    );
                    stop(&ctx, environment_id, job_id, step, &reason, &created).await?;
                    stopped = Some(format!("skipped: gateway {} failed.", step.name));
                    continue;
                }
            }
        }

        for binding in &sandbox.bindings {
            let value = write_binding(
                &ctx,
                environment_id,
                created_row.id,
                binding,
                &job.plan.sandboxes,
            )
            .await?;
            note(
                &ctx,
                environment_id,
                job_id,
                "info",
                &format!(
                    "Step {}: bound {} to {} ({}={}).",
                    step.order,
                    binding.from,
                    binding.to,
                    binding.env.clone().unwrap_or_else(|| "env".to_string()),
                    value
                ),
            )
            .await?;
        }

        target_state(
            &ctx,
            environment_id,
            job_id,
            step.target_id,
            TargetState::Succeeded,
            None,
        )
        .await?;
        note(
            &ctx,
            environment_id,
            job_id,
            "info",
            &serde_json::json!({
                "target": step.name,
                "ok": true,
                "message": format!("{} sandbox {} is running.", sandbox.role.as_str(), step.name),
            })
            .to_string(),
        )
        .await?;
    }

    let result = serde_json::json!({ "created": created, "error": stopped });
    finish(&ctx, environment_id, job_id, &result).await
}

/// Record a failed step: its target, the reason, and what was left in place.
async fn stop(
    ctx: &ServiceContext,
    environment_id: Uuid,
    job_id: Uuid,
    step: &DeploymentStep,
    reason: &str,
    created: &[serde_json::Value],
) -> Result<(), ApiError> {
    target_state(
        ctx,
        environment_id,
        job_id,
        step.target_id,
        TargetState::Failed,
        Some(reason),
    )
    .await?;
    let kept: Vec<String> = created
        .iter()
        .filter_map(|entry| entry.get("name").and_then(|name| name.as_str()))
        .map(str::to_string)
        .collect();
    let kept_text = if kept.is_empty() {
        "Nothing was created.".to_string()
    } else {
        format!("Left in place: {}.", kept.join(", "))
    };
    // The line is read by the console's target table, so it carries its target
    // and its outcome; the plain sentence after it is what an operator reads.
    note(
        ctx,
        environment_id,
        job_id,
        "info",
        &serde_json::json!({ "target": step.name, "ok": false, "message": reason }).to_string(),
    )
    .await?;
    note(
        ctx,
        environment_id,
        job_id,
        "error",
        &format!("{reason} {kept_text} The deployment stopped here; no step was rolled back."),
    )
    .await
}

/// Wait until a sandbox is running and not reported unhealthy, or fail the wait.
///
/// A container without a health probe reports `unknown`, and a running one is
/// then the only evidence there is; a probe that says `unhealthy` is a failure
/// and stops the wait at once instead of spending the whole timeout on it.
async fn wait_for_healthy(
    ctx: &ServiceContext,
    name: &str,
    timeout: Duration,
    interval: Duration,
) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + timeout;
    // Every path through the body assigns before the deadline check reads it, so
    // there is no initial value to give.
    let mut last;
    loop {
        match ctx.runtime.inspect(name).await {
            Ok(facts) => {
                let health = sandbox_service::health_from_runtime(&facts);
                if facts.status == "running" && health != SandboxHealth::Unhealthy {
                    return Ok(());
                }
                let seen = format!("status {}, health {}", facts.status, facts.health);
                if health == SandboxHealth::Unhealthy
                    || matches!(facts.status.as_str(), "exited" | "dead" | "paused")
                {
                    return Err(format!("last state: {seen}"));
                }
                last = seen;
            }
            Err(error) => {
                last = format!("the runtime could not be asked: {error}");
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!("last state: {last}"));
        }
        tokio::time::sleep(interval).await;
    }
}

/// Write one binding into the sandbox's stored spec and answer its value.
///
/// The binding is a desired-state document, like the rest of the spec: the
/// container's environment is fixed when it is created, so this records which
/// address the agent was told to use instead of pretending it was applied.
async fn write_binding(
    ctx: &ServiceContext,
    environment_id: Uuid,
    sandbox_id: Uuid,
    binding: &PlanBinding,
    plan: &[PlannedSandbox],
) -> Result<String, ApiError> {
    let value = binding
        .value
        .clone()
        .or_else(|| {
            plan.iter()
                .find(|sandbox| sandbox.name == binding.to)
                .map(address_of)
        })
        .ok_or_else(|| {
            ApiError::validation(format!(
                "The binding from {} points at {}, which is not in the plan.",
                binding.from, binding.to
            ))
        })?;

    let mut scope = TenantScope::begin(&ctx.pool, environment_id)
        .await
        .map_err(ApiError::from)?;
    let sandbox = sandbox_store::get(&mut scope, sandbox_id)
        .await
        .map_err(ApiError::from)?;
    let mut spec = if sandbox.spec.is_object() {
        sandbox.spec.clone()
    } else {
        serde_json::json!({})
    };
    let mut entries = spec
        .get("bindings")
        .and_then(|bindings| bindings.as_array())
        .cloned()
        .unwrap_or_default();
    entries.push(serde_json::json!({
        "from": binding.from,
        "to": binding.to,
        "kind": binding.kind,
        "env": binding.env,
        "value": value,
    }));
    spec["bindings"] = serde_json::Value::Array(entries);
    sandbox_store::update_spec(&mut scope, sandbox_id, &spec)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(value)
}

/// Append one log line to the job, in its own short transaction.
async fn note(
    ctx: &ServiceContext,
    environment_id: Uuid,
    job_id: Uuid,
    level: &str,
    message: &str,
) -> Result<(), ApiError> {
    let mut scope = TenantScope::begin(&ctx.pool, environment_id)
        .await
        .map_err(ApiError::from)?;
    job_store::log(&mut scope, job_id, level, message)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)
}

/// Record one target's state, in its own short transaction.
async fn target_state(
    ctx: &ServiceContext,
    environment_id: Uuid,
    job_id: Uuid,
    target: Uuid,
    state: TargetState,
    error: Option<&str>,
) -> Result<(), ApiError> {
    let mut scope = TenantScope::begin(&ctx.pool, environment_id)
        .await
        .map_err(ApiError::from)?;
    job_store::record_target(&mut scope, job_id, target, state, error)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)
}

/// Finish the job with the terminal status its targets add up to.
///
/// The reason a deployment stopped is written to `jobs.error` as well, because
/// that is the line the console shows above the target table; the store has no
/// setter for it, so the one update lives here, filtered by the environment like
/// every other query.
async fn finish(
    ctx: &ServiceContext,
    environment_id: Uuid,
    job_id: Uuid,
    result: &serde_json::Value,
) -> Result<(), ApiError> {
    let mut scope = TenantScope::begin(&ctx.pool, environment_id)
        .await
        .map_err(ApiError::from)?;
    if let Some(reason) = result.get("error").and_then(|error| error.as_str()) {
        let safe = crate::security::redaction::redact(reason);
        sqlx::query(
            "UPDATE jobs SET error = $3, updated_at = now()
              WHERE environment_id = $1 AND id = $2",
        )
        .bind(environment_id)
        .bind(job_id)
        .bind(safe)
        .execute(scope.connection())
        .await
        .map_err(|error| ApiError::from(crate::store::map_sqlx_error(error)))?;
    }
    job_store::finish(&mut scope, job_id, Some(result))
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)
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

/// The pin to send for a planned sandbox, or `None` while the digest is the
/// `unknown` placeholder the node did not answer for.
///
/// Create refuses a floating tag without a digest at create time, so a sandbox
/// that reaches here without a pin is a `:local` image — the one reference the
/// create path accepts unpinned.
fn pin_of(sandbox: &PlannedSandbox) -> Option<String> {
    if deployment_plan::is_unknown_digest(&sandbox.digest) {
        None
    } else {
        Some(sandbox.digest.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::http_runner::HttpRunner;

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

    #[tokio::test]
    async fn a_node_that_does_not_answer_inside_the_budget_is_not_waited_for() {
        // A port that accepts the connection and never answers is what a runner
        // under load looks like. The plan must not wait for it beyond the
        // budget: that bound is why the answer arrives inside two seconds.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
        let address = listener.local_addr().expect("the bound port");
        let runtime: Arc<dyn RuntimeAdapter> =
            Arc::new(HttpRunner::new(format!("http://{address}"), "test-network"));
        let started = std::time::Instant::now();
        let images = named_images(runtime, Duration::from_millis(200))
            .await
            .ok()
            .flatten();
        let waited = started.elapsed();
        assert!(images.is_none(), "a silent node names no image");
        assert!(
            waited >= Duration::from_millis(200),
            "the lookup gave up before its budget: {waited:?}"
        );
        assert!(
            waited < Duration::from_secs(2),
            "the lookup outlived the plan's two seconds: {waited:?}"
        );
        drop(listener);
    }

    #[test]
    fn an_unknown_digest_is_no_pin_for_create() {
        let mut sandboxes = planned();
        let sandbox = &mut sandboxes[0];
        sandbox.digest = deployment_plan::UNKNOWN_DIGEST.into();
        assert_eq!(pin_of(sandbox), None, "a placeholder is not a pin");
        sandbox.digest = format!("sha256:{}", "c".repeat(64));
        assert_eq!(pin_of(sandbox).as_deref(), Some(sandbox.digest.as_str()));
    }

    /// A two-step plan through the pure function, which needs nothing else.
    fn planned() -> Vec<PlannedSandbox> {
        let digest = format!("sha256:{}", "a".repeat(64));
        let gateway = PlanSandboxInput {
            name: "gateway-01".into(),
            role: PlanRole::Gateway,
            pack_key: "openclaw".into(),
            image: "ghcr.io/nestbox/openclaw".into(),
            digest: Some(digest.clone()),
            tools: Vec::new(),
            ports: vec![PlanPort {
                container: 18789,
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
        };
        let mut agent = gateway.clone();
        agent.name = "hermes-01".into();
        agent.role = PlanRole::Agent;
        agent.pack_key = "hermes".into();
        agent.image = "ghcr.io/nestbox/hermes".into();
        agent.ports = Vec::new();
        let plan = deployment_plan::plan(&PlanInput {
            sandboxes: vec![agent, gateway],
            bindings: vec![PlanBinding {
                from: "hermes-01".into(),
                to: "gateway-01".into(),
                kind: "gateway".into(),
                env: Some("OPENAI_BASE_URL".into()),
                value: None,
            }],
        })
        .expect("plan");
        plan.sandboxes
    }

    #[test]
    fn a_valid_plan_passes_the_second_check_in_plan_order() {
        let input = DeploymentPlan {
            valid: true,
            errors: Vec::new(),
            sandboxes: planned(),
        };
        let checked = checked_for_run(&input).expect("checked");
        let names: Vec<&str> = checked
            .iter()
            .map(|sandbox| sandbox.name.as_str())
            .collect();
        assert_eq!(names, vec!["gateway-01", "hermes-01"]);
    }

    #[test]
    fn a_plan_whose_digest_the_node_had_not_named_passes_the_second_check() {
        // The console sends the answered plan back. A `:local` image whose digest
        // was `unknown` must survive the second check, or Create would refuse a
        // plan the console just showed as valid — and create sends no pin for it.
        let mut planned = planned();
        planned[1].image = "nestbox-hermes:local".into();
        planned[1].digest = deployment_plan::UNKNOWN_DIGEST.into();
        planned[1].image_ref = "nestbox-hermes:local@unknown".into();
        let input = DeploymentPlan {
            valid: true,
            errors: Vec::new(),
            sandboxes: planned,
        };
        let checked = checked_for_run(&input).expect("checked");
        assert_eq!(checked[1].digest, deployment_plan::UNKNOWN_DIGEST);
        assert_eq!(
            create_request(&checked[1]).image_digest,
            None,
            "no fake pin"
        );
    }

    #[test]
    fn a_digest_swapped_after_the_plan_was_answered_is_refused() {
        let mut input = DeploymentPlan {
            valid: true,
            errors: Vec::new(),
            sandboxes: planned(),
        };
        input.sandboxes[1].digest = "sha256:short".into();
        let error = checked_for_run(&input).expect_err("refused");
        assert!(error.message.contains("digest"), "{}", error.message);
    }

    #[test]
    fn a_binding_moved_to_another_sandbox_is_refused() {
        let mut input = DeploymentPlan {
            valid: true,
            errors: Vec::new(),
            sandboxes: planned(),
        };
        input.sandboxes[0].bindings = input.sandboxes[1].bindings.clone();
        let error = checked_for_run(&input).expect_err("refused");
        assert!(error.message.contains("hermes-01"), "{}", error.message);
    }

    #[test]
    fn a_binding_without_a_value_uses_the_gateways_port() {
        let sandboxes = planned();
        let gateway = &sandboxes[0];
        assert_eq!(address_of(gateway), "http://gateway-01:18789");
    }
}
