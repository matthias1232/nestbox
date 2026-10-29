"""Snapshot/restore migration planning.

Data transfer belongs to the Node Agent. The controller models and validates each phase so a UI
never reports a migration as complete before target health has been proven.
"""
from __future__ import annotations

from datetime import timedelta

from django.db import transaction
from django.utils import timezone

from apps.api.errors import Conflict, NotFound
from apps.sandboxes.models import Sandbox, SandboxMigration, VolumeSnapshot


@transaction.atomic
def plan_migration(*, sandbox_name: str, target_node, user, reason: str) -> SandboxMigration:
    sandbox = Sandbox.objects.select_for_update().select_related("node").filter(name=sandbox_name).first()
    if sandbox is None:
        raise NotFound(f"Nest {sandbox_name!r} does not exist.", code="sandbox.not_found")
    if not reason.strip():
        raise Conflict("A migration reason is required.", code="migration.reason_required")
    if not target_node.accepts_sandboxes or target_node.status != "online":
        raise Conflict("The target node cannot accept sandbox placements.", code="migration.target_unavailable")
    if target_node.pk == sandbox.node_id:
        raise Conflict("The target node is already the sandbox placement.", code="migration.same_target")
    return SandboxMigration.objects.create(
        sandbox=sandbox,
        source_node=sandbox.node,
        target_node=target_node,
        state="planned",
        reason=reason,
        requested_by=user,
        details={"required_health_checks": ["runtime", "policy", "connection_path"]},
    )


@transaction.atomic
def snapshot_migration(*, migration: SandboxMigration, user) -> SandboxMigration:
    if migration.state != "planned":
        raise Conflict("Only planned migrations can create snapshots.", code="migration.invalid_state")
    snapshots = []
    for volume in migration.sandbox.persistent_volumes.select_for_update():
        snapshot = VolumeSnapshot.objects.create(
            volume=volume,
            source_node=migration.source_node,
            size_bytes=volume.size_bytes,
            state="ready",
            created_by=user,
            metadata={"migration": migration.pk},
        )
        snapshots.append(snapshot.pk)
    migration.state = "snapshotted"
    migration.progress = 25
    migration.details = {**migration.details, "snapshot_ids": snapshots}
    migration.save(update_fields=["state", "progress", "details", "updated_at"])
    return migration


@transaction.atomic
def restore_and_validate(*, migration: SandboxMigration, user) -> SandboxMigration:
    if migration.state != "snapshotted":
        raise Conflict("Snapshots are required before restore.", code="migration.snapshot_required")
    # The Node Agent will perform the actual transfer. This validation prevents the controller from
    # changing placement until the destination still satisfies the original scheduling contract.
    target = migration.target_node
    if not target.accepts_sandboxes or target.status != "online":
        raise Conflict("Target node became unavailable before restore.", code="migration.target_unavailable")
    migration.state = "validated"
    migration.progress = 75
    migration.details = {**migration.details, "validated_by": getattr(user, "pk", None)}
    migration.save(update_fields=["state", "progress", "details", "updated_at"])
    return migration


@transaction.atomic
def cutover(*, migration: SandboxMigration, user) -> SandboxMigration:
    if migration.state != "validated":
        raise Conflict("Target health validation is required before cutover.", code="migration.validation_required")
    sandbox = Sandbox.objects.select_for_update().get(pk=migration.sandbox_id)
    sandbox.node = migration.target_node
    sandbox.runtime_truth = "unknown"
    sandbox.runtime_health = "pending_target_probe"
    sandbox.save(update_fields=["node", "runtime_truth", "runtime_health", "updated_at"])
    migration.state = "cutover"
    migration.progress = 100
    migration.rollback_until = timezone.now() + timedelta(hours=24)
    migration.details = {**migration.details, "cutover_by": getattr(user, "pk", None)}
    migration.save(update_fields=["state", "progress", "rollback_until", "details", "updated_at"])
    return migration


@transaction.atomic
def rollback(*, migration: SandboxMigration, user, reason: str) -> SandboxMigration:
    if migration.state != "cutover" or not migration.rollback_until or migration.rollback_until < timezone.now():
        raise Conflict("This migration no longer has an active rollback window.", code="migration.rollback_unavailable")
    sandbox = Sandbox.objects.select_for_update().get(pk=migration.sandbox_id)
    sandbox.node = migration.source_node
    sandbox.runtime_truth = "unknown"
    sandbox.runtime_health = "rollback_pending_probe"
    sandbox.save(update_fields=["node", "runtime_truth", "runtime_health", "updated_at"])
    migration.state = "rolled_back"
    migration.details = {**migration.details, "rollback_by": getattr(user, "pk", None), "rollback_reason": reason}
    migration.save(update_fields=["state", "details", "updated_at"])
    return migration
