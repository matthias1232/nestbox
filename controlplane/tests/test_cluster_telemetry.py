"""Contracts for truthful topology, default-deny evidence and remote node enrollment."""
from __future__ import annotations

import pytest
from apps.core.models import Cluster, Node
from apps.network.models import AccessChangeRequest, TelemetryEvent
from apps.network.telemetry import record_event
from apps.policies.models import Policy
from apps.sandboxes.models import PersistentVolume, Sandbox
from django.contrib.auth import get_user_model
from django.contrib.auth.models import Group
from django.utils import timezone
from rest_framework.test import APIClient

pytestmark = pytest.mark.django_db


@pytest.fixture()
def admin_client():
    user = get_user_model().objects.create_user(username="cluster-admin", is_superuser=True)
    client = APIClient()
    client.force_authenticate(user)
    return client, user


def test_node_enrollment_is_one_time_and_creates_pending_remote_worker(admin_client):
    client, _ = admin_client
    cluster = Cluster.objects.create(name="lab")
    response = client.post(
        "/api/v1/nodes/enrollments/",
        {"node_name": "gpu-cloud-01", "cluster": cluster.pk, "kind": "model_worker"},
        format="json",
    )
    assert response.status_code == 201
    token = response.data["token"]

    redeem = APIClient().post(
        "/api/v1/nodes/enroll/", {"token": token, "hostname": "cloud.example"}, format="json"
    )
    assert redeem.status_code == 201
    assert redeem.data["status"] == "pending_validation"
    assert redeem.data["accepts_models"] is True
    assert redeem.data["accepts_sandboxes"] is False
    assert APIClient().post("/api/v1/nodes/enroll/", {"token": token}, format="json").status_code == 409


def test_direct_node_access_requires_validation_and_an_explicit_allowlist(admin_client):
    client, _ = admin_client
    node = Node.objects.create(name="direct-worker", status="pending_validation", is_local=False)
    before_validation = client.post(
        f"/api/v1/nodes/{node.name}/direct-access/",
        {"direct_address": "203.0.113.10", "direct_ports": [22022], "allowed_source_cidrs": ["198.51.100.3/32"], "reason": "Debug access."},
        format="json",
    )
    assert before_validation.status_code == 409
    validated = client.post(
        f"/api/v1/nodes/{node.name}/validation/", {"status": "online", "reason": "Agent capability check passed."}, format="json"
    )
    assert validated.status_code == 200
    direct = client.post(
        f"/api/v1/nodes/{node.name}/direct-access/",
        {"direct_address": "203.0.113.10", "direct_ports": [22022], "allowed_source_cidrs": ["198.51.100.3/32"], "reason": "Debug access."},
        format="json",
    )
    assert direct.status_code == 200
    assert direct.data["connection_mode"] == "direct_node"
    assert direct.data["allowed_source_cidrs"] == ["198.51.100.3/32"]


def test_node_command_queue_is_whitelisted_and_agent_authenticated(admin_client):
    client, _ = admin_client
    from apps.core.nodes import issue_agent_token

    node = Node.objects.create(name="command-node", status="online")
    token = issue_agent_token(node=node)
    queued = client.post(f"/api/v1/nodes/{node.name}/commands/", {"kind": "hardware_probe"}, format="json")
    assert queued.status_code == 201
    invalid = client.post(f"/api/v1/nodes/{node.name}/commands/", {"kind": "shell"}, format="json")
    assert invalid.status_code == 400
    agent = APIClient()
    claimed = agent.post(f"/api/v1/nodes/{node.name}/commands/claim/", {}, format="json", HTTP_AUTHORIZATION=f"Bearer {token}")
    assert claimed.status_code == 200
    assert claimed.data["kind"] == "hardware_probe"
    completed = agent.post(
        f"/api/v1/nodes/{node.name}/commands/{claimed.data['id']}/complete/",
        {"ok": True, "result": {"gpu": "none"}}, format="json", HTTP_AUTHORIZATION=f"Bearer {token}",
    )
    assert completed.status_code == 200
    assert completed.data["state"] == "succeeded"


def test_node_agent_runtime_config_only_contains_its_assigned_sandboxes(admin_client):
    client, _ = admin_client
    from apps.core.nodes import issue_agent_token

    node = Node.objects.create(name="config-node", status="online")
    other = Node.objects.create(name="other-config-node", status="online")
    token = issue_agent_token(node=node)
    policy = Policy.objects.create(name="node-config-policy", yaml_text="network_policies: {}\n")
    Sandbox.objects.create(name="assigned-config", node=node, policy=policy, enforcement_mode="strict")
    Sandbox.objects.create(name="unassigned-config", node=other, policy=policy)
    response = client.get(
        f"/api/v1/nodes/{node.name}/runtime-config/", HTTP_AUTHORIZATION=f"Bearer {token}"
    )
    assert response.status_code == 200
    assert [row["name"] for row in response.data] == ["assigned-config"]
    assert response.data[0]["policy_name"] == policy.name


def test_sandbox_placement_rejects_unhealthy_worker_or_model_endpoint(admin_client, monkeypatch):
    client, _ = admin_client
    from apps.core.models import ModelEndpoint

    unavailable = Node.objects.create(name="offline-worker", status="offline", accepts_sandboxes=True)
    response = client.post("/api/v1/sandboxes/", {"name": "reject-worker", "node": unavailable.pk}, format="json")
    assert response.status_code == 409
    worker = Node.objects.create(name="healthy-worker", status="online", accepts_sandboxes=True)
    model_node = Node.objects.create(name="model-worker", status="online", accepts_models=True, accepts_sandboxes=False)
    endpoint = ModelEndpoint.objects.create(node=model_node, name="local-model", endpoint="http://model:8000/v1", model_key="test", health="failed")
    response = client.post("/api/v1/sandboxes/", {"name": "reject-model", "node": worker.pk, "model_endpoint": endpoint.pk}, format="json")
    assert response.status_code == 409

    class Adapter:
        def create_sandbox(self, **kwargs):
            return {"ok": True, "id": "model-ok", "state": "running", "simulated": True}

    monkeypatch.setattr("apps.sandboxes.services.get_adapter", lambda: Adapter())
    endpoint.health = "healthy"
    endpoint.save(update_fields=["health"])
    accepted = client.post("/api/v1/sandboxes/", {"name": "model-route", "node": worker.pk, "model_endpoint": endpoint.pk}, format="json")
    assert accepted.status_code == 201
    topology = client.get("/api/v1/sandboxes/model-route/topology/")
    assert any(edge["to"] == "model" for edge in topology.data["edges"])


def test_denied_connection_becomes_red_topology_and_minimal_draft(admin_client):
    client, user = admin_client
    node = Node.objects.create(name="local-worker")
    sandbox = Sandbox.objects.create(name="claude-traffic", node=node, state="running")
    policy = Policy.objects.create(name="traffic-policy", yaml_text="network_policies: {}\n")
    sandbox.policy = policy
    sandbox.save(update_fields=["policy"])
    event = TelemetryEvent.objects.create(
        sandbox=sandbox,
        node=node,
        category="policy",
        severity="error",
        correlation_id="request-1",
        component="egress",
        outcome="default_deny",
        host="apibocentraffic.com",
        port=443,
        protocol="https",
        message="The egress policy denied this connection.",
        detail={"Authorization": "Bearer should-never-be-stored"},
        occurred_at=timezone.now(),
    )
    TelemetryEvent.objects.create(
        sandbox=sandbox,
        node=node,
        category="dns",
        severity="info",
        correlation_id="request-1",
        component="resolver",
        outcome="resolved",
        host="apibocentraffic.com",
        message="DNS resolution succeeded.",
        occurred_at=timezone.now(),
    )

    topology = client.get(f"/api/v1/sandboxes/{sandbox.name}/topology/")
    assert topology.status_code == 200
    assert {edge["state"] for edge in topology.data["edges"]} >= {"blocked", "healthy"}
    assert any(target["blocked"] == 1 for target in topology.data["targets"])
    assert any(feature["feature"] == "egress" and feature["blocked"] == 1 for feature in topology.data["feature_matrix"])

    draft = client.post(
        f"/api/v1/access-change-requests/sandboxes/{sandbox.name}/draft/",
        {"source_event": event.pk, "reason": "Need provider API access"},
        format="json",
    )
    assert draft.status_code == 201
    assert draft.data["host"] == "apibocentraffic.com"
    assert draft.data["port"] == 443
    assert draft.data["scope"] == "sandbox"
    assert AccessChangeRequest.objects.get(pk=draft.data["id"]).state == "draft"

    approval = client.post(
        f"/api/v1/access-change-requests/{draft.data['id']}/approve/",
        {"reason": "Reviewed, required for the requested cloud workflow."},
        format="json",
    )
    assert approval.status_code == 200
    assert approval.data["state"] == "approved"
    assert approval.data["approved_by"] == user.pk
    assert approval.data["applied_rule"] is not None
    assert policy.network_rules.filter(pk=approval.data["applied_rule"], endpoint_host="apibocentraffic.com").exists()
    revoke = client.post(
        f"/api/v1/access-change-requests/{draft.data['id']}/revoke/",
        {"reason": "The cloud workflow no longer needs this endpoint."},
        format="json",
    )
    assert revoke.status_code == 200
    assert revoke.data["state"] == "revoked"
    assert not policy.network_rules.filter(pk=approval.data["applied_rule"]).exists()


def test_every_topology_component_has_explainable_drilldown(admin_client):
    client, _ = admin_client
    node = Node.objects.create(name="topology-worker")
    sandbox = Sandbox.objects.create(name="explainable-topology", node=node, state="running")
    TelemetryEvent.objects.create(
        sandbox=sandbox, node=node, category="dns", severity="info", correlation_id="topology-detail",
        component="resolver", outcome="resolved", host="api.example.test", message="Resolved destination.",
        occurred_at=timezone.now(),
    )
    topology = client.get(f"/api/v1/sandboxes/{sandbox.name}/topology/")
    assert topology.status_code == 200
    assert {"agent", "sandbox", "tools", "supervisor", "controlplane", "dns", "privacy", "policy", "gateway", "destinations", "node"} <= {item["id"] for item in topology.data["nodes"]}
    assert all(item["title"] and item["description"] for item in topology.data["nodes"])
    detail = client.get(f"/api/v1/sandboxes/{sandbox.name}/topology/dns/")
    assert detail.status_code == 200
    assert detail.data["component"]["title"] == "DNS resolver"
    assert detail.data["events"][0]["destination"] == "api.example.test"
    tools = client.get(f"/api/v1/sandboxes/{sandbox.name}/topology/tools/")
    assert tools.status_code == 200
    assert "mcp_servers" in tools.data["runtime"]


def test_telemetry_ingest_redacts_credentials(admin_client):
    client, _ = admin_client
    from apps.core.nodes import issue_agent_token

    node = Node.objects.create(name="telemetry-node")
    token = issue_agent_token(node=node)
    sandbox = Sandbox.objects.create(name="redaction")
    response = client.post(
        "/api/v1/telemetry/ingest/",
        {
            "sandbox": sandbox.name,
            "category": "connection",
            "correlation_id": "redact-1",
            "outcome": "deny",
            "host": "api.example.test",
            "message": "blocked",
            "detail": {"api_key": "sk-should-not-persist", "header": "Bearer token-value"},
        },
        format="json",
        HTTP_AUTHORIZATION=f"Bearer {token}",
    )
    assert response.status_code == 201
    event = TelemetryEvent.objects.get(pk=response.data["id"])
    assert event.detail == {"api_key": "[redacted]", "header": "[redacted]"}


def test_node_agent_cannot_ingest_telemetry_for_another_nodes_sandbox(admin_client):
    client, _ = admin_client
    from apps.core.nodes import issue_agent_token

    sender = Node.objects.create(name="telemetry-sender")
    owner = Node.objects.create(name="telemetry-owner")
    token = issue_agent_token(node=sender)
    sandbox = Sandbox.objects.create(name="other-node-sandbox", node=owner)
    response = client.post(
        "/api/v1/telemetry/ingest/",
        {"sandbox": sandbox.name, "node": sender.name, "category": "dns", "correlation_id": "cross-node", "message": "should fail"},
        format="json", HTTP_AUTHORIZATION=f"Bearer {token}",
    )
    assert response.status_code == 403
    assert response.data["error"]["code"] == "node.sandbox_not_assigned"


def test_restart_records_operation_and_marks_simulation(admin_client, monkeypatch):
    client, _ = admin_client
    sandbox = Sandbox.objects.create(name="restartable", openshell_id="sim-1", state="running")

    class Adapter:
        def restart_sandbox(self, identifier):
            assert identifier == "sim-1"
            return {"ok": True, "simulated": True, "state": "running"}

    monkeypatch.setattr("apps.sandboxes.services.get_adapter", lambda: Adapter())
    response = client.post(f"/api/v1/sandboxes/{sandbox.name}/restart/")
    assert response.status_code == 200
    assert response.data["runtime_truth"] == "simulated"
    assert sandbox.operations.get().kind == "restart"


def test_review_mode_permits_but_preserves_would_block_evidence(admin_client):
    client, _ = admin_client
    sandbox = Sandbox.objects.create(name="review-mode", enforcement_mode="strict")
    set_mode = client.post(
        f"/api/v1/sandboxes/{sandbox.name}/enforcement/",
        {"mode": "review", "reason": "Collect evidence before enforcing."},
        format="json",
    )
    assert set_mode.status_code == 200
    event = record_event(
        sandbox=sandbox,
        category="policy",
        correlation_id="review-1",
        feature="egress_firewall",
        outcome="default_deny",
        host="api.cloud.example",
        port=443,
        protocol="https",
        message="Would be denied in strict mode.",
    )
    assert event.outcome == "would_block"
    assert event.feature == "egress_firewall"
    assert event.feature_mode == "review"
    assert event.detail["strict_outcome"] == "default_deny"


def test_feature_override_takes_priority_over_sandbox_mode(admin_client):
    client, _ = admin_client
    sandbox = Sandbox.objects.create(name="feature-review", enforcement_mode="strict")
    response = client.post(
        f"/api/v1/sandboxes/{sandbox.name}/features/dns/",
        {"mode": "observe", "enabled": True, "reason": "Diagnose resolver behavior."},
        format="json",
    )
    assert response.status_code == 200
    event = record_event(
        sandbox=sandbox,
        category="dns",
        correlation_id="dns-observe-1",
        feature="dns",
        outcome="blocked",
        host="blocked.example",
        message="DNS query would be blocked in strict mode.",
    )
    assert event.outcome == "observed"
    assert event.feature_mode == "observe"


def test_policy_assistant_only_applies_explicitly_selected_rules_and_can_roll_back(admin_client):
    client, _ = admin_client
    policy = Policy.objects.create(name="assistant-policy", yaml_text="network_policies: {}\n")
    sandbox = Sandbox.objects.create(name="assistant-sandbox", policy=policy, enforcement_mode="review")
    record_event(
        sandbox=sandbox,
        category="policy",
        correlation_id="assistant-1",
        feature="egress_firewall",
        outcome="default_deny",
        host="api.vendor.example",
        port=443,
        protocol="https",
        message="Denied by default.",
    )
    proposal = client.post(
        "/api/v1/policies/assistant/analyze/",
        {"sandbox": sandbox.name, "prompt": "Make only minimum suggestions."},
        format="json",
    )
    assert proposal.status_code == 200
    assert proposal.data["requires_operator_approval"] is True
    assert proposal.data["recommendations"][0]["host"] == "api.vendor.example"
    assert policy.network_rules.count() == 0

    applied = client.post(
        "/api/v1/policies/assistant/apply/",
        {"sandbox": sandbox.name, "recommendations": proposal.data["recommendations"], "reason": "Approved after review."},
        format="json",
    )
    assert applied.status_code == 201
    rule_id = applied.data["created_rule_ids"][0]
    assert policy.network_rules.filter(pk=rule_id, endpoint_host="api.vendor.example").exists()
    rolled_back = client.post(
        "/api/v1/policies/assistant/rollback/",
        {"sandbox": sandbox.name, "rule_ids": [rule_id], "reason": "No longer needed."},
        format="json",
    )
    assert rolled_back.status_code == 200
    assert not policy.network_rules.filter(pk=rule_id).exists()


def test_process_actions_require_admin_confirmation_for_force_kill(admin_client, monkeypatch):
    client, _ = admin_client
    sandbox = Sandbox.objects.create(name="process-control", openshell_id="runtime-1")

    class Runtime:
        def signal_process(self, container, pid, signal):
            assert (container, pid, signal) == ("runtime-1", 55, "KILL")
            return {"container": container, "pid": pid, "signal": signal, "state": "requested"}

    monkeypatch.setattr("apps.core.runtime.runtime", Runtime())
    response = client.post(
        f"/api/v1/sandboxes/{sandbox.name}/processes/action/",
        {"pid": 55, "signal": "KILL", "reason": "Unresponsive process.", "confirmed": True},
        format="json",
    )
    assert response.status_code == 200
    assert sandbox.operations.get().kind == "process_kill"

    operator = get_user_model().objects.create_user(username="operator")
    group, _ = Group.objects.get_or_create(name="operator")
    operator.groups.add(group)
    operator_client = APIClient()
    operator_client.force_authenticate(operator)
    denied = operator_client.post(
        f"/api/v1/sandboxes/{sandbox.name}/processes/action/",
        {"pid": 55, "signal": "KILL", "reason": "No permission.", "confirmed": True},
        format="json",
    )
    assert denied.status_code == 403


def test_snapshot_restore_migration_requires_validation_and_keeps_rollback_window(admin_client):
    client, _ = admin_client
    source = Node.objects.create(name="source-node", status="online")
    target = Node.objects.create(name="target-node", status="online", accepts_sandboxes=True)
    sandbox = Sandbox.objects.create(name="migrate-me", node=source, state="running")
    PersistentVolume.objects.create(sandbox=sandbox, node=source, name="workspace", size_bytes=4096)

    planned = client.post(
        f"/api/v1/sandboxes/{sandbox.name}/migrations/plan/",
        {"target_node": target.pk, "reason": "Move to cloud GPU node."},
        format="json",
    )
    assert planned.status_code == 201
    migration_id = planned.data["id"]
    rejected = client.post(
        f"/api/v1/sandboxes/{sandbox.name}/migrations/{migration_id}/cutover/",
        {"reason": "Too early."}, format="json"
    )
    assert rejected.status_code == 409
    snapshotted = client.post(
        f"/api/v1/sandboxes/{sandbox.name}/migrations/{migration_id}/snapshot/",
        {"reason": "Create portable snapshot."}, format="json"
    )
    assert snapshotted.data["state"] == "snapshotted"
    validated = client.post(
        f"/api/v1/sandboxes/{sandbox.name}/migrations/{migration_id}/validate/",
        {"reason": "Target readiness check."}, format="json"
    )
    assert validated.data["state"] == "validated"
    cutover = client.post(
        f"/api/v1/sandboxes/{sandbox.name}/migrations/{migration_id}/cutover/",
        {"reason": "Health checks passed."}, format="json"
    )
    assert cutover.data["state"] == "cutover"
    sandbox.refresh_from_db()
    assert sandbox.node_id == target.pk
    rolled_back = client.post(
        f"/api/v1/sandboxes/{sandbox.name}/migrations/{migration_id}/rollback/",
        {"reason": "Return to original node."}, format="json"
    )
    assert rolled_back.data["state"] == "rolled_back"
    sandbox.refresh_from_db()
    assert sandbox.node_id == source.pk


def test_local_sandbox_can_be_created_and_deleted_via_lifecycle(admin_client, monkeypatch):
    client, _ = admin_client

    class Adapter:
        def create_sandbox(self, **kwargs):
            return {"ok": True, "id": "sim-e2e", "state": "running", "simulated": True}

        def delete_sandbox(self, identifier):
            assert identifier == "sim-e2e"
            return {"ok": True, "simulated": True}

    monkeypatch.setattr("apps.sandboxes.services.get_adapter", lambda: Adapter())
    created = client.post("/api/v1/sandboxes/", {"name": "local-e2e"}, format="json")
    assert created.status_code == 201
    assert created.data["runtime_truth"] == "simulated"
    deleted = client.delete("/api/v1/sandboxes/local-e2e/")
    assert deleted.status_code == 204
    assert not Sandbox.objects.filter(name="local-e2e").exists()


def test_policy_evaluation_attributes_default_deny_and_review_mode(admin_client):
    client, _ = admin_client
    policy = Policy.objects.create(name="evaluation-policy", yaml_text="network_policies: {}\n")
    sandbox = Sandbox.objects.create(name="evaluate-me", policy=policy, enforcement_mode="strict")
    denied = client.post(
        f"/api/v1/sandboxes/{sandbox.name}/evaluate-connection/",
        {"host": "api.blocked.example", "port": 443, "protocol": "https", "feature": "egress_firewall"},
        format="json",
    )
    assert denied.status_code == 200
    assert denied.data["strict_outcome"] == denied.data["outcome"] == "deny"
    assert denied.data["feature"] == "egress_firewall"
    assert denied.data["rule_id"] is None

    client.post(f"/api/v1/sandboxes/{sandbox.name}/enforcement/", {"mode": "review", "reason": "Observe."}, format="json")
    reviewed = client.post(
        f"/api/v1/sandboxes/{sandbox.name}/evaluate-connection/",
        {"host": "api.blocked.example", "port": 443, "protocol": "https"},
        format="json",
    )
    assert reviewed.status_code == 200
    assert reviewed.data["strict_outcome"] == "deny"
    assert reviewed.data["outcome"] == "would_block"
    assert reviewed.data["permitted"] is True
