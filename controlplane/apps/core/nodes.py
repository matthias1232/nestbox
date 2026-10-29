"""Node enrollment and capability services."""
from __future__ import annotations

import hashlib
import secrets
from datetime import timedelta

from django.utils import timezone

from apps.api.errors import Conflict, NotFound
from apps.core.models import Cluster, Node, NodeEnrollment


def create_enrollment(*, node_name: str, cluster: Cluster | None, kind: str, user,
                      expires_in_minutes: int = 30) -> tuple[NodeEnrollment, str]:
    """Create a one-time token; only its digest is stored."""
    token = secrets.token_urlsafe(32)
    enrollment = NodeEnrollment.objects.create(
        node_name=node_name,
        cluster=cluster,
        kind=kind,
        token_hash=hashlib.sha256(token.encode()).hexdigest(),
        expires_at=timezone.now() + timedelta(minutes=expires_in_minutes),
        created_by=user,
    )
    return enrollment, token


def redeem_enrollment(*, token: str, hostname: str = "", capabilities: dict | None = None) -> Node:
    """Redeem an enrollment exactly once and return a node awaiting validation."""
    digest = hashlib.sha256(token.encode()).hexdigest()
    enrollment = NodeEnrollment.objects.filter(token_hash=digest).select_related("cluster").first()
    if enrollment is None or not enrollment.is_usable:
        raise Conflict("Enrollment token is invalid, expired or already used.", code="node.enrollment_invalid")
    if Node.objects.filter(name=enrollment.node_name).exists():
        raise Conflict("A node with this enrollment name already exists.", code="node.name_taken")
    node = Node.objects.create(
        name=enrollment.node_name,
        cluster=enrollment.cluster,
        hostname=hostname,
        kind=enrollment.kind,
        status="pending_validation",
        is_local=False,
        accepts_sandboxes=enrollment.kind in {"control", "sandbox_worker"},
        accepts_models=enrollment.kind == "model_worker",
        capabilities=capabilities or {},
    )
    enrollment.redeemed_at = timezone.now()
    enrollment.save(update_fields=["redeemed_at"])
    return node


def issue_agent_token(*, node: Node) -> str:
    """Rotate and return a node credential once; only the digest remains in the database."""
    token = secrets.token_urlsafe(32)
    node.agent_token_hash = hashlib.sha256(token.encode()).hexdigest()
    node.save(update_fields=["agent_token_hash"])
    return token


def authenticate_agent(*, node: Node, token: str) -> bool:
    return bool(token) and secrets.compare_digest(
        node.agent_token_hash or "", hashlib.sha256(token.encode()).hexdigest()
    )


def heartbeat(*, node_name: str, capabilities: dict | None = None) -> Node:
    node = Node.objects.filter(name=node_name).first()
    if node is None:
        raise NotFound(f"Node {node_name!r} does not exist.", code="node.not_found")
    node.last_seen = timezone.now()
    if capabilities is not None:
        node.capabilities = capabilities
    if node.status == "offline":
        node.status = "online"
    node.save(update_fields=["last_seen", "capabilities", "status"])
    return node
