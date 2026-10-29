"""Nest lifecycle.

Thin orchestration: the controller owns desired state, the OpenShell adapter owns execution.
"""
from __future__ import annotations

from django.db import transaction

from apps.agentpacks.models import AgentPack
from apps.api.errors import Conflict, NotFound, RuntimeUnavailable
from apps.openshell.adapter import get_adapter
from apps.sandboxes.models import Sandbox, SandboxTemplate


@transaction.atomic
def create_sandbox(*, user, name: str, template: SandboxTemplate | None = None,
                    agent_pack_key: str = "", workspace: str = "default", image: str = "",
                    port: int = 0, spec: dict | None = None, configuration: dict | None = None,
                    policy=None, node=None, model_endpoint=None) -> Sandbox:
    if Sandbox.objects.filter(name=name).exists():
        raise Conflict(f"A nest named {name!r} already exists.", code="sandbox.name_taken")

    from apps.core.nest_sections import validate_spec

    spec_configuration = validate_spec(spec or {})
    if node is not None and (not node.accepts_sandboxes or node.status != "online"):
        raise Conflict("The selected node cannot accept sandbox placements.", code="sandbox.node_unavailable")
    if model_endpoint is not None and (
        not model_endpoint.node.accepts_models or model_endpoint.health not in {"healthy", "ready"}
    ):
        raise Conflict("The selected model endpoint is not healthy on a model worker.", code="sandbox.model_unavailable")
    pack_key = agent_pack_key or (template.agent_pack_key if template else "")
    pack = AgentPack.objects.filter(key=pack_key).first() if pack_key else None
    runtime_configuration = pack_configuration(pack, configuration)
    sandbox = Sandbox.objects.create(
        name=name,
        template=template,
        agent_pack_key=pack_key,
        workspace=workspace,
        image=image or (pack.image_ref if pack else "") or (template.agent_pack_key if template else ""),
        state="pending",
        port=port,
        spec=spec_configuration,
        configuration=runtime_configuration,
        policy=policy,
        node=node,
        model_endpoint=model_endpoint,
        created_by=user,
    )
    # Create the privacy boundary before a runtime identifier or any egress-capable
    # workload exists. A sandbox never starts life without a strict DLP baseline.
    from apps.network.privacy import ensure_sandbox_policy

    ensure_sandbox_policy(sandbox)
    result = get_adapter().create_sandbox(
        name=name, image=sandbox.image, workspace=workspace, pack_key=pack_key
    )
    if result.get("ok"):
        sandbox.openshell_id = result.get("id", "")
        sandbox.overlay_ip = result.get("overlay_ip") or sandbox.overlay_ip
        sandbox.state = result.get("state", "running")
        sandbox.last_error = ""
        sandbox.runtime_truth = "simulated" if result.get("simulated") else ("probed" if result.get("probed") else "unknown")
        sandbox.runtime_health = "healthy" if result.get("probed") else ("simulated" if result.get("simulated") else "unknown")
    else:
        sandbox.state = "failed" if result.get("reason") == "error" else "pending"
        sandbox.last_error = result.get("reason", "")[:500]
        sandbox.runtime_truth = "degraded"
        sandbox.runtime_health = "unavailable"
    sandbox.save()
    return sandbox


def pack_configuration(pack: AgentPack | None, supplied: dict | None) -> dict:
    """Merge data-only pack defaults with an operator's nest configuration.

    This is controller metadata, not an attempt to translate configuration into unsupported
    gateway features. In particular, host or filesystem mounts are intentionally unavailable.
    """
    if supplied is not None and not isinstance(supplied, dict):
        raise Conflict("Nest configuration must be an object.", code="sandbox.invalid_configuration")
    result = dict(pack.defaults) if pack and isinstance(pack.defaults, dict) else {}
    result.update(supplied or {})
    forbidden = {key for key in result if key.lower() in {"mount", "mounts", "volumes"}}
    if forbidden:
        raise Conflict("Mount configuration is not supported.", code="sandbox.mounts_unsupported")
    return result


def start_sandbox(name: str) -> Sandbox:
    """Apply the assigned policy before making a stopped nest runnable in controller state."""
    sandbox = Sandbox.objects.select_related("policy").filter(name=name).first()
    if sandbox is None:
        raise NotFound(f"Nest {name!r} does not exist.", code="sandbox.not_found")
    if sandbox.policy is None:
        raise Conflict("Assign a policy before starting this nest.", code="sandbox.policy_required")
    if not sandbox.policy.is_active:
        raise Conflict("The assigned policy is inactive.", code="sandbox.policy_inactive")
    result = get_adapter().set_policy(sandbox.openshell_id or sandbox.name, sandbox.policy.yaml_text)
    if not result.get("ok"):
        raise Conflict("The assigned policy could not be applied.", code="sandbox.policy_apply_failed")
    sandbox.state = "running"
    sandbox.last_error = ""
    sandbox.runtime_truth = "simulated" if result.get("simulated") else ("probed" if result.get("probed") else "unknown")
    sandbox.runtime_health = "simulated" if result.get("simulated") else ("healthy" if result.get("probed") else "unverified")
    sandbox.save(update_fields=["state", "last_error", "runtime_truth", "runtime_health", "updated_at"])
    return sandbox


def stop_sandbox(name: str) -> Sandbox:
    sandbox = Sandbox.objects.filter(name=name).first()
    if sandbox is None:
        raise NotFound(f"Nest {name!r} does not exist.", code="sandbox.not_found")
    get_adapter().stop_sandbox(sandbox.openshell_id or sandbox.name)
    sandbox.state = "stopped"
    sandbox.save(update_fields=["state", "updated_at"])
    return sandbox


def restart_sandbox(name: str) -> Sandbox:
    """Restart a sandbox through the adapter and make the observed state explicit."""
    sandbox = Sandbox.objects.filter(name=name).first()
    if sandbox is None:
        raise NotFound(f"Nest {name!r} does not exist.", code="sandbox.not_found")
    result = get_adapter().restart_sandbox(sandbox.openshell_id or sandbox.name)
    if not result.get("ok"):
        sandbox.state = "failed"
        sandbox.runtime_truth = "degraded"
        sandbox.runtime_health = "unavailable"
        sandbox.last_error = result.get("reason", "restart_failed")[:500]
    else:
        sandbox.state = result.get("state", "running")
        sandbox.runtime_truth = "simulated" if result.get("simulated") else ("probed" if result.get("probed") else "unknown")
        sandbox.runtime_health = "simulated" if result.get("simulated") else ("healthy" if result.get("probed") else "unverified")
        sandbox.last_error = ""
    sandbox.save(update_fields=["state", "runtime_truth", "runtime_health", "last_error", "updated_at"])
    return sandbox


def delete_sandbox(name: str) -> None:
    """Destroy runtime state first, then remove controller state only on success."""
    sandbox = Sandbox.objects.filter(name=name).first()
    if sandbox is None:
        raise NotFound(f"Nest {name!r} does not exist.", code="sandbox.not_found")
    result = get_adapter().delete_sandbox(sandbox.openshell_id or sandbox.name)
    if not result.get("ok"):
        raise Conflict("The sandbox runtime could not be deleted.", code="sandbox.delete_failed")
    sandbox.delete()


def reconcile_runtime() -> dict[str, int]:
    """Reconcile controller rows with the active adapter without inventing missing runtime state."""
    adapter = get_adapter()
    capabilities = getattr(adapter, "capabilities", {"runtime_inventory": True})
    if not capabilities.get("runtime_inventory"):
        raise RuntimeUnavailable(
            "The active OpenShell adapter cannot report runtime inventory.",
            code="runtime.inventory_unavailable",
        )
    runtime_rows = {
        str(row.get("name") or row.get("id")): row
        for row in adapter.list_sandboxes()
        if row.get("name") or row.get("id")
    }
    updated = degraded = 0
    for sandbox in Sandbox.objects.exclude(state="deleted"):
        identifier = sandbox.openshell_id or sandbox.name
        observed = runtime_rows.get(sandbox.name) or runtime_rows.get(identifier)
        if observed is None:
            if sandbox.state == "running" and sandbox.runtime_truth != "simulated":
                sandbox.runtime_truth = "degraded"
                sandbox.runtime_health = "runtime_not_reported"
                sandbox.last_error = "The active runtime did not report this sandbox."
                sandbox.save(update_fields=["runtime_truth", "runtime_health", "last_error", "updated_at"])
                degraded += 1
            continue
        state = observed.get("state", "unknown")
        next_state = "running" if state in {"running", "ready"} else "stopped" if state in {"stopped", "suspended"} else "failed"
        health = "healthy" if next_state == "running" else "unavailable"
        error = str(observed.get("ready_message") or "")[:500]
        if (sandbox.state, sandbox.runtime_truth, sandbox.runtime_health, sandbox.last_error) != (
            next_state, "probed", health, error
        ):
            sandbox.state = next_state
            sandbox.runtime_truth = "probed"
            sandbox.runtime_health = health
            sandbox.last_error = error
            sandbox.save(update_fields=["state", "runtime_truth", "runtime_health", "last_error", "updated_at"])
            updated += 1
    return {"updated": updated, "degraded": degraded, "observed": len(runtime_rows)}
