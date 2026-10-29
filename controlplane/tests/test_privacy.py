"""Privacy/DLP controls preserve proof without persisting sensitive chat content."""
from __future__ import annotations

import pytest
from apps.core.models import Node
from apps.core.nodes import issue_agent_token
from apps.network.models import ChatTrace, DataPrivacyPolicy, PrivacyIncident, TelemetryEvent
from apps.sandboxes.models import Sandbox
from apps.sandboxes.services import create_sandbox
from django.contrib.auth import get_user_model
from django.utils import timezone
from rest_framework.test import APIClient

pytestmark = pytest.mark.django_db


@pytest.fixture()
def client():
    user = get_user_model().objects.create_user(username="privacy-operator", is_superuser=True)
    result = APIClient()
    result.force_authenticate(user)
    return result


def test_strict_privacy_blocks_cloud_egress_and_never_stores_password(client):
    sandbox = Sandbox.objects.create(name="privacy-strict")
    DataPrivacyPolicy.objects.create(sandbox=sandbox, mode="strict", enabled_detectors=["credentials"], block_cloud_egress=True)
    password = "correct-horse-battery-staple"
    response = client.post("/api/v1/privacy/inspect/", {
        "sandbox": sandbox.name, "correlation_id": "privacy-1", "direction": "agent_to_cloud",
        "destination": "api.cloud.example", "content": f"password={password}",
    }, format="json")
    assert response.status_code == 200
    assert response.data["permitted"] is False
    assert password not in str(response.data)
    incident = PrivacyIncident.objects.get()
    trace = ChatTrace.objects.get()
    assert incident.action == "blocked" and incident.cloud_delivery is False
    assert password not in str(incident.evidence)
    assert password not in trace.redacted_preview
    assert password not in str(trace.__dict__)
    topology_event = TelemetryEvent.objects.get(feature="privacy")
    assert topology_event.outcome == "blocked"
    assert topology_event.detail == {"detectors": ["credentials"], "finding_count": 1}


def test_review_mode_redacts_trace_but_does_not_claim_it_blocked(client):
    sandbox = Sandbox.objects.create(name="privacy-review")
    DataPrivacyPolicy.objects.create(sandbox=sandbox, mode="review", enabled_detectors=["ip_addresses"], block_cloud_egress=True)
    response = client.post("/api/v1/privacy/inspect/", {
        "sandbox": sandbox.name, "correlation_id": "privacy-2", "direction": "agent_to_cloud",
        "content": "connect to 10.0.0.7",
    }, format="json")
    assert response.status_code == 200
    assert response.data["permitted"] is True
    assert response.data["action"] == "transformed"
    assert PrivacyIncident.objects.get().action == "redacted"


def test_replace_pseudonymises_name_and_email_before_cloud_delivery(client):
    sandbox = Sandbox.objects.create(name="privacy-replace")
    DataPrivacyPolicy.objects.create(
        sandbox=sandbox, mode="strict", enabled_detectors=["person_names", "email_addresses"],
        detector_actions={"person_names": "replace", "email_addresses": "replace"},
    )
    response = client.post("/api/v1/privacy/inspect/", {
        "sandbox": sandbox.name, "correlation_id": "privacy-4", "direction": "agent_to_cloud",
        "content": "Anna Schmidt can be reached at anna.schmidt@example.com",
    }, format="json")
    assert response.status_code == 200
    assert response.data["permitted"] is True
    assert "Anna Schmidt" not in response.data["cloud_content"]
    assert "anna.schmidt@example.com" not in response.data["cloud_content"]
    assert "<PERSON_NAMES_" in response.data["cloud_content"]


def test_document_scan_blocks_financial_identifier_and_does_not_retain_source(client):
    sandbox = Sandbox.objects.create(name="privacy-document")
    DataPrivacyPolicy.objects.create(sandbox=sandbox, enabled_detectors=["iban"])
    response = client.post("/api/v1/privacy/inspect/document/", {
        "sandbox": sandbox.name, "correlation_id": "privacy-5", "direction": "agent_to_cloud",
        "filename": "payroll.xlsx", "media_type": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "content": "Employee payout IBAN DE89370400440532013000",
    }, format="json")
    assert response.status_code == 200
    assert response.data["permitted"] is False
    assert response.data["document"]["source_retained"] is False


def test_node_agent_hook_requires_assignment_and_returns_safe_cloud_payload(client):
    node = Node.objects.create(name="privacy-worker")
    token = issue_agent_token(node=node)
    sandbox = Sandbox.objects.create(name="privacy-agent", node=node)
    DataPrivacyPolicy.objects.create(sandbox=sandbox, enabled_detectors=["email_addresses"], detector_actions={"email_addresses": "replace"})
    response = client.post("/api/v1/privacy/agent-inspect/", {
        "node": node.name, "sandbox": sandbox.name, "correlation_id": "privacy-6",
        "direction": "agent_to_cloud", "content": "mail anna@example.com",
    }, format="json", HTTP_AUTHORIZATION=f"Bearer {token}")
    assert response.status_code == 200
    assert response.data["permitted"] is True
    assert "anna@example.com" not in response.data["cloud_content"]

    other_node = Node.objects.create(name="other-worker")
    other_token = issue_agent_token(node=other_node)
    rejected = client.post("/api/v1/privacy/agent-inspect/", {
        "node": other_node.name, "sandbox": sandbox.name, "correlation_id": "privacy-7",
        "direction": "agent_to_cloud", "content": "hello",
    }, format="json", HTTP_AUTHORIZATION=f"Bearer {other_token}")
    assert rejected.status_code == 404


def test_every_new_sandbox_receives_a_strict_privacy_baseline(client, monkeypatch):
    class Adapter:
        def create_sandbox(self, **kwargs):
            return {"ok": True, "id": "privacy-default", "state": "running", "simulated": True}

    monkeypatch.setattr("apps.sandboxes.services.get_adapter", lambda: Adapter())
    sandbox = create_sandbox(user=get_user_model().objects.get(username="privacy-operator"), name="privacy-default")
    privacy = sandbox.data_privacy_policy
    assert privacy.mode == "strict"
    assert privacy.block_cloud_egress is True
    assert "credentials" in privacy.enabled_detectors


def test_report_is_aggregate_and_has_no_chat_or_secret_values(client):
    sandbox = Sandbox.objects.create(name="privacy-report")
    DataPrivacyPolicy.objects.create(sandbox=sandbox, enabled_detectors=["api_keys"])
    client.post("/api/v1/privacy/inspect/", {
        "sandbox": sandbox.name, "correlation_id": "privacy-3", "direction": "agent_to_cloud",
        "content": "key sk-abcdefghijklmnop", "destination": "api.cloud.example",
    }, format="json")
    response = client.post("/api/v1/privacy/reports/generate/", {
        "sandbox": sandbox.name, "period_start": (timezone.now() - timezone.timedelta(minutes=1)).isoformat(),
        "period_end": (timezone.now() + timezone.timedelta(minutes=1)).isoformat(),
    }, format="json")
    assert response.status_code == 201
    assert response.data["summary"]["incidents"] == 1
    assert "sk-abcdefghijklmnop" not in str(response.data["summary"])
