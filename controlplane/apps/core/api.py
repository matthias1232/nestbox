"""API surface of the Core endpoints module.

Each module owns its serializers, viewsets and routes; ``apps/api/urls.py`` composes them and only
includes the modules that are active.
"""
from __future__ import annotations

from django.conf import settings
from django.contrib.auth import authenticate
from django.urls import path
from django.utils import timezone
from drf_spectacular.utils import OpenApiResponse, OpenApiTypes, extend_schema, extend_schema_serializer
from rest_framework import serializers
from rest_framework.authtoken.models import Token
from rest_framework.decorators import api_view, permission_classes
from rest_framework.permissions import AllowAny
from rest_framework.response import Response
from rest_framework.views import APIView

from apps.api.errors import Conflict, NestboxError
from apps.api.permissions import AdminOnly
from apps.core.crypto import encrypt
from apps.core.cudax import assess_library_installation, library_install_payload
from apps.core.language import language_catalog
from apps.core.model_catalog import (
    assess_resources,
    deployment_command_input,
    save_deployment_configuration,
    sync_provider_models,
    sync_source,
)
from apps.core.models import (
    Cluster,
    CudaXPackage,
    ModelCatalogEntry,
    ModelConfigurationRevision,
    ModelDeployment,
    ModelEndpoint,
    ModelLogEntry,
    ModelMetricSample,
    Node,
    NodeCommand,
    NodeLibraryInstallation,
    ProviderCatalogSource,
)
from apps.core.node_commands import claim_next, complete
from apps.core.nodes import (
    authenticate_agent,
    create_enrollment,
    heartbeat,
    issue_agent_token,
    redeem_enrollment,
)
from apps.core.runtime import runtime


class TokenRequest(serializers.Serializer):
    email = serializers.EmailField()
    password = serializers.CharField(style={"input_type": "password"})


class TokenResponse(serializers.Serializer):
    token = serializers.CharField()
    expires = serializers.CharField(required=False)


class LanguageSerializer(serializers.Serializer):
    code = serializers.CharField()
    name = serializers.CharField()
    endonym = serializers.CharField()
    direction = serializers.CharField()
    completion = serializers.IntegerField()
    experimental = serializers.BooleanField()


class ClusterSerializer(serializers.ModelSerializer):
    class Meta:
        model = Cluster
        fields = "__all__"
        read_only_fields = ["created_at", "updated_at"]


@extend_schema_serializer(component_name="ClusterNode")
class NodeSerializer(serializers.ModelSerializer):
    class Meta:
        model = Node
        fields = "__all__"
        read_only_fields = ["last_seen", "created_at"]


class ModelEndpointSerializer(serializers.ModelSerializer):
    class Meta:
        model = ModelEndpoint
        fields = "__all__"
        read_only_fields = ["created_at", "updated_at"]


class ModelCatalogEntrySerializer(serializers.ModelSerializer):
    class Meta:
        model = ModelCatalogEntry
        fields = "__all__"
        read_only_fields = ["discovered_at", "updated_at"]


class ModelConfigurationRevisionSerializer(serializers.ModelSerializer):
    class Meta:
        model = ModelConfigurationRevision
        fields = "__all__"
        read_only_fields = ["revision", "resource_assessment", "created_at", "created_by"]


class ModelDeploymentSerializer(serializers.ModelSerializer):
    class Meta:
        model = ModelDeployment
        fields = "__all__"
        read_only_fields = ["endpoint", "state", "resource_assessment", "last_error", "created_at", "updated_at", "created_by"]

    def validate(self, attrs):  # noqa: ANN001
        node = attrs.get("node") or getattr(self.instance, "node", None)
        if node is None:
            raise serializers.ValidationError({"node": "A model worker node is required."})
        if not node.accepts_models:
            raise serializers.ValidationError({"node": "Selected node is not a model worker."})
        runtime = attrs.get("runtime") or getattr(self.instance, "runtime", "vllm")
        if runtime not in {"vllm", "sglang", "tensorrt_llm", "nim", "triton"}:
            raise serializers.ValidationError({"runtime": "Unsupported runtime."})
        return attrs


class ModelConfigurationUpdateSerializer(serializers.Serializer):
    configuration = serializers.JSONField()
    note = serializers.CharField(max_length=300, required=False, allow_blank=True)
    apply = serializers.BooleanField(default=True)


class ModelLifecycleSerializer(serializers.Serializer):
    force = serializers.BooleanField(default=False)
    reason = serializers.CharField(max_length=300)


class ModelMetricIngestSerializer(serializers.Serializer):
    deployment = serializers.SlugField(max_length=100)
    sandbox = serializers.SlugField(required=False, allow_blank=True)
    client_id = serializers.CharField(max_length=160, required=False, allow_blank=True)
    metrics = serializers.JSONField()
    occurred_at = serializers.DateTimeField(required=False)


class ModelLogIngestSerializer(serializers.Serializer):
    deployment = serializers.SlugField(max_length=100)
    level = serializers.ChoiceField(choices=["debug", "info", "warning", "error", "critical"], default="info")
    source = serializers.CharField(max_length=40, default="runtime")
    message = serializers.CharField(max_length=8000)
    occurred_at = serializers.DateTimeField(required=False)


class ModelCatalogSyncSerializer(serializers.Serializer):
    provider = serializers.CharField(max_length=120)
    models = serializers.ListField(child=serializers.DictField(), min_length=1)


class ProviderCatalogSourceSerializer(serializers.ModelSerializer):
    token_configured = serializers.SerializerMethodField()

    class Meta:
        model = ProviderCatalogSource
        fields = ["id", "name", "endpoint", "token_encrypted", "token_configured", "is_active", "last_synced_at", "last_error", "created_at", "updated_at"]
        read_only_fields = ["token_configured", "last_synced_at", "last_error", "created_at", "updated_at"]
        extra_kwargs = {"token_encrypted": {"write_only": True, "required": False}}

    def get_token_configured(self, obj) -> bool:  # noqa: ANN001
        return bool(obj.token_encrypted)

    def create(self, validated_data):  # noqa: ANN001
        token = validated_data.pop("token_encrypted", "")
        return ProviderCatalogSource.objects.create(**validated_data, token_encrypted=encrypt(token))

    def update(self, instance, validated_data):  # noqa: ANN001
        token = validated_data.pop("token_encrypted", None)
        for key, value in validated_data.items():
            setattr(instance, key, value)
        if token is not None:
            instance.token_encrypted = encrypt(token)
        instance.save()
        return instance


class EnrollmentRequestSerializer(serializers.Serializer):
    node_name = serializers.SlugField(max_length=100)
    cluster = serializers.PrimaryKeyRelatedField(queryset=Cluster.objects.all(), required=False, allow_null=True)
    kind = serializers.ChoiceField(choices=["control", "sandbox_worker", "model_worker", "gateway"])
    expires_in_minutes = serializers.IntegerField(min_value=5, max_value=1440, default=30)


class EnrollmentRedeemSerializer(serializers.Serializer):
    token = serializers.CharField()
    hostname = serializers.CharField(max_length=255, required=False, allow_blank=True)
    capabilities = serializers.JSONField(required=False)


class HeartbeatSerializer(serializers.Serializer):
    capabilities = serializers.JSONField(required=False)


class NodeValidationSerializer(serializers.Serializer):
    status = serializers.ChoiceField(choices=["online", "degraded", "revoked"])
    reason = serializers.CharField(max_length=300)


class DirectAccessSerializer(serializers.Serializer):
    direct_address = serializers.CharField(max_length=255)
    direct_ports = serializers.ListField(child=serializers.IntegerField(min_value=1, max_value=65535), min_length=1)
    allowed_source_cidrs = serializers.ListField(child=serializers.CharField(max_length=64), min_length=1)
    reason = serializers.CharField(max_length=300)


class NodeCommandRequestSerializer(serializers.Serializer):
    kind = serializers.ChoiceField(choices=["health_probe", "hardware_probe", "runtime_sync"])
    input = serializers.JSONField(required=False)


class NodeCommandResultSerializer(serializers.Serializer):
    ok = serializers.BooleanField()
    result = serializers.JSONField(required=False)
    error = serializers.CharField(max_length=500, required=False, allow_blank=True)


class NodeCommandSerializer(serializers.ModelSerializer):
    class Meta:
        model = NodeCommand
        fields = "__all__"
        read_only_fields = ["state", "result", "error", "requested_by", "claimed_at", "completed_at", "created_at", "updated_at"]


class NodeRuntimeConfigSerializer(serializers.Serializer):
    name = serializers.CharField()
    openshell_id = serializers.CharField()
    state = serializers.CharField()
    image = serializers.CharField()
    workspace = serializers.CharField()
    enforcement_mode = serializers.CharField()
    policy_name = serializers.CharField(allow_null=True)
    policy_version = serializers.IntegerField(allow_null=True)
    policy_yaml = serializers.CharField(allow_blank=True)
    feature_controls = serializers.ListField()
    privacy = serializers.JSONField()




class MeSerializer(serializers.Serializer):
    email = serializers.EmailField()
    username = serializers.CharField()
    role = serializers.CharField()
    is_staff = serializers.BooleanField()


class SystemView(APIView):
    permission_classes = [AllowAny]
    authentication_classes: list = []

    @extend_schema(
        tags=["system"],
        summary="Liveness and capability",
        responses={200: OpenApiResponse(description="Version, build and runtime reachability.")},
    )
    def get(self, request):  # noqa: ANN001
        return Response(
            {
                "name": "nestbox",
                "version": settings.NESTBOX_VERSION,
                "runtime": "docker" if runtime.available() else "unavailable",
                "openshell": settings.NESTBOX_OPENSHELL_ENDPOINT,
                "authenticated": request.user.is_authenticated,
            }
        )


class MeView(APIView):
    @extend_schema(tags=["identity"], summary="Current user and role", responses=MeSerializer)
    def get(self, request):  # noqa: ANN001
        roles = set(request.user.groups.values_list("name", flat=True))
        role = next((name for name in ("admin", "operator", "viewer") if name in roles), "")
        return Response(
            MeSerializer(
                {
                    "email": request.user.email,
                    "username": request.user.username,
                    "role": role,
                    "is_staff": request.user.is_staff,
                }
            ).data
        )


class TokenCreateView(APIView):
    permission_classes = [AllowAny]
    authentication_classes: list = []

    @extend_schema(
        tags=["identity"],
        summary="Exchange email and password for an API token",
        request=TokenRequest,
        responses={200: TokenResponse, 401: OpenApiResponse(description="Invalid credentials")},
    )
    def post(self, request):  # noqa: ANN001
        serializer = TokenRequest(data=request.data)
        serializer.is_valid(raise_exception=True)
        user = authenticate(
            request, email=serializer.validated_data["email"], password=serializer.validated_data["password"]
        )
        if user is None:
            raise NestboxError(
                "Email or password is incorrect.",
                code="auth.invalid_credentials",
            )
        token, _ = Token.objects.get_or_create(user=user)
        return Response({"token": token.key})


class LanguageListView(APIView):
    permission_classes = [AllowAny]

    @extend_schema(
        tags=["identity"],
        summary="Available UI and documentation languages",
        responses={200: LanguageSerializer(many=True)},
    )
    def get(self, request):  # noqa: ANN001
        return Response(language_catalog())


class ClusterListView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["cluster"], summary="List controller-managed clusters", responses=ClusterSerializer(many=True))
    def get(self, request):  # noqa: ANN001
        return Response(ClusterSerializer(Cluster.objects.all(), many=True).data)

    @extend_schema(tags=["cluster"], request=ClusterSerializer, responses={201: ClusterSerializer})
    def post(self, request):  # noqa: ANN001
        serializer = ClusterSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        return Response(ClusterSerializer(serializer.save()).data, status=201)


class NodeListView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["cluster"], summary="List registered nodes and their explicit capabilities", responses=NodeSerializer(many=True))
    def get(self, request):  # noqa: ANN001
        return Response(NodeSerializer(Node.objects.select_related("cluster"), many=True).data)


class EnrollmentView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["cluster"], request=EnrollmentRequestSerializer,
                   summary="Create a one-time Node Agent enrollment token", responses={201: dict})
    def post(self, request):  # noqa: ANN001
        serializer = EnrollmentRequestSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        enrollment, token = create_enrollment(user=request.user, **serializer.validated_data)
        return Response({"id": enrollment.pk, "token": token, "expires_at": enrollment.expires_at}, status=201)


class EnrollmentRedeemView(APIView):
    permission_classes = [AllowAny]
    authentication_classes: list = []

    @extend_schema(tags=["cluster"], request=EnrollmentRedeemSerializer,
                   summary="Redeem a one-time enrollment from an outbound Node Agent", responses={201: NodeSerializer})
    def post(self, request):  # noqa: ANN001
        serializer = EnrollmentRedeemSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        node = redeem_enrollment(**serializer.validated_data)
        return Response({**NodeSerializer(node).data, "agent_token": issue_agent_token(node=node)}, status=201)


class NodeHeartbeatView(APIView):
    permission_classes = [AllowAny]
    authentication_classes: list = []

    @extend_schema(tags=["cluster"], request=HeartbeatSerializer, summary="Record a Node Agent heartbeat", responses=NodeSerializer)
    def post(self, request, name):  # noqa: ANN001
        serializer = HeartbeatSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        node = Node.objects.filter(name=name).first()
        token = request.headers.get("Authorization", "").removeprefix("Bearer ").strip()
        if node is None or not authenticate_agent(node=node, token=token):
            return Response({"error": {"code": "node.authentication_failed"}}, status=403)
        return Response(NodeSerializer(heartbeat(node_name=name, **serializer.validated_data)).data)


class NodeValidationView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["cluster"], request=NodeValidationSerializer,
                   summary="Validate, degrade or revoke an enrolled node", responses=NodeSerializer)
    def post(self, request, name):  # noqa: ANN001
        serializer = NodeValidationSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        node = Node.objects.filter(name=name).first()
        if node is None:
            return Response({"error": {"code": "node.not_found"}}, status=404)
        node.status = serializer.validated_data["status"]
        node.save(update_fields=["status"])
        from apps.identity.services import audit

        audit(request.user, "other", "node", node.name, "changed node validation state", {
            "status": node.status, "reason": serializer.validated_data["reason"],
        })
        return Response(NodeSerializer(node).data)


class DirectAccessView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["cluster"], request=DirectAccessSerializer,
                   summary="Explicitly opt a node into direct access with address, ports and source allowlist",
                   responses=NodeSerializer)
    def post(self, request, name):  # noqa: ANN001
        serializer = DirectAccessSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        node = Node.objects.filter(name=name).first()
        if node is None:
            return Response({"error": {"code": "node.not_found"}}, status=404)
        if node.status != "online":
            return Response({"error": {"code": "node.not_validated"}}, status=409)
        node.connection_mode = "direct_node"
        node.direct_address = serializer.validated_data["direct_address"]
        node.direct_ports = serializer.validated_data["direct_ports"]
        node.allowed_source_cidrs = serializer.validated_data["allowed_source_cidrs"]
        node.save(update_fields=["connection_mode", "direct_address", "direct_ports", "allowed_source_cidrs"])
        from apps.identity.services import audit

        audit(request.user, "other", "node", node.name, "enabled direct node access", {
            "ports": node.direct_ports, "allowlist": node.allowed_source_cidrs,
            "reason": serializer.validated_data["reason"],
        })
        return Response(NodeSerializer(node).data)


class NodeCommandView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["cluster"], request=NodeCommandRequestSerializer, responses={201: NodeCommandSerializer},
                   summary="Queue a whitelist-bounded command for an enrolled Node Agent")
    def post(self, request, name):  # noqa: ANN001
        serializer = NodeCommandRequestSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        node = Node.objects.filter(name=name, status="online").first()
        if node is None:
            return Response({"error": {"code": "node.not_validated"}}, status=409)
        command = NodeCommand.objects.create(node=node, requested_by=request.user, **serializer.validated_data)
        from apps.identity.services import audit

        audit(request.user, "other", "node_command", command.pk, "queued node command", {"node": name, "kind": command.kind})
        return Response(NodeCommandSerializer(command).data, status=201)


class NodeCommandClaimView(APIView):
    permission_classes = [AllowAny]
    authentication_classes: list = []

    @extend_schema(tags=["cluster"], request=None, responses={200: NodeCommandSerializer, 204: None},
                   summary="Let an authenticated Node Agent claim its next queued command")
    def post(self, request, name):  # noqa: ANN001
        node = _authenticated_node(request, name)
        command = claim_next(node=node)
        return Response(NodeCommandSerializer(command).data) if command else Response(status=204)


class NodeCommandCompleteView(APIView):
    permission_classes = [AllowAny]
    authentication_classes: list = []

    @extend_schema(tags=["cluster"], request=NodeCommandResultSerializer, responses=NodeCommandSerializer,
                   summary="Let an authenticated Node Agent finish one claimed command")
    def post(self, request, name, command_id):  # noqa: ANN001
        serializer = NodeCommandResultSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        node = _authenticated_node(request, name)
        return Response(NodeCommandSerializer(complete(node=node, command_id=command_id, **serializer.validated_data)).data)


class NodeRuntimeConfigView(APIView):
    permission_classes = [AllowAny]
    authentication_classes: list = []

    @extend_schema(tags=["cluster"], responses=NodeRuntimeConfigSerializer(many=True),
                   summary="Let an authenticated Node Agent fetch assigned sandbox runtime and policy configuration")
    def get(self, request, name):  # noqa: ANN001
        node = _authenticated_node(request, name)
        from apps.sandboxes.models import Sandbox

        sandboxes = Sandbox.objects.filter(node=node).select_related("policy").prefetch_related("feature_controls")
        from apps.network.privacy import DEFAULT_ACTIONS, DEFAULT_DETECTORS, ensure_sandbox_policy
        return Response([
            {
                "name": sandbox.name,
                "openshell_id": sandbox.openshell_id,
                "state": sandbox.state,
                "image": sandbox.image,
                "workspace": sandbox.workspace,
                "enforcement_mode": sandbox.enforcement_mode,
                "policy_name": sandbox.policy.name if sandbox.policy else None,
                "policy_version": sandbox.policy.version if sandbox.policy else None,
                "policy_yaml": sandbox.policy.yaml_text if sandbox.policy and sandbox.policy.is_active else "",
                "feature_controls": [
                    {"feature": control.feature, "mode": control.effective_mode, "enabled": control.enabled,
                     "expires_at": control.expires_at}
                    for control in sandbox.feature_controls.all()
                ],
                "privacy": _runtime_privacy_config(sandbox, ensure_sandbox_policy(sandbox), DEFAULT_DETECTORS, DEFAULT_ACTIONS),
            }
            for sandbox in sandboxes
        ])


def _runtime_privacy_config(sandbox, policy, detectors, actions) -> dict:  # noqa: ANN001
    """Only policy metadata is sent to the local pre-egress proxy, never evidence or chat data."""
    return {
        "endpoint": "/api/v1/privacy/agent-inspect/",
        "required_before_cloud_egress": True,
        "sandbox": sandbox.name,
        "mode": policy.mode if policy else "strict",
        "detectors": policy.enabled_detectors if policy and policy.enabled_detectors else detectors,
        "actions": {**actions, **(policy.detector_actions if policy else {})},
        "block_cloud_egress": policy.block_cloud_egress if policy else True,
        "local_review_enabled": policy.local_review_enabled if policy else False,
    }


def _authenticated_node(request, name: str) -> Node:  # noqa: ANN001
    node = Node.objects.filter(name=name).first()
    token = request.headers.get("Authorization", "").removeprefix("Bearer ").strip()
    if node is None or not authenticate_agent(node=node, token=token):
        from rest_framework.exceptions import PermissionDenied

        raise PermissionDenied("Node authentication failed.")
    return node


class ModelEndpointListView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["cluster"], summary="List internal model endpoints", responses=ModelEndpointSerializer(many=True))
    def get(self, request):  # noqa: ANN001
        return Response(ModelEndpointSerializer(ModelEndpoint.objects.select_related("node"), many=True).data)

    @extend_schema(tags=["cluster"], request=ModelEndpointSerializer, responses={201: ModelEndpointSerializer})
    def post(self, request):  # noqa: ANN001
        serializer = ModelEndpointSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        endpoint = serializer.save()
        if not endpoint.node.accepts_models:
            endpoint.delete()
            raise Conflict("This node is not registered as a model worker.", code="node.models_not_supported")
        return Response(ModelEndpointSerializer(endpoint).data, status=201)


class ModelCatalogView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["cluster"], summary="List models discovered from configured providers", responses=ModelCatalogEntrySerializer(many=True))
    def get(self, request):  # noqa: ANN001
        return Response(ModelCatalogEntrySerializer(ModelCatalogEntry.objects.all(), many=True).data)

    @extend_schema(tags=["cluster"], request=ModelCatalogSyncSerializer,
                   summary="Store a provider discovery scan without replacing prior model versions", responses={201: ModelCatalogEntrySerializer(many=True)})
    def post(self, request):  # noqa: ANN001
        serializer = ModelCatalogSyncSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        models = sync_provider_models(provider=serializer.validated_data["provider"],
                                     entries=serializer.validated_data["models"])
        return Response(ModelCatalogEntrySerializer(models, many=True).data, status=201)


class ModelDeploymentListView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["models"], summary="List local model deployments and resource assessments", responses=ModelDeploymentSerializer(many=True))
    def get(self, request):  # noqa: ANN001
        return Response(ModelDeploymentSerializer(ModelDeployment.objects.select_related("node", "endpoint", "catalog_entry"), many=True).data)

    @extend_schema(tags=["models"], summary="Create a local model deployment, even when force-install is required", request=ModelDeploymentSerializer, responses={201: ModelDeploymentSerializer})
    def post(self, request):  # noqa: ANN001
        serializer = ModelDeploymentSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        deployment = serializer.save(created_by=request.user)
        revision = save_deployment_configuration(deployment=deployment, configuration=deployment.configuration,
                                                 user=request.user, note="Initial deployment configuration")
        from apps.identity.services import audit
        audit(request.user, "other", "model_deployment", deployment.name, "created model deployment", {"revision": revision.revision})
        return Response(ModelDeploymentSerializer(deployment).data, status=201)


class ModelDeploymentDetailView(APIView):
    permission_classes = [AdminOnly]

    def _get(self, name):
        deployment = ModelDeployment.objects.select_related("node", "endpoint").filter(name=name).first()
        if deployment is None:
            from rest_framework.exceptions import NotFound
            raise NotFound("Model deployment not found.")
        return deployment

    @extend_schema(tags=["models"], responses=ModelDeploymentSerializer)
    def get(self, request, name):  # noqa: ANN001
        return Response(ModelDeploymentSerializer(self._get(name)).data)


class ModelDeploymentConfigView(ModelDeploymentDetailView):
    @extend_schema(tags=["models"], summary="Save a versioned runtime configuration and optionally apply it live", request=ModelConfigurationUpdateSerializer, responses=ModelConfigurationRevisionSerializer)
    def post(self, request, name):  # noqa: ANN001
        serializer = ModelConfigurationUpdateSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        deployment = self._get(name)
        data = serializer.validated_data
        revision = save_deployment_configuration(deployment=deployment, user=request.user,
                                                 configuration=data["configuration"], note=data["note"])
        if data["apply"]:
            NodeCommand.objects.create(node=deployment.node, kind="model_apply_config", requested_by=request.user,
                                       input=deployment_command_input(deployment))
        from apps.identity.services import audit
        audit(request.user, "other", "model_deployment", deployment.name, "saved model configuration", {"revision": revision.revision})
        return Response(ModelConfigurationRevisionSerializer(revision).data)


class ModelDeploymentLifecycleView(ModelDeploymentDetailView):
    @extend_schema(tags=["models"], summary="Queue a bounded Node Agent model lifecycle operation", request=ModelLifecycleSerializer, responses=NodeCommandSerializer)
    def post(self, request, name, operation):  # noqa: ANN001
        serializer = ModelLifecycleSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        deployment = self._get(name)
        assessment = assess_resources(node=deployment.node, configuration=deployment.configuration,
                                      reserved_vram_mb=deployment.reserved_vram_mb, reserved_memory_mb=deployment.reserved_memory_mb)
        deployment.resource_assessment = assessment
        force = serializer.validated_data["force"]
        if operation in {"install", "start"} and not assessment["runnable"] and not (force or deployment.force_install):
            return Response({"error": {"code": "model.resource_warning_requires_force", "message": "Resource assessment contains warnings; retry with force=true to proceed.", "details": assessment}}, status=409)
        command_kind = {"install": "model_install", "start": "model_start", "stop": "model_stop", "probe": "model_probe"}[operation]
        deployment.state = {"install": "installing", "start": "starting", "stop": "stopped"}.get(operation, deployment.state)
        deployment.save(update_fields=["state", "resource_assessment", "updated_at"])
        command = NodeCommand.objects.create(node=deployment.node, kind=command_kind, requested_by=request.user,
                                             input={**deployment_command_input(deployment), "force": force, "reason": serializer.validated_data["reason"]})
        from apps.identity.services import audit
        audit(request.user, "other", "model_deployment", deployment.name, f"queued model {operation}", {"force": force, "command": command.pk})
        return Response(NodeCommandSerializer(command).data, status=201)


class ModelDeploymentObservabilityView(ModelDeploymentDetailView):
    @extend_schema(tags=["models"], summary="Return local time-series samples, consumers and filtered runtime logs", responses={200: OpenApiTypes.OBJECT})
    def get(self, request, name):  # noqa: ANN001
        deployment = self._get(name)
        limit = min(max(int(request.query_params.get("limit", 200)), 1), 1000)
        level = request.query_params.get("level", "")
        logs = deployment.log_entries.all()
        if level:
            logs = logs.filter(level=level)
        samples = deployment.metric_samples.all()[:limit]
        return Response({"deployment": deployment.name, "samples": [{"occurred_at": sample.occurred_at, "sandbox": sample.sandbox_name, "client_id": sample.client_id, "metrics": sample.metrics} for sample in samples], "logs": [{"occurred_at": entry.occurred_at, "level": entry.level, "source": entry.source, "message": entry.message} for entry in logs[:limit]], "consumers": list(deployment.metric_samples.exclude(sandbox_name="").values_list("sandbox_name", flat=True).distinct())})


class CudaXPackageSerializer(serializers.ModelSerializer):
    class Meta:
        model = CudaXPackage
        fields = "__all__"
        read_only_fields = ["created_at", "updated_at"]


class NodeLibraryInstallationSerializer(serializers.ModelSerializer):
    package_key = serializers.CharField(source="package.key", read_only=True)
    package_name = serializers.CharField(source="package.name", read_only=True)
    node_name = serializers.CharField(source="node.name", read_only=True)

    class Meta:
        model = NodeLibraryInstallation
        fields = "__all__"
        read_only_fields = ["state", "assessment", "last_error", "installed_at", "created_at", "updated_at", "created_by"]

    def validate(self, attrs):  # noqa: ANN001
        package = attrs.get("package") or getattr(self.instance, "package", None)
        node = attrs.get("node") or getattr(self.instance, "node", None)
        if package is None or node is None:
            raise serializers.ValidationError("A package and a node are required.")
        if not attrs.get("version"):
            attrs["version"] = package.version
        return attrs


class CudaXPackageView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["models"], summary="List the editable CUDA-X component catalog", responses=CudaXPackageSerializer(many=True))
    def get(self, request):  # noqa: ANN001
        packages = CudaXPackage.objects.filter(is_active=True)
        if request.query_params.get("category"):
            packages = packages.filter(category=request.query_params["category"])
        return Response(CudaXPackageSerializer(packages, many=True).data)

    @extend_schema(tags=["models"], summary="Add a custom CUDA-X component to the catalog", request=CudaXPackageSerializer, responses={201: CudaXPackageSerializer})
    def post(self, request):  # noqa: ANN001
        serializer = CudaXPackageSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        package = serializer.save()
        from apps.identity.services import audit
        audit(request.user, "other", "cudax_package", package.key, "created CUDA-X component")
        return Response(CudaXPackageSerializer(package).data, status=201)


class NodeLibraryInstallationView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["models"], summary="List assigned CUDA-X libraries per node and their warnings", responses=NodeLibraryInstallationSerializer(many=True))
    def get(self, request):  # noqa: ANN001
        installations = NodeLibraryInstallation.objects.select_related("node", "package")
        if request.query_params.get("node"):
            installations = installations.filter(node__name=request.query_params["node"])
        if request.query_params.get("package"):
            installations = installations.filter(package__key=request.query_params["package"])
        return Response(NodeLibraryInstallationSerializer(installations, many=True).data)

    @extend_schema(tags=["models"], summary="Assign a CUDA-X library to a node; unsupported hardware only produces warnings", request=NodeLibraryInstallationSerializer, responses={201: NodeLibraryInstallationSerializer})
    def post(self, request):  # noqa: ANN001
        serializer = NodeLibraryInstallationSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        data = serializer.validated_data
        installation, _ = NodeLibraryInstallation.objects.update_or_create(
            node=data["node"], package=data["package"], version=data.get("version") or data["package"].version,
            defaults={"force_install": data.get("force_install", False), "created_by": request.user},
        )
        installation.assessment = assess_library_installation(node=installation.node, package=installation.package,
                                                              force_install=installation.force_install)
        installation.state = "planned"
        installation.save(update_fields=["assessment", "state", "updated_at"])
        from apps.identity.services import audit
        audit(request.user, "other", "node_library", str(installation.pk), "assigned CUDA-X library to node",
              {"node": installation.node.name, "package": installation.package.key,
               "warnings": installation.assessment.get("warnings", [])})
        return Response(NodeLibraryInstallationSerializer(installation).data, status=201)


class NodeLibraryBulkView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["models"], summary="Assign one CUDA-X library to several nodes at once", request=OpenApiTypes.OBJECT, responses={201: OpenApiTypes.OBJECT})
    def post(self, request):  # noqa: ANN001
        package = CudaXPackage.objects.filter(key=str(request.data.get("package") or "")).first()
        nodes = Node.objects.filter(name__in=list(request.data.get("nodes") or []))
        if package is None or not nodes:
            return Response({"error": {"code": "cudax.invalid_selection", "message": "Provide a package key and at least one node name."}}, status=400)
        results = []
        for node in nodes:
            installation, _ = NodeLibraryInstallation.objects.update_or_create(
                node=node, package=package, version=package.version,
                defaults={"force_install": bool(request.data.get("force_install")), "created_by": request.user},
            )
            installation.assessment = assess_library_installation(node=node, package=package,
                                                                 force_install=installation.force_install)
            installation.state = "planned"
            installation.save(update_fields=["assessment", "state", "updated_at"])
            results.append(NodeLibraryInstallationSerializer(installation).data)
        return Response({"assignments": results}, status=201)


class NodeLibraryLifecycleView(APIView):
    permission_classes = [AdminOnly]

    def _get(self, pk: int) -> NodeLibraryInstallation:
        installation = NodeLibraryInstallation.objects.select_related("node", "package").filter(pk=pk).first()
        if installation is None:
            from rest_framework.exceptions import NotFound
            raise NotFound("CUDA-X installation not found.")
        return installation

    @extend_schema(tags=["models"], summary="Install or remove a CUDA-X library on its assigned node, warnings included", request=ModelLifecycleSerializer, responses={201: OpenApiTypes.OBJECT})
    def post(self, request, pk, operation):  # noqa: ANN001
        serializer = ModelLifecycleSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        installation = self._get(pk)
        force = serializer.validated_data["force"] or installation.force_install
        installation.assessment = assess_library_installation(node=installation.node, package=installation.package,
                                                              force_install=force)
        installation.force_install = force
        if operation == "install":
            installation.state = "queued"
            kind = "cuda_install"
        elif operation == "remove":
            installation.state = "removed"
            kind = "cuda_remove"
        else:
            return Response({"error": {"code": "cudax.unsupported_operation"}}, status=400)
        installation.save(update_fields=["assessment", "force_install", "state", "updated_at"])
        command = NodeCommand.objects.create(node=installation.node, kind=kind, requested_by=request.user,
                                             input={**library_install_payload(installation=installation),
                                                    "reason": serializer.validated_data["reason"]})
        from apps.identity.services import audit
        audit(request.user, "other", "node_library", str(installation.pk), f"queued CUDA-X {operation}",
              {"warnings": installation.assessment.get("warnings", []), "command": command.pk})
        return Response({"installation": NodeLibraryInstallationSerializer(installation).data,
                         "command": NodeCommandSerializer(command).data}, status=201)


class ModelDeploymentLibrariesView(ModelDeploymentDetailView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["models"], summary="Assign CUDA-X installations on the same node to a model deployment", request=OpenApiTypes.OBJECT, responses={200: OpenApiTypes.OBJECT})
    def post(self, request, name):  # noqa: ANN001
        deployment = self._get(name)
        ids = [int(value) for value in (request.data.get("installations") or [])]
        installations = NodeLibraryInstallation.objects.filter(pk__in=ids, node=deployment.node)
        if len(installations) != len(set(ids)):
            return Response({"error": {"code": "cudax.node_mismatch", "message": "Every library must be installed on the model's node."}}, status=400)
        deployment.libraries.set(installations)
        warnings = [warning for installation in installations for warning in installation.assessment.get("warnings", [])]
        return Response({"deployment": deployment.name, "libraries": NodeLibraryInstallationSerializer(installations, many=True).data,
                         "warnings": warnings})


class ModelMetricsIngestView(APIView):
    permission_classes = [AllowAny]
    authentication_classes: list = []

    @extend_schema(tags=["models"], summary="Ingest redacted model metrics from an authenticated Node Agent", request=ModelMetricIngestSerializer, responses={201: OpenApiTypes.OBJECT})
    def post(self, request):  # noqa: ANN001
        serializer = ModelMetricIngestSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        data = serializer.validated_data
        deployment = ModelDeployment.objects.select_related("node").filter(name=data["deployment"]).first()
        token = request.headers.get("Authorization", "").removeprefix("Bearer ").strip()
        if deployment is None or not authenticate_agent(node=deployment.node, token=token):
            return Response({"error": {"code": "node.authentication_failed"}}, status=403)
        sandbox_name = str(data.get("sandbox") or "")
        if sandbox_name:
            from django.apps import apps as django_apps
            if django_apps.is_installed("apps.sandboxes"):
                from apps.sandboxes.models import Sandbox
                sandbox = Sandbox.objects.filter(name=sandbox_name).first()
                if sandbox is None or sandbox.model_endpoint_id != deployment.endpoint_id:
                    return Response({"error": {"code": "model.sandbox_not_assigned"}}, status=403)
        sample = ModelMetricSample.objects.create(deployment=deployment, sandbox_name=sandbox_name, client_id=data.get("client_id", ""), metrics=data["metrics"], occurred_at=data.get("occurred_at") or timezone.now())
        return Response({"id": sample.pk}, status=201)


class ModelLogsIngestView(APIView):
    permission_classes = [AllowAny]
    authentication_classes: list = []

    @extend_schema(tags=["models"], summary="Ingest a redacted model runtime log entry from an authenticated Node Agent", request=ModelLogIngestSerializer, responses={201: OpenApiTypes.OBJECT})
    def post(self, request):  # noqa: ANN001
        serializer = ModelLogIngestSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        data = serializer.validated_data
        deployment = ModelDeployment.objects.select_related("node").filter(name=data["deployment"]).first()
        token = request.headers.get("Authorization", "").removeprefix("Bearer ").strip()
        if deployment is None or not authenticate_agent(node=deployment.node, token=token):
            return Response({"error": {"code": "node.authentication_failed"}}, status=403)
        from apps.network.telemetry import redact
        entry = ModelLogEntry.objects.create(deployment=deployment, level=data["level"], source=data["source"], message=str(redact(data["message"]))[:8000], occurred_at=data.get("occurred_at") or timezone.now())
        return Response({"id": entry.pk}, status=201)


class ProviderCatalogSourceView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["cluster"], responses=ProviderCatalogSourceSerializer(many=True),
                   summary="List model catalog sources without exposing provider credentials")
    def get(self, request):  # noqa: ANN001
        return Response(ProviderCatalogSourceSerializer(ProviderCatalogSource.objects.all(), many=True).data)

    @extend_schema(tags=["cluster"], request=ProviderCatalogSourceSerializer, responses={201: ProviderCatalogSourceSerializer},
                   summary="Configure a model catalog source")
    def post(self, request):  # noqa: ANN001
        serializer = ProviderCatalogSourceSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        return Response(ProviderCatalogSourceSerializer(serializer.save()).data, status=201)


class ProviderCatalogSyncView(APIView):
    permission_classes = [AdminOnly]

    @extend_schema(tags=["cluster"], request=OpenApiTypes.NONE, responses=ModelCatalogEntrySerializer(many=True),
                   summary="Fetch an active OpenAI-compatible provider model catalog")
    def post(self, request, pk):  # noqa: ANN001
        source = ProviderCatalogSource.objects.filter(pk=pk, is_active=True).first()
        if source is None:
            return Response({"error": {"code": "provider_source.not_found"}}, status=404)
        return Response(ModelCatalogEntrySerializer(sync_source(source=source), many=True).data)


@extend_schema(
    tags=["system"],
    summary="API root: every collection and the documentation entry points",
    responses={200: OpenApiResponse(description="Map of collection URLs and doc endpoints.")},
)
@api_view(["GET"])
@permission_classes([AllowAny])
def api_root(request):
    base = request.build_absolute_uri("/api/v1/")
    return Response(
        {
            "system": f"{base}system/",
            "me": f"{base}me/",
            "containers": f"{base}containers/",
            "sandboxes": f"{base}sandboxes/",
            "templates": f"{base}templates/",
            "policies": f"{base}policies/",
            "agent_packs": f"{base}agent-packs/",
            "builds": f"{base}builds/",
            "backups": f"{base}backups/",
            "audit": f"{base}audit/",
            "schema": request.build_absolute_uri("/api/schema/"),
            "docs": request.build_absolute_uri("/api/docs/"),
            "redoc": request.build_absolute_uri("/api/redoc/"),
        }
    )


urlpatterns = [
    path("system/", SystemView.as_view(), name="system"),
    path("me/", MeView.as_view(), name="me"),
    path("identity/tokens/", TokenCreateView.as_view(), name="token-create"),
    path("identity/languages/", LanguageListView.as_view(), name="languages"),
    path("clusters/", ClusterListView.as_view(), name="clusters"),
    path("nodes/", NodeListView.as_view(), name="nodes"),
    path("nodes/enrollments/", EnrollmentView.as_view(), name="node-enrollments"),
    path("nodes/enroll/", EnrollmentRedeemView.as_view(), name="node-enroll"),
    path("nodes/<str:name>/heartbeat/", NodeHeartbeatView.as_view(), name="node-heartbeat"),
    path("nodes/<str:name>/validation/", NodeValidationView.as_view(), name="node-validation"),
    path("nodes/<str:name>/direct-access/", DirectAccessView.as_view(), name="node-direct-access"),
    path("nodes/<str:name>/commands/", NodeCommandView.as_view(), name="node-commands"),
    path("nodes/<str:name>/commands/claim/", NodeCommandClaimView.as_view(), name="node-command-claim"),
    path("nodes/<str:name>/commands/<int:command_id>/complete/", NodeCommandCompleteView.as_view(), name="node-command-complete"),
    path("nodes/<str:name>/runtime-config/", NodeRuntimeConfigView.as_view(), name="node-runtime-config"),
    path("model-endpoints/", ModelEndpointListView.as_view(), name="model-endpoints"),
    path("model-catalog/", ModelCatalogView.as_view(), name="model-catalog"),
    path("model-deployments/", ModelDeploymentListView.as_view(), name="model-deployments"),
    path("model-deployments/<str:name>/", ModelDeploymentDetailView.as_view(), name="model-deployment"),
    path("model-deployments/<str:name>/config/", ModelDeploymentConfigView.as_view(), name="model-deployment-config"),
    path("model-deployments/<str:name>/observability/", ModelDeploymentObservabilityView.as_view(), name="model-deployment-observability"),
    path("model-deployments/<str:name>/libraries/", ModelDeploymentLibrariesView.as_view(), name="model-deployment-libraries"),
    path("model-deployments/<str:name>/<str:operation>/", ModelDeploymentLifecycleView.as_view(), name="model-deployment-lifecycle"),
    path("cuda-x/packages/", CudaXPackageView.as_view(), name="cudax-packages"),
    path("cuda-x/installations/", NodeLibraryInstallationView.as_view(), name="cudax-installations"),
    path("cuda-x/installations/bulk/", NodeLibraryBulkView.as_view(), name="cudax-installations-bulk"),
    path("cuda-x/installations/<int:pk>/<str:operation>/", NodeLibraryLifecycleView.as_view(), name="cudax-installation-lifecycle"),
    path("model-metrics/ingest/", ModelMetricsIngestView.as_view(), name="model-metrics-ingest"),
    path("model-logs/ingest/", ModelLogsIngestView.as_view(), name="model-logs-ingest"),
    path("provider-catalog-sources/", ProviderCatalogSourceView.as_view(), name="provider-catalog-sources"),
    path("provider-catalog-sources/<int:pk>/sync/", ProviderCatalogSyncView.as_view(), name="provider-catalog-sync"),
]
