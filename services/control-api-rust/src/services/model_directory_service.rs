//! The model directory and the access switch (ADR 0076).
//!
//! One list, four origins: an external model a provider reported, a local model
//! an install serves, a virtual model a cluster routes, or a catalogue entry
//! nobody serves yet. The merge is here because the row's identity is a
//! product decision, not a query: a catalogue key and a provider id may name the
//! same model, and the console must still show the origin of each.
//!
//! The writes (`scan`, a grant change, a bulk release, the access switch) are
//! registered here and answer `not_implemented`; MS1, MP1 and MP2 replace the
//! bodies in place. Reads that the schema already answers are implemented.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{require, ServiceContext};
use crate::domain::auth::{Permission, Principal};
use crate::domain::model_cluster::ModelCluster;
use crate::domain::model_directory::{
    DirectoryFilter, DirectoryModel, DirectoryState, GrantUsage, ModelAccess, ModelAccessPreview,
    ModelOrigin, SandboxModelLoss,
};
use crate::domain::model_grant::{effective, BulkRelease, ModelGrant, ModelGrantUpdate};
use crate::domain::provider::{ProviderKind, ProviderProfile, ProviderStatus};
use crate::domain::provider_model::ProviderModel;
use crate::error::{ApiError, ErrorCode};
use crate::store::postgres::model_clusters as cluster_store;
use crate::store::postgres::model_directory as directory_store;
use crate::store::postgres::model_grants as grant_store;
use crate::store::postgres::models as model_store;
use crate::store::postgres::provider_models as provider_model_store;
use crate::store::postgres::providers as provider_store;
use crate::store::TenantScope;

/// `GET /models/directory`: every way a model reaches an agent here.
///
/// Usable rows come first (ME2), then by origin and name, so the console can
/// render the list without sorting; the filter is applied after the merge,
/// because an external and a local row of one model are different answers.
pub async fn directory(
    ctx: &ServiceContext,
    principal: &Principal,
    filter: &DirectoryFilter,
) -> Result<Vec<DirectoryModel>, ApiError> {
    require(principal, Permission::ModelRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;

    let catalog = model_store::list_catalog(&mut scope, &Default::default())
        .await
        .map_err(ApiError::from)?;
    let installs = directory_store::installed(&mut scope)
        .await
        .map_err(ApiError::from)?;
    let profiles = provider_store::list(&mut scope).await.map_err(ApiError::from)?;
    let scanned = provider_model_store::list(&mut scope)
        .await
        .map_err(ApiError::from)?;
    let clusters = cluster_store::list(&mut scope)
        .await
        .map_err(ApiError::from)?;
    let usage: HashMap<String, GrantUsage> = directory_store::grant_usage(&mut scope)
        .await
        .map_err(ApiError::from)?
        .into_iter()
        .collect();
    scope.commit().await.map_err(ApiError::from)?;

    let rows = merge(
        &catalog,
        &installs,
        &profiles,
        &scanned,
        &clusters,
        &usage,
    );
    Ok(rows.into_iter().filter(|row| filter.matches(row)).collect())
}

/// Merge the facts into one row per origin.
fn merge(
    catalog: &[crate::domain::model::Model],
    installs: &[directory_store::InstalledModel],
    profiles: &[ProviderProfile],
    scanned: &[ProviderModel],
    clusters: &[ModelCluster],
    usage: &HashMap<String, GrantUsage>,
) -> Vec<DirectoryModel> {
    let catalog_by_key: HashMap<&str, &crate::domain::model::Model> =
        catalog.iter().map(|model| (model.key.as_str(), model)).collect();
    let profile_by_id: HashMap<Uuid, &ProviderProfile> =
        profiles.iter().map(|profile| (profile.id, profile)).collect();

    let mut rows = Vec::new();

    // Local: one row per catalogue key, however many nodes serve it.
    let mut local: BTreeMap<&str, Vec<&directory_store::InstalledModel>> = BTreeMap::new();
    for install in installs {
        local
            .entry(install.model_key.as_str())
            .or_default()
            .push(install);
    }
    for (key, nodes) in &local {
        let usable = nodes
            .iter()
            .any(|install| install.state == "installed" && install.enabled);
        let mut names: Vec<String> = nodes.iter().map(|install| install.node.clone()).collect();
        names.sort();
        names.dedup();
        rows.push(DirectoryModel {
            model_id: (*key).to_string(),
            display_name: catalog_by_key
                .get(key)
                .map(|model| model.name.clone())
                .unwrap_or_else(|| (*key).to_string()),
            origin: ModelOrigin::Local,
            provider: None,
            provider_profile_id: nodes
                .iter()
                .find_map(|install| install.provider_profile_id),
            upstream_model: None,
            nodes: names,
            cluster_id: None,
            strategy: None,
            state: if usable {
                DirectoryState::Usable
            } else {
                DirectoryState::NotServing
            },
            usable,
            grants: usage.get(*key).copied().unwrap_or_default(),
            last_seen_at: None,
        });
    }

    // External: one row per provider profile and model id it reported.
    let mut external: BTreeMap<(Uuid, &str), &ProviderModel> = BTreeMap::new();
    for model in scanned {
        external
            .entry((model.provider_profile_id, model.model_id.as_str()))
            .or_insert(model);
    }
    for ((profile_id, model_id), seen) in &external {
        let Some(profile) = profile_by_id.get(profile_id) else {
            continue;
        };
        // A local profile serves an install; that model is already a local row.
        if matches!(
            profile.kind,
            ProviderKind::LocalVllm | ProviderKind::LocalOpenaiCompatible
        ) || profile.model_install_id.is_some()
        {
            continue;
        }
        let usable = profile.status == ProviderStatus::Reachable;
        rows.push(DirectoryModel {
            model_id: (*model_id).to_string(),
            display_name: (*model_id).to_string(),
            origin: ModelOrigin::External,
            provider: Some(profile.name.clone()),
            provider_profile_id: Some(*profile_id),
            upstream_model: Some((*model_id).to_string()),
            nodes: Vec::new(),
            cluster_id: None,
            strategy: None,
            state: if usable {
                DirectoryState::Usable
            } else {
                DirectoryState::NotServing
            },
            usable,
            grants: usage.get(*model_id).copied().unwrap_or_default(),
            last_seen_at: Some(seen.last_seen_at),
        });
    }

    // Virtual: the cluster's name is the model name the agent uses.
    for cluster in clusters {
        let usable = cluster.healthy_members > 0;
        rows.push(DirectoryModel {
            model_id: cluster.name.clone(),
            display_name: cluster.name.clone(),
            origin: ModelOrigin::Virtual,
            provider: None,
            provider_profile_id: cluster.provider_profile_id,
            upstream_model: None,
            nodes: cluster
                .members
                .iter()
                .filter_map(|member| member.node.clone())
                .collect(),
            cluster_id: Some(cluster.id),
            strategy: Some(cluster.strategy),
            state: if usable {
                DirectoryState::Usable
            } else {
                DirectoryState::NotServing
            },
            usable,
            grants: usage.get(&cluster.name).copied().unwrap_or_default(),
            last_seen_at: None,
        });
    }

    // Catalogue: what nobody serves here. A key that is installed or reported by
    // a provider is already a row above; repeating it as "not installed" would
    // make the same model appear twice with a contradicting state (ME2).
    let served: HashSet<&str> = local
        .keys()
        .copied()
        .chain(external.keys().map(|(_, model_id)| *model_id))
        .collect();
    for model in catalog {
        if served.contains(model.key.as_str()) {
            continue;
        }
        rows.push(DirectoryModel {
            model_id: model.key.clone(),
            display_name: model.name.clone(),
            origin: ModelOrigin::Catalog,
            provider: None,
            provider_profile_id: None,
            upstream_model: None,
            nodes: Vec::new(),
            cluster_id: None,
            strategy: None,
            state: DirectoryState::NotInstalled,
            usable: false,
            grants: usage.get(&model.key).copied().unwrap_or_default(),
            last_seen_at: None,
        });
    }

    rows.sort_by(|left, right| {
        (!left.usable, origin_rank(left.origin), &left.model_id)
            .cmp(&(!right.usable, origin_rank(right.origin), &right.model_id))
    });
    rows
}

/// The order of equal-usability rows: local first, then virtual, external, catalogue.
fn origin_rank(origin: ModelOrigin) -> u8 {
    match origin {
        ModelOrigin::Local => 0,
        ModelOrigin::Virtual => 1,
        ModelOrigin::External => 2,
        ModelOrigin::Catalog => 3,
    }
}

/// `GET /users/me/models`: the shelf of the caller.
///
/// The rows are the grants that reach the caller: the environment's releases,
/// their own, and the ones placed in a sandbox they own. The narrowest scope for
/// one model name wins, which is the same rule a sandbox applies (ADR 0056), so
/// the shelf cannot promise a model the sandbox would not get.
pub async fn my_models(
    ctx: &ServiceContext,
    principal: &Principal,
) -> Result<Vec<crate::domain::model_grant::EffectiveModel>, ApiError> {
    require(principal, Permission::SandboxRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let grants = grant_store::list(&mut scope, None, None)
        .await
        .map_err(ApiError::from)?;
    let sandboxes = directory_store::sandboxes(&mut scope)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;

    let mine: HashSet<Uuid> = sandboxes
        .into_iter()
        .filter(|sandbox| sandbox.owner_user_id == Some(principal.user_id))
        .map(|sandbox| sandbox.id)
        .collect();
    let applicable: Vec<ModelGrant> = grants
        .into_iter()
        .filter(|grant| match grant.scope.as_str() {
            "environment" => true,
            "user" => grant.user_id == Some(principal.user_id),
            "sandbox" => grant.sandbox_id.is_some_and(|id| mine.contains(&id)),
            _ => false,
        })
        .collect();
    Ok(effective(&applicable))
}

/// `GET /environment/model-access/preview`: what a switch would cost (ME1).
///
/// Switching to `released` removes the gateway key from every sandbox without a
/// grant, so the preview names each sandbox that would lose models, what it
/// keeps and what it loses. Switching to `open` loses nothing and returns an
/// empty list; the value is still echoed so a client can render the decision.
pub async fn model_access_preview(
    ctx: &ServiceContext,
    principal: &Principal,
    requested: Option<ModelAccess>,
) -> Result<ModelAccessPreview, ApiError> {
    require(principal, Permission::EnvironmentManage)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let current = directory_store::model_access(&mut scope)
        .await
        .map_err(ApiError::from)?;
    let target = requested.unwrap_or_else(|| current.toggled());

    let mut losing = Vec::new();
    if current == ModelAccess::Open && target == ModelAccess::Released {
        let gateway = gateway_models(&mut scope).await?;
        let grants = grant_store::list(&mut scope, None, None)
            .await
            .map_err(ApiError::from)?;
        let sandboxes = directory_store::sandboxes(&mut scope)
            .await
            .map_err(ApiError::from)?;
        for sandbox in sandboxes {
            let applicable: Vec<ModelGrant> = grants
                .iter()
                .filter(|grant| match grant.scope.as_str() {
                    "environment" => true,
                    "user" => grant.user_id == sandbox.owner_user_id,
                    "sandbox" => grant.sandbox_id == Some(sandbox.id),
                    _ => false,
                })
                .cloned()
                .collect();
            let kept: Vec<String> = effective(&applicable)
                .into_iter()
                .map(|model| model.model_name)
                .collect();
            let lost: Vec<String> = gateway
                .iter()
                .filter(|model| !kept.contains(model))
                .cloned()
                .collect();
            if !lost.is_empty() {
                losing.push(SandboxModelLoss {
                    sandbox_id: sandbox.id,
                    name: sandbox.name,
                    owner: sandbox.owner,
                    kept,
                    lost,
                });
            }
        }
    }
    scope.commit().await.map_err(ApiError::from)?;

    Ok(ModelAccessPreview {
        current,
        target,
        sandboxes_losing: losing,
    })
}

/// The models the gateway hands out when a sandbox has no grant.
///
/// A provider profile that serves local installs is not a gateway; its models
/// are already local rows. Only profiles that answer `/models` and hand out a
/// key can widen a sandbox's list.
async fn gateway_models(scope: &mut TenantScope<'_>) -> Result<Vec<String>, ApiError> {
    let profiles = provider_store::list(scope).await.map_err(ApiError::from)?;
    let mut models: Vec<String> = Vec::new();
    for profile in profiles {
        if matches!(
            profile.kind,
            ProviderKind::LocalVllm | ProviderKind::LocalOpenaiCompatible
        ) || profile.model_install_id.is_some()
        {
            continue;
        }
        if profile.status != ProviderStatus::Reachable {
            continue;
        }
        if let Some(model) = &profile.model {
            models.push(model.clone());
        }
        for scanned in provider_model_store::list_for_profile(scope, profile.id)
            .await
            .map_err(ApiError::from)?
        {
            models.push(scanned.model_id);
        }
    }
    models.sort();
    models.dedup();
    Ok(models)
}

/// `POST /providers/scan`: ask every profile what it offers and store the answer.
///
/// MS1 implements this: the scan replaces `provider_models` per profile, stamps
/// `models_scanned_at` (or `models_scan_error`) and clears `upstream_gone_at`
/// where a model is offered again.
pub async fn scan_providers(ctx: &ServiceContext, principal: &Principal) -> Result<(), ApiError> {
    require(principal, Permission::ProviderWrite)?;
    let _ = ctx;
    Err(ApiError::not_implemented("Scanning providers"))
}

/// `PATCH /model-grants/{id}`: change one release's decisions.
///
/// MP1 implements this; it owns the scope rules (an administrator for an
/// environment or user grant, the owner for a sandbox grant).
pub async fn update_grant(
    ctx: &ServiceContext,
    principal: &Principal,
    id: Uuid,
    change: &ModelGrantUpdate,
) -> Result<ModelGrant, ApiError> {
    require(principal, Permission::ModelInstall)?;
    change.validate().map_err(ApiError::validation)?;
    let _ = (ctx, id);
    Err(ApiError::not_implemented("Changing a model release"))
}

/// `POST /model-grants/bulk`: release several models to several users at once.
///
/// MP1 implements this. It creates one grant per model and recipient and never
/// widens a caller's own rights.
pub async fn bulk_release(
    ctx: &ServiceContext,
    principal: &Principal,
    release: &BulkRelease,
) -> Result<serde_json::Value, ApiError> {
    if principal.role != crate::domain::auth::Role::Admin {
        return Err(ApiError::forbidden("model.grant"));
    }
    release.validate().map_err(ApiError::validation)?;
    let _ = ctx;
    Err(ApiError::not_implemented("Releasing models in bulk"))
}

/// `PUT /environment/model-access`: move the switch (ME1).
///
/// ML1/MP2 implement it together with the console's confirmation dialog; the
/// preview above is what that dialog shows.
pub async fn set_model_access(
    ctx: &ServiceContext,
    principal: &Principal,
    access: ModelAccess,
) -> Result<ModelAccess, ApiError> {
    require(principal, Permission::EnvironmentManage)?;
    let _ = (ctx, access);
    Err(ApiError::not_implemented("Changing model access"))
}

/// A grant's upstream model name, as a directory row names it.
///
/// The directory and a grant must agree on the identity: a grant without
/// `upstream_model` uses its model name, which is also what the accounting
/// proxy forwards.
pub fn grant_upstream(grant: &ModelGrant) -> &str {
    grant
        .upstream_model
        .as_deref()
        .unwrap_or(grant.model_name.as_str())
}

/// A model that a scan has not seen for a while is not silently forgotten.
///
/// The stamp exists for the console (`upstream_gone_at`); a read that needs the
/// verdict uses this instead of comparing timestamps in the UI.
pub fn upstream_gone(grant: &ModelGrant, now: DateTime<Utc>) -> bool {
    grant
        .upstream_gone_at
        .is_some_and(|stamp| stamp <= now)
}

/// The error for a cluster delete that would take its releases with it.
pub fn grant_conflict(grants: &[ModelGrant]) -> ApiError {
    let names: Vec<String> = grants.iter().map(|grant| grant.model_name.clone()).collect();
    ApiError::conflict(
        ErrorCode::MODEL_GRANT_IN_USE,
        format!(
            "The model is still released to {}. Revoke the release first.",
            names.join(", ")
        ),
    )
}
