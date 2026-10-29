"""Provider model discovery that preserves versions instead of overwriting deployments."""
from __future__ import annotations

from collections.abc import Iterable

from django.db import transaction
from django.utils import timezone

from apps.api.errors import Conflict
from apps.core.models import ModelCatalogEntry, ModelConfigurationRevision, ModelDeployment, ModelEndpoint

RUNTIME_IMAGES = {
    "vllm": "vllm/vllm-openai:latest",
    "sglang": "lmsysorg/sglang:latest",
    "tensorrt_llm": "nvcr.io/nvidia/tensorrt-llm/release:latest",
    "nim": "nvcr.io/nim/meta/llama-3.1-8b-instruct:latest",
    "triton": "nvcr.io/nvidia/tritonserver:latest",
}


def assess_resources(*, node, configuration: dict, reserved_vram_mb: int, reserved_memory_mb: int) -> dict:
    """Return a warning-rich, non-blocking fit assessment from the latest Node Agent probe."""
    capabilities = node.capabilities if isinstance(node.capabilities, dict) else {}
    gpu_total = int(capabilities.get("gpu_memory_mb") or node.gpu_memory_mb or 0)
    memory_total = int(capabilities.get("memory_mb") or 0)
    warnings: list[str] = []
    if not node.accepts_models:
        warnings.append("Node is not registered as a model worker.")
    if node.status != "online":
        warnings.append("Node is not online.")
    if not capabilities.get("container_gpu"):
        warnings.append("NVIDIA container runtime was not detected by the Node Agent.")
    if reserved_vram_mb and gpu_total and reserved_vram_mb > gpu_total:
        warnings.append(f"Requested VRAM reservation ({reserved_vram_mb} MB) exceeds reported GPU VRAM ({gpu_total} MB).")
    if reserved_vram_mb and not gpu_total:
        warnings.append("Node has not reported GPU memory; VRAM fit cannot be verified.")
    if reserved_memory_mb and memory_total and reserved_memory_mb > memory_total:
        warnings.append(f"Requested RAM reservation ({reserved_memory_mb} MB) exceeds reported RAM ({memory_total} MB).")
    if configuration.get("max_model_len", 0) and int(configuration.get("max_model_len", 0)) > 131072:
        warnings.append("Large context windows can require substantial KV cache memory; validate on the target GPU.")
    return {"runnable": not warnings, "warnings": warnings, "reported_gpu_memory_mb": gpu_total,
            "reported_memory_mb": memory_total, "checked_at": timezone.now().isoformat()}


@transaction.atomic
def save_deployment_configuration(*, deployment: ModelDeployment, configuration: dict, user, note: str = "") -> ModelConfigurationRevision:
    """Persist a config revision and refresh the non-blocking resource assessment."""
    assessment = assess_resources(node=deployment.node, configuration=configuration,
                                  reserved_vram_mb=deployment.reserved_vram_mb,
                                  reserved_memory_mb=deployment.reserved_memory_mb)
    deployment.configuration = configuration
    deployment.resource_assessment = assessment
    deployment.save(update_fields=["configuration", "resource_assessment", "updated_at"])
    next_revision = (deployment.revisions.order_by("-revision").values_list("revision", flat=True).first() or 0) + 1
    return ModelConfigurationRevision.objects.create(deployment=deployment, revision=next_revision,
                                                     configuration=configuration, resource_assessment=assessment,
                                                     note=note[:300], created_by=user)


def ensure_model_endpoint(*, deployment: ModelDeployment) -> ModelEndpoint:
    endpoint = deployment.endpoint
    if endpoint is None:
        endpoint = ModelEndpoint.objects.create(node=deployment.node, name=deployment.name,
                                                endpoint=str(deployment.configuration.get("endpoint") or ""),
                                                model_key=deployment.model_ref, health="unknown",
                                                reserved_vram_mb=deployment.reserved_vram_mb,
                                                metadata={"runtime": deployment.runtime, "deployment": deployment.name})
        deployment.endpoint = endpoint
        deployment.save(update_fields=["endpoint", "updated_at"])
    return endpoint


def deployment_command_input(deployment: ModelDeployment) -> dict:
    """Canonical bounded payload interpreted by the Node Agent, never an arbitrary shell string."""
    if deployment.runtime not in RUNTIME_IMAGES:
        raise Conflict("Unsupported model runtime.", code="model.runtime_unsupported")
    return {"deployment": deployment.name, "runtime": deployment.runtime,
            "image": deployment.image or RUNTIME_IMAGES[deployment.runtime], "model_ref": deployment.model_ref,
            "revision": deployment.revision, "configuration": deployment.configuration,
            "reserved_vram_mb": deployment.reserved_vram_mb, "reserved_memory_mb": deployment.reserved_memory_mb,
            "force_install": deployment.force_install}


def sync_provider_models(*, provider: str, entries: Iterable[dict]) -> list[ModelCatalogEntry]:
    """Upsert model discovery data while keeping each provider/model/version distinct."""
    synced = []
    for entry in entries:
        model_id = str(entry.get("id") or entry.get("model_id") or "").strip()
        if not model_id:
            continue
        version = str(entry.get("version") or entry.get("created") or "")[:120]
        model, _ = ModelCatalogEntry.objects.update_or_create(
            provider=provider,
            model_id=model_id,
            version=version,
            defaults={
                "endpoint": str(entry.get("endpoint") or "")[:500],
                "capabilities": entry.get("capabilities") if isinstance(entry.get("capabilities"), dict) else {},
                "cuda_requirements": entry.get("cuda_requirements") if isinstance(entry.get("cuda_requirements"), dict) else {},
                "state": str(entry.get("state") or "available")[:30],
            },
        )
        synced.append(model)
    return synced


def sync_source(*, source) -> list[ModelCatalogEntry]:
    """Fetch the OpenAI-compatible `/models` catalog from one configured source."""
    from urllib.error import URLError
    from urllib.request import Request, urlopen

    from apps.core.crypto import decrypt

    url = source.endpoint.rstrip("/") + "/models"
    request = Request(url, headers={"Authorization": f"Bearer {decrypt(source.token_encrypted)}"} if source.token_encrypted else {})
    try:
        with urlopen(request, timeout=10) as response:  # noqa: S310 - endpoint is admin-configured
            import json

            body = json.loads(response.read().decode("utf-8"))
    except (URLError, TimeoutError, ValueError, OSError) as exc:
        source.last_error = str(exc)[:500]
        source.save(update_fields=["last_error", "updated_at"])
        return []
    entries = body.get("data", []) if isinstance(body, dict) else []
    models = sync_provider_models(provider=source.name, entries=entries if isinstance(entries, list) else [])
    source.last_synced_at = timezone.now()
    source.last_error = ""
    source.save(update_fields=["last_synced_at", "last_error", "updated_at"])
    return models
