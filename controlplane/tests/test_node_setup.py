"""Node bootstrap generation remains provider-neutral and never purchases compute."""
from __future__ import annotations

import pytest
from django.contrib.auth import get_user_model
from rest_framework.test import APIClient

pytestmark = pytest.mark.django_db


def test_brev_node_setup_generates_requirements_and_one_time_enrollment():
    user = get_user_model().objects.create_user(username="setup-admin", is_superuser=True)
    client = APIClient()
    client.force_authenticate(user)
    response = client.post(
        "/api/v1/provisioning/node-setups/",
        {"node_name": "brev-gpu-01", "role": "cuda_x", "model_vram_mb": 48000, "provider": "brev"},
        format="json",
    )
    assert response.status_code == 201
    assert response.data["creates_vm"] is False
    assert response.data["pricing"] == "not_requested_or_verified"
    assert response.data["requirements"]["gpu_vram_mb"] == 48000
    assert "brev start" in response.data["brev_command"]
    assert "install-node-agent.sh" in response.data["setup_script"]
    assert "enrollment-token" in response.data["setup_script"]
    assert "NESTBOX_MASTER_URL=" in response.data["setup_script"]


def test_model_catalog_preserves_old_and_new_versions_from_provider_scan():
    user = get_user_model().objects.create_user(username="catalog-admin", is_superuser=True)
    client = APIClient()
    client.force_authenticate(user)
    first = client.post(
        "/api/v1/model-catalog/",
        {"provider": "omniroute", "models": [{"id": "deepseek", "version": "v1", "cuda_requirements": {"vram_mb": 24000}}]},
        format="json",
    )
    second = client.post(
        "/api/v1/model-catalog/",
        {"provider": "omniroute", "models": [{"id": "deepseek", "version": "v2", "cuda_requirements": {"vram_mb": 48000}}]},
        format="json",
    )
    assert first.status_code == second.status_code == 201
    catalog = client.get("/api/v1/model-catalog/")
    assert catalog.status_code == 200
    assert {(item["model_id"], item["version"]) for item in catalog.data} == {("deepseek", "v1"), ("deepseek", "v2")}


def test_provider_catalog_source_hides_and_encrypts_token():
    user = get_user_model().objects.create_user(username="source-admin", is_superuser=True)
    client = APIClient()
    client.force_authenticate(user)
    created = client.post(
        "/api/v1/provider-catalog-sources/",
        {"name": "local-openai", "endpoint": "https://models.example.test/v1", "token_encrypted": "secret-token"},
        format="json",
    )
    assert created.status_code == 201
    assert "token_encrypted" not in created.data
    assert created.data["token_configured"] is True
    assert "secret-token" not in str(client.get("/api/v1/provider-catalog-sources/").data)
