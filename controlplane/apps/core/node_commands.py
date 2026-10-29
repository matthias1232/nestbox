"""Safe Node Agent command queue services."""
from __future__ import annotations

from django.db import transaction
from django.utils import timezone

from apps.api.errors import Conflict, NotFound
from apps.core.models import Node, NodeCommand


@transaction.atomic
def claim_next(*, node: Node) -> NodeCommand | None:
    command = (
        NodeCommand.objects.select_for_update(skip_locked=True)
        .filter(node=node, state="queued")
        .order_by("created_at")
        .first()
    )
    if command is None:
        return None
    command.state = "claimed"
    command.claimed_at = timezone.now()
    command.save(update_fields=["state", "claimed_at", "updated_at"])
    return command


@transaction.atomic
def complete(*, node: Node, command_id: int, ok: bool, result: dict | None = None, error: str = "") -> NodeCommand:
    command = NodeCommand.objects.select_for_update().filter(pk=command_id, node=node).first()
    if command is None:
        raise NotFound("Node command does not exist.", code="node.command_not_found")
    if command.state != "claimed":
        raise Conflict("Only a claimed node command can be completed.", code="node.command_invalid_state")
    command.state = "succeeded" if ok else "failed"
    command.result = result or {}
    command.error = error[:500]
    command.completed_at = timezone.now()
    command.save(update_fields=["state", "result", "error", "completed_at", "updated_at"])
    _apply_model_result(command=command, ok=ok, result=result or {}, error=error)
    _apply_library_result(command=command, ok=ok, result=result or {}, error=error)
    return command


def _apply_model_result(*, command: NodeCommand, ok: bool, result: dict, error: str) -> None:
    """Reflect bounded Node Agent results in controller state without trusting arbitrary fields."""
    if not command.kind.startswith("model_"):
        return
    deployment_name = str(command.input.get("deployment") or "")
    if not deployment_name:
        return
    from apps.core.models import ModelDeployment

    deployment = ModelDeployment.objects.filter(name=deployment_name, node=command.node).first()
    if deployment is None or command.kind == "model_metrics":
        return
    endpoint = deployment.endpoint
    if ok:
        states = {"model_install": "installed", "model_start": "running", "model_stop": "stopped",
                  "model_apply_config": "running", "model_probe": str(result.get("state") or deployment.state)}
        deployment.state = states.get(command.kind, deployment.state)
        deployment.last_error = ""
        if endpoint and command.kind in {"model_start", "model_apply_config", "model_probe"}:
            endpoint.health = "healthy" if deployment.state == "running" else "unknown"
            endpoint.endpoint = str(result.get("endpoint") or endpoint.endpoint)
            endpoint.save(update_fields=["health", "endpoint", "updated_at"])
    else:
        deployment.state = "installed_but_unschedulable" if command.kind == "model_install" and deployment.force_install else "failed"
        deployment.last_error = error[:500]
        if endpoint:
            endpoint.health = "failed"
            endpoint.save(update_fields=["health", "updated_at"])
    deployment.save(update_fields=["state", "last_error", "updated_at"])


def _apply_library_result(*, command: NodeCommand, ok: bool, result: dict, error: str) -> None:
    """Reflect bounded CUDA-X installation outcomes, including unsupported-hardware installs."""
    if command.kind not in {"cuda_install", "cuda_remove"}:
        return
    from apps.core.models import NodeLibraryInstallation

    installation = NodeLibraryInstallation.objects.filter(
        pk=command.input.get("installation"), node=command.node
    ).first()
    if installation is None:
        return
    if command.kind == "cuda_remove":
        installation.state = "removed" if ok else "failed"
    elif ok:
        installation.state = "installed" if not installation.assessment.get("warnings") else "installed_but_unsupported"
        installation.installed_at = timezone.now()
    else:
        installation.state = "failed"
    installation.last_error = "" if ok else error[:500]
    installation.save(update_fields=["state", "last_error", "installed_at", "updated_at"])
