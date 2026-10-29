"""Core inventory: nodes and overlay peers.

Container and service models moved to ``apps/containers`` when containers became a module.
"""
from __future__ import annotations

from django.db import models
from django.utils import timezone

NODE_KINDS = [
    ("control", "control"),
    ("sandbox_worker", "sandbox_worker"),
    ("model_worker", "model_worker"),
    ("gateway", "gateway"),
]

NODE_STATUSES = [
    ("pending_validation", "pending_validation"),
    ("online", "online"),
    ("degraded", "degraded"),
    ("offline", "offline"),
    ("revoked", "revoked"),
]

CONNECTION_MODES = [
    ("master_gateway", "master_gateway"),
    ("direct_node", "direct_node"),
]


class Cluster(models.Model):
    """A controller-managed group of compute, gateway and model nodes."""

    name = models.CharField(max_length=100, unique=True)
    description = models.TextField(blank=True)
    default_connection_mode = models.CharField(
        max_length=20, choices=CONNECTION_MODES, default="master_gateway"
    )
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["name"]

    def __str__(self) -> str:
        return self.name


class Node(models.Model):
    """A host registered with this controller, including remote worker capabilities."""

    name = models.CharField(max_length=100, unique=True)
    cluster = models.ForeignKey(
        Cluster, null=True, blank=True, on_delete=models.SET_NULL, related_name="nodes"
    )
    hostname = models.CharField(max_length=255, blank=True)
    os_release = models.CharField(max_length=120, blank=True)
    kernel = models.CharField(max_length=120, blank=True)
    gpu_model = models.CharField(max_length=120, blank=True)
    gpu_memory_mb = models.PositiveIntegerField(null=True, blank=True)
    kind = models.CharField(max_length=30, choices=NODE_KINDS, default="sandbox_worker", null=True, blank=True)
    status = models.CharField(max_length=30, choices=NODE_STATUSES, default="online", null=True, blank=True)
    connection_mode = models.CharField(
        max_length=20, choices=CONNECTION_MODES, default="master_gateway", null=True, blank=True
    )
    accepts_sandboxes = models.BooleanField(default=True, null=True, blank=True)
    accepts_models = models.BooleanField(default=False, null=True, blank=True)
    agent_endpoint = models.CharField(max_length=255, blank=True, null=True)
    agent_token_hash = models.CharField(max_length=128, blank=True, null=True)
    direct_address = models.CharField(max_length=255, blank=True, null=True)
    direct_ports = models.JSONField(default=list, blank=True, null=True)
    allowed_source_cidrs = models.JSONField(default=list, blank=True, null=True)
    capabilities = models.JSONField(default=dict, blank=True, null=True)
    is_local = models.BooleanField(default=True)
    last_seen = models.DateTimeField(null=True, blank=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["name"]

    def __str__(self) -> str:
        return self.name


class NodeEnrollment(models.Model):
    """A short-lived, single-use enrollment record for an outbound Node Agent."""

    node_name = models.CharField(max_length=100)
    cluster = models.ForeignKey(Cluster, null=True, blank=True, on_delete=models.SET_NULL)
    kind = models.CharField(max_length=30, choices=NODE_KINDS, default="sandbox_worker")
    token_hash = models.CharField(max_length=128, unique=True)
    expires_at = models.DateTimeField()
    redeemed_at = models.DateTimeField(null=True, blank=True)
    revoked_at = models.DateTimeField(null=True, blank=True)
    created_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL, related_name="+")
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-created_at"]

    @property
    def is_usable(self) -> bool:
        return not self.redeemed_at and not self.revoked_at and self.expires_at > timezone.now()


class ModelEndpoint(models.Model):
    """An internal model endpoint offered by a node, including model-only workers."""

    node = models.ForeignKey(Node, on_delete=models.CASCADE, related_name="model_endpoints")
    name = models.CharField(max_length=100)
    endpoint = models.CharField(max_length=500)
    model_key = models.CharField(max_length=160)
    health = models.CharField(max_length=30, default="unknown")
    reserved_vram_mb = models.PositiveIntegerField(default=0)
    metadata = models.JSONField(default=dict, blank=True)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["node", "name"]
        constraints = [models.UniqueConstraint(fields=["node", "name"], name="uniq_model_endpoint_node")]


class ModelCatalogEntry(models.Model):
    """Versioned model inventory discovered from configured provider endpoints.

    A new upstream version is a new row rather than an in-place replacement, so old and new model
    endpoints can coexist until an operator deliberately retires one.
    """

    provider = models.CharField(max_length=120)
    model_id = models.CharField(max_length=200)
    version = models.CharField(max_length=120, blank=True)
    endpoint = models.CharField(max_length=500, blank=True)
    capabilities = models.JSONField(default=dict, blank=True)
    cuda_requirements = models.JSONField(default=dict, blank=True)
    state = models.CharField(max_length=30, default="available")
    discovered_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["provider", "model_id", "version"]
        constraints = [
            models.UniqueConstraint(fields=["provider", "model_id", "version"], name="uniq_model_catalog_version")
        ]

    def __str__(self) -> str:
        return f"{self.provider}/{self.model_id}@{self.version or 'default'}"


class ProviderCatalogSource(models.Model):
    """A configured provider catalog source; credentials are encrypted and write-only at the API."""

    name = models.CharField(max_length=120, unique=True)
    endpoint = models.URLField(max_length=500)
    token_encrypted = models.TextField(blank=True)
    is_active = models.BooleanField(default=True)
    last_synced_at = models.DateTimeField(null=True, blank=True)
    last_error = models.CharField(max_length=500, blank=True)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["name"]


NODE_COMMAND_TYPES = [
    ("health_probe", "health_probe"),
    ("hardware_probe", "hardware_probe"),
    ("runtime_sync", "runtime_sync"),
    ("model_install", "model_install"),
    ("model_start", "model_start"),
    ("model_stop", "model_stop"),
    ("model_apply_config", "model_apply_config"),
    ("model_probe", "model_probe"),
    ("model_metrics", "model_metrics"),
    ("model_logs", "model_logs"),
    ("cuda_install", "cuda_install"),
    ("cuda_remove", "cuda_remove"),
]


NODE_COMMAND_STATES = [
    ("queued", "queued"),
    ("claimed", "claimed"),
    ("succeeded", "succeeded"),
    ("failed", "failed"),
    ("cancelled", "cancelled"),
]


class NodeCommand(models.Model):
    """A whitelist-bounded Master-to-Node-Agent instruction.

    The worker must claim this over its outbound authenticated channel; there is no inbound shell
    access and no arbitrary command string in this model.
    """

    node = models.ForeignKey(Node, on_delete=models.CASCADE, related_name="commands")
    kind = models.CharField(max_length=30, choices=NODE_COMMAND_TYPES)
    state = models.CharField(max_length=20, choices=NODE_COMMAND_STATES, default="queued")
    input = models.JSONField(default=dict, blank=True)
    result = models.JSONField(default=dict, blank=True)
    error = models.CharField(max_length=500, blank=True)
    requested_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL)
    claimed_at = models.DateTimeField(null=True, blank=True)
    completed_at = models.DateTimeField(null=True, blank=True)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["-created_at"]
        indexes = [models.Index(fields=["node", "state", "created_at"])]


LIBRARY_STATES = [
    ("planned", "planned"),
    ("queued", "queued"),
    ("installing", "installing"),
    ("installed", "installed"),
    ("installed_but_unsupported", "installed_but_unsupported"),
    ("failed", "failed"),
    ("removed", "removed"),
]

CUDAX_CATEGORIES = [
    ("runtime", "runtime"),
    ("math", "math"),
    ("communication", "communication"),
    ("inference", "inference"),
    ("observability", "observability"),
    ("framework", "framework"),
]


class CudaXPackage(models.Model):
    """Installable CUDA-X component.  The catalog is editable; installation is per node."""

    key = models.SlugField(max_length=80, unique=True)
    name = models.CharField(max_length=120)
    category = models.CharField(max_length=30, choices=CUDAX_CATEGORIES, default="runtime")
    version = models.CharField(max_length=60, default="latest")
    description = models.TextField(blank=True)
    apt_packages = models.JSONField(default=list, blank=True)
    container_images = models.JSONField(default=list, blank=True)
    requires_gpu = models.BooleanField(default=False)
    min_driver = models.CharField(max_length=40, blank=True)
    min_cuda = models.CharField(max_length=40, blank=True)
    docs_url = models.URLField(max_length=500, blank=True)
    is_active = models.BooleanField(default=True)
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["category", "name"]

    def __str__(self) -> str:
        return f"{self.name} {self.version}"


class NodeLibraryInstallation(models.Model):
    """A CUDA-X component an operator wants on one node, independent of present hardware.

    Installations are deliberate even when assessment reports missing GPUs or an old driver.
    The warning is stored next to the install record and repeated on every lifecycle action.
    """

    node = models.ForeignKey(Node, on_delete=models.CASCADE, related_name="library_installations")
    package = models.ForeignKey(CudaXPackage, on_delete=models.PROTECT, related_name="installations")
    version = models.CharField(max_length=60, blank=True)
    state = models.CharField(max_length=40, choices=LIBRARY_STATES, default="planned")
    force_install = models.BooleanField(default=False)
    assessment = models.JSONField(default=dict, blank=True)
    last_error = models.CharField(max_length=500, blank=True)
    installed_at = models.DateTimeField(null=True, blank=True)
    created_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL, related_name="+")
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["node", "package"]
        constraints = [models.UniqueConstraint(fields=["node", "package", "version"], name="uniq_node_library_version")]
        indexes = [models.Index(fields=["node", "state"]), models.Index(fields=["package", "state"])]

    def __str__(self) -> str:
        return f"{self.package.key} @ {self.node.name}"


MODEL_RUNTIMES = [
    ("vllm", "vLLM"),
    ("sglang", "SGLang"),
    ("tensorrt_llm", "TensorRT-LLM"),
    ("nim", "NVIDIA NIM"),
    ("triton", "NVIDIA Triton"),
]

MODEL_DEPLOYMENT_STATES = [
    ("draft", "draft"),
    ("installing", "installing"),
    ("installed", "installed"),
    ("installed_but_unschedulable", "installed_but_unschedulable"),
    ("starting", "starting"),
    ("running", "running"),
    ("stopped", "stopped"),
    ("degraded", "degraded"),
    ("failed", "failed"),
]


class ModelDeployment(models.Model):
    """A versioned local-model workload desired by an operator.

    The row is intentionally created even when the hardware assessment is negative.  This makes
    force-installation visible and auditable instead of silently dropping an operator request.
    The Node Agent performs only the bounded lifecycle commands stored in ``NodeCommand``.
    """

    name = models.SlugField(max_length=100, unique=True)
    catalog_entry = models.ForeignKey(ModelCatalogEntry, null=True, blank=True, on_delete=models.SET_NULL,
                                      related_name="deployments")
    node = models.ForeignKey(Node, on_delete=models.PROTECT, related_name="model_deployments")
    endpoint = models.OneToOneField(ModelEndpoint, null=True, blank=True, on_delete=models.SET_NULL,
                                    related_name="deployment")
    runtime = models.CharField(max_length=30, choices=MODEL_RUNTIMES, default="vllm")
    image = models.CharField(max_length=500, blank=True)
    model_ref = models.CharField(max_length=500)
    revision = models.CharField(max_length=160, blank=True)
    state = models.CharField(max_length=40, choices=MODEL_DEPLOYMENT_STATES, default="draft")
    force_install = models.BooleanField(default=False)
    resource_assessment = models.JSONField(default=dict, blank=True)
    configuration = models.JSONField(default=dict, blank=True)
    reserved_vram_mb = models.PositiveIntegerField(default=0)
    reserved_memory_mb = models.PositiveIntegerField(default=0)
    reserved_cpu = models.DecimalField(max_digits=6, decimal_places=2, default=0)
    libraries = models.ManyToManyField(NodeLibraryInstallation, blank=True, related_name="deployments")
    last_error = models.CharField(max_length=500, blank=True)
    created_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL, related_name="+")
    created_at = models.DateTimeField(auto_now_add=True)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["name"]
        indexes = [models.Index(fields=["node", "state"]), models.Index(fields=["runtime", "state"])]


class ModelConfigurationRevision(models.Model):
    """Immutable configuration history used for rollback and audit."""

    deployment = models.ForeignKey(ModelDeployment, on_delete=models.CASCADE, related_name="revisions")
    revision = models.PositiveIntegerField()
    configuration = models.JSONField(default=dict)
    resource_assessment = models.JSONField(default=dict, blank=True)
    note = models.CharField(max_length=300, blank=True)
    created_by = models.ForeignKey("auth.User", null=True, blank=True, on_delete=models.SET_NULL)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-revision"]
        constraints = [models.UniqueConstraint(fields=["deployment", "revision"], name="uniq_model_deployment_revision")]


class ModelMetricSample(models.Model):
    """Redacted model metric sample.  Prompt content and credentials are never stored here.

    The sandbox is recorded by name rather than by foreign key so the core module can be installed
    without the optional sandboxes module; attribution survives either module layout.
    """

    deployment = models.ForeignKey(ModelDeployment, on_delete=models.CASCADE, related_name="metric_samples")
    sandbox_name = models.CharField(max_length=100, blank=True, db_index=True)
    client_id = models.CharField(max_length=160, blank=True)
    metrics = models.JSONField(default=dict)
    occurred_at = models.DateTimeField(db_index=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-occurred_at", "-id"]
        indexes = [models.Index(fields=["deployment", "-occurred_at"]), models.Index(fields=["sandbox_name", "-occurred_at"])]


class ModelLogEntry(models.Model):
    """Bounded, redacted runtime log lines for a local model deployment."""

    deployment = models.ForeignKey(ModelDeployment, on_delete=models.CASCADE, related_name="log_entries")
    level = models.CharField(max_length=12, default="info")
    source = models.CharField(max_length=40, default="runtime")
    message = models.TextField()
    occurred_at = models.DateTimeField(db_index=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["-occurred_at", "-id"]
        indexes = [models.Index(fields=["deployment", "level", "-occurred_at"])]

class OverlayPeer(models.Model):
    """A WireGuard peer in the appliance overlay."""

    name = models.CharField(max_length=100, unique=True)
    public_key = models.CharField(max_length=64, blank=True)
    overlay_ip = models.GenericIPAddressField(protocol="IPv4")
    endpoint = models.CharField(max_length=255, blank=True)
    created_at = models.DateTimeField(auto_now_add=True)

    class Meta:
        ordering = ["overlay_ip"]

    def __str__(self) -> str:
        return f"{self.name} ({self.overlay_ip})"


def touch_node(node: Node) -> None:
    Node.objects.filter(pk=node.pk).update(last_seen=timezone.now())


class ModuleState(models.Model):
    """What the operator wants a module to do on the next start.

    The catalog itself is code (baked into the image); this table only remembers choices and
    whether a restart is still outstanding.
    """

    key = models.CharField(max_length=40, unique=True)
    enabled = models.BooleanField(default=True)
    pending_restart = models.BooleanField(default=False)
    updated_at = models.DateTimeField(auto_now=True)

    class Meta:
        ordering = ["key"]

    def __str__(self) -> str:
        return f"{self.key}: {'on' if self.enabled else 'off'}"
