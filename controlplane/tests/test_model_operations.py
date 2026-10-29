"""Contracts for safe, forceable CUDA-X model operations."""
from __future__ import annotations

import pytest
from apps.core.models import (
    ModelConfigurationRevision,
    ModelDeployment,
    ModelLogEntry,
    ModelMetricSample,
    Node,
)
from django.contrib.auth import get_user_model
from rest_framework.test import APIClient

pytestmark = pytest.mark.django_db


@pytest.fixture()
def admin_client():
    user = get_user_model().objects.create_user(username="model-admin", is_superuser=True)
    client = APIClient()
    client.force_authenticate(user)
    return client, user


def model_worker() -> Node:
    return Node.objects.create(name="gpu-model-worker", status="online", accepts_models=True,
                               capabilities={"container_gpu": True, "gpu_memory_mb": 24576, "memory_mb": 65536})


def test_force_install_keeps_oversized_model_visible_and_queues_bounded_command(admin_client):
    client, _ = admin_client
    worker = model_worker()
    response = client.post("/api/v1/model-deployments/", {
        "name": "large-nemotron", "node": worker.pk, "runtime": "vllm", "model_ref": "nvidia/Nemotron-3-Super",
        "reserved_vram_mb": 99999, "configuration": {"max_model_len": 1048576}, "force_install": True,
    }, format="json")
    assert response.status_code == 201
    assert response.data["resource_assessment"]["runnable"] is False
    install = client.post("/api/v1/model-deployments/large-nemotron/install/", {"force": True, "reason": "Evaluation install."}, format="json")
    assert install.status_code == 201
    assert install.data["kind"] == "model_install"
    deployment = ModelDeployment.objects.get(name="large-nemotron")
    assert deployment.state == "installing"


def test_resource_warning_requires_explicit_force_when_not_enabled(admin_client):
    client, _ = admin_client
    worker = model_worker()
    ModelDeployment.objects.create(name="needs-force", node=worker, runtime="vllm", model_ref="test",
                                   reserved_vram_mb=99999)
    denied = client.post("/api/v1/model-deployments/needs-force/start/", {"reason": "Try."}, format="json")
    assert denied.status_code == 409
    assert denied.data["error"]["code"] == "model.resource_warning_requires_force"


def test_configuration_is_versioned_and_live_apply_is_queued(admin_client):
    client, _ = admin_client
    worker = model_worker()
    ModelDeployment.objects.create(name="tuned-nemotron", node=worker, runtime="vllm", model_ref="nvidia/Nemotron-3-Nano")
    response = client.post("/api/v1/model-deployments/tuned-nemotron/config/", {
        "configuration": {"max_model_len": 32768, "gpu_memory_utilization": 0.88, "enable_prefix_caching": True},
        "note": "Tune KV cache", "apply": True,
    }, format="json")
    assert response.status_code == 200
    assert response.data["revision"] == 1
    assert ModelConfigurationRevision.objects.filter(deployment__name="tuned-nemotron").count() == 1
    deployment = ModelDeployment.objects.get(name="tuned-nemotron")
    assert deployment.node.commands.get().kind == "model_apply_config"


def test_model_metrics_and_logs_are_authenticated_and_visible_per_deployment(admin_client):
    client, _ = admin_client
    from apps.core.nodes import issue_agent_token

    worker = model_worker()
    deployment = ModelDeployment.objects.create(name="observed-model", node=worker, runtime="vllm", model_ref="test")
    token = issue_agent_token(node=worker)
    metric = client.post("/api/v1/model-metrics/ingest/", {"deployment": deployment.name, "client_id": "sandbox-client", "metrics": {"gpu_utilization": 0.8, "prompt_tokens": 50, "completion_tokens": 10}}, format="json", HTTP_AUTHORIZATION=f"Bearer {token}")
    assert metric.status_code == 201
    log = client.post("/api/v1/model-logs/ingest/", {"deployment": deployment.name, "level": "error", "source": "vllm", "message": "Authorization: Bearer secret-token failed"}, format="json", HTTP_AUTHORIZATION=f"Bearer {token}")
    assert log.status_code == 201
    assert ModelMetricSample.objects.count() == 1
    assert "[redacted]" in ModelLogEntry.objects.get().message
    visible = client.get(f"/api/v1/model-deployments/{deployment.name}/observability/")
    assert visible.status_code == 200
    assert visible.data["samples"][0]["metrics"]["prompt_tokens"] == 50
    assert visible.data["logs"][0]["level"] == "error"


@pytest.fixture()
def cudax_package():
    from apps.core.models import CudaXPackage

    return CudaXPackage.objects.create(key="test-nccl", name="NCCL", category="communication", version="2",
                                       apt_packages=["libnccl2"], requires_gpu=True, min_driver="535.54")


def test_cudax_library_can_be_assigned_to_a_node_without_a_gpu(admin_client, cudax_package):
    client, _ = admin_client
    worker = Node.objects.create(name="cpu-only-node", status="online", accepts_models=True,
                                 capabilities={"nvidia_smi": "", "gpu_memory_mb": 0})
    response = client.post("/api/v1/cuda-x/installations/", {
        "node": worker.pk, "package": cudax_package.pk,
    }, format="json")
    assert response.status_code == 201
    assert response.data["state"] == "planned"
    assert response.data["assessment"]["installed_but_unsupported"] is True
    assert any("No NVIDIA GPU" in warning for warning in response.data["assessment"]["warnings"])


def test_cudax_install_is_queued_with_warnings_and_lands_unsupported(admin_client, cudax_package):
    client, _ = admin_client
    from apps.core.models import NodeCommand, NodeLibraryInstallation

    worker = Node.objects.create(name="cpu-only-install", status="online", accepts_models=True, capabilities={})
    installation = NodeLibraryInstallation.objects.create(node=worker, package=cudax_package, version="2")
    response = client.post(f"/api/v1/cuda-x/installations/{installation.pk}/install/", {"reason": "Prepare node."}, format="json")
    assert response.status_code == 201
    command = NodeCommand.objects.get(pk=response.data["command"]["id"])
    assert command.kind == "cuda_install"
    assert command.input["apt_packages"] == ["libnccl2"]
    installation.refresh_from_db()
    assert installation.state == "queued"

    command.state = "claimed"
    command.save(update_fields=["state"])
    from apps.core.node_commands import complete

    complete(node=worker, command_id=command.pk, ok=True, result={"packages": ["libnccl2"]})
    installation.refresh_from_db()
    assert installation.state == "installed_but_unsupported"
    assert installation.installed_at is not None


def test_cudax_bulk_assignment_and_node_scoped_model_assignment(admin_client, cudax_package):
    client, _ = admin_client
    from apps.core.models import NodeLibraryInstallation

    first = Node.objects.create(name="node-a", status="online", accepts_models=True, capabilities={})
    second = Node.objects.create(name="node-b", status="online", accepts_models=True, capabilities={})
    bulk = client.post("/api/v1/cuda-x/installations/bulk/", {
        "package": "test-nccl", "nodes": ["node-a", "node-b"], "force_install": True,
    }, format="json")
    assert bulk.status_code == 201
    assert len(bulk.data["assignments"]) == 2
    assert NodeLibraryInstallation.objects.filter(package=cudax_package).count() == 2

    ModelDeployment.objects.create(name="node-a-model", node=first, runtime="vllm", model_ref="test")
    same_node = NodeLibraryInstallation.objects.get(node=first)
    other_node = NodeLibraryInstallation.objects.get(node=second)
    accepted = client.post("/api/v1/model-deployments/node-a-model/libraries/", {"installations": [same_node.pk]}, format="json")
    assert accepted.status_code == 200
    rejected = client.post("/api/v1/model-deployments/node-a-model/libraries/", {"installations": [other_node.pk]}, format="json")
    assert rejected.status_code == 400
    assert rejected.data["error"]["code"] == "cudax.node_mismatch"


def test_cudax_remove_marks_installation_removed(admin_client, cudax_package):
    client, _ = admin_client
    from apps.core.models import NodeCommand, NodeLibraryInstallation

    worker = Node.objects.create(name="remove-node", status="online", accepts_models=True, capabilities={})
    installation = NodeLibraryInstallation.objects.create(node=worker, package=cudax_package, version="2", state="installed")
    response = client.post(f"/api/v1/cuda-x/installations/{installation.pk}/remove/", {"reason": "Cleanup."}, format="json")
    assert response.status_code == 201
    assert NodeCommand.objects.get().kind == "cuda_remove"
    installation.refresh_from_db()
    assert installation.state == "removed"
