"""API surface of the Nests module.

Each module owns its serializers, viewsets and routes; ``apps/api/urls.py`` composes them and only
includes the modules that are active.
"""
from __future__ import annotations

from drf_spectacular.utils import OpenApiParameter, extend_schema
from rest_framework import serializers, status, viewsets
from rest_framework.decorators import action
from rest_framework.response import Response
from rest_framework.routers import DefaultRouter

from apps.agentpacks.models import AgentPack
from apps.api.permissions import OperatorOnly, role_of
from apps.identity.services import audit
from apps.sandboxes.models import (
    PersistentVolume,
    Sandbox,
    SandboxFeatureControl,
    SandboxMigration,
    SandboxOperation,
    SandboxTemplate,
    TerminalSession,
    VolumeSnapshot,
)
from apps.sandboxes.services import (
    create_sandbox,
    delete_sandbox,
    reconcile_runtime,
    restart_sandbox,
    start_sandbox,
    stop_sandbox,
)
from apps.sandboxes.terminal import close_session, create_session, refresh_session, run_command


class SandboxTemplateSerializer(serializers.ModelSerializer):
    class Meta:
        model = SandboxTemplate
        fields = "__all__"
        read_only_fields = ["created_at"]


class SandboxSerializer(serializers.ModelSerializer):
    url = serializers.SerializerMethodField()

    class Meta:
        model = Sandbox
        fields = [
            "id",
            "name",
            "openshell_id",
            "workspace",
            "node",
            "model_endpoint",
            "template",
            "agent_pack_key",
            "state",
            "port",
            "spec",
            "configuration",
            "policy",
            "overlay_ip",
            "image",
            "last_error",
            "runtime_truth",
            "runtime_health",
            "enforcement_mode",
            "url",
            "created_at",
            "updated_at",
        ]
        read_only_fields = ["openshell_id", "state", "overlay_ip", "last_error", "runtime_truth",
                            "runtime_health", "updated_at"]
        # The service owns name uniqueness so a duplicate returns 409 with a stable code,
        # not a generic field error.
        extra_kwargs = {"name": {"validators": []}}

    def get_url(self, obj: Sandbox) -> str:
        return f"https://{obj.url_host}/"

    def validate_configuration(self, value):  # noqa: ANN001
        if not isinstance(value, dict):
            raise serializers.ValidationError("Configuration must be an object.")
        if {key.lower() for key in value} & {"mount", "mounts", "volumes"}:
            raise serializers.ValidationError("Mount configuration is not supported.")
        return value


class SandboxFeatureControlSerializer(serializers.ModelSerializer):
    effective_mode = serializers.CharField(read_only=True)

    class Meta:
        model = SandboxFeatureControl
        fields = "__all__"
        read_only_fields = ["sandbox", "updated_by", "created_at", "updated_at"]


class SandboxOperationSerializer(serializers.ModelSerializer):
    class Meta:
        model = SandboxOperation
        fields = "__all__"
        read_only_fields = ["requested_by", "created_at", "updated_at"]


class PersistentVolumeSerializer(serializers.ModelSerializer):
    class Meta:
        model = PersistentVolume
        fields = "__all__"
        read_only_fields = ["created_at", "updated_at"]


class VolumeSnapshotSerializer(serializers.ModelSerializer):
    class Meta:
        model = VolumeSnapshot
        fields = "__all__"
        read_only_fields = ["created_by", "created_at"]


class SandboxMigrationSerializer(serializers.ModelSerializer):
    class Meta:
        model = SandboxMigration
        fields = "__all__"
        read_only_fields = ["source_node", "state", "progress", "details", "rollback_until", "requested_by", "created_at", "updated_at"]


class MigrationPlanSerializer(serializers.Serializer):
    target_node = serializers.IntegerField(min_value=1)
    reason = serializers.CharField(max_length=300)


class MigrationReasonSerializer(serializers.Serializer):
    reason = serializers.CharField(max_length=300)


class SandboxEnforcementSerializer(serializers.Serializer):
    mode = serializers.ChoiceField(choices=["observe", "review", "strict"])
    reason = serializers.CharField(max_length=300)


class FeatureControlUpdateSerializer(serializers.Serializer):
    mode = serializers.ChoiceField(choices=["observe", "review", "strict"])
    enabled = serializers.BooleanField(default=True)
    expires_at = serializers.DateTimeField(required=False, allow_null=True)
    reason = serializers.CharField(max_length=300)


class ProcessActionSerializer(serializers.Serializer):
    pid = serializers.IntegerField(min_value=1)
    signal = serializers.ChoiceField(choices=["TERM", "KILL"], default="TERM")
    reason = serializers.CharField(max_length=300)
    confirmed = serializers.BooleanField(default=False)


class ConnectionEvaluationSerializer(serializers.Serializer):
    host = serializers.CharField(max_length=255)
    port = serializers.IntegerField(min_value=1, max_value=65535, default=443)
    protocol = serializers.CharField(max_length=30, default="https")
    feature = serializers.ChoiceField(
        choices=["openshell", "supervisor", "dns", "egress_firewall", "network", "gateway", "policy", "privacy", "runtime"],
        default="egress_firewall",
    )
    correlation_id = serializers.CharField(max_length=80, required=False, allow_blank=True)


class TerminalSessionSerializer(serializers.ModelSerializer):
    class Meta:
        model = TerminalSession
        fields = ["session_key", "title", "state", "transcript", "last_error", "created_at", "last_active_at", "closed_at"]
        read_only_fields = fields


class TerminalCreateSerializer(serializers.Serializer):
    title = serializers.CharField(max_length=120, required=False, allow_blank=True)


class TerminalInputSerializer(serializers.Serializer):
    command = serializers.CharField(max_length=32_768, allow_blank=True)


class SandboxTemplateViewSet(viewsets.ModelViewSet):
    queryset = SandboxTemplate.objects.all()
    serializer_class = SandboxTemplateSerializer
    permission_classes = [OperatorOnly]


class SandboxViewSet(viewsets.ModelViewSet):
    queryset = Sandbox.objects.select_related("template", "node", "policy")
    serializer_class = SandboxSerializer
    permission_classes = [OperatorOnly]
    lookup_field = "name"

    @extend_schema(
        tags=["sandboxes"],
        summary="Create a nest from a template or an agent pack",
        responses={201: SandboxSerializer},
    )
    def create(self, request, *args, **kwargs):  # noqa: ANN002, ANN003
        serializer = self.get_serializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        sandbox = create_sandbox(user=request.user, **serializer.validated_data)
        audit(request.user, "sandbox.create", "sandbox", sandbox.name, f"created {sandbox.name}")
        return Response(SandboxSerializer(sandbox).data, status=status.HTTP_201_CREATED)

    @extend_schema(tags=["sandboxes"], summary="Reconcile sandbox controller state with the active runtime", request=None)
    @action(detail=False, methods=["post"])
    def reconcile(self, request):  # noqa: ANN001
        result = reconcile_runtime()
        audit(request.user, "other", "sandbox_runtime", "reconcile", "reconciled sandbox runtime state", result)
        return Response(result)

    @extend_schema(tags=["sandboxes"], summary="Delete a nest through its runtime lifecycle")
    def destroy(self, request, *args, **kwargs):  # noqa: ANN002, ANN003
        sandbox = self.get_object()
        delete_sandbox(sandbox.name)
        audit(request.user, "sandbox.delete", "sandbox", sandbox.name, f"deleted {sandbox.name}")
        return Response(status=status.HTTP_204_NO_CONTENT)

    @extend_schema(tags=["sandboxes"], summary="Stop a nest without destroying it", request=None)
    @action(detail=True, methods=["post"])
    def stop(self, request, name=None):  # noqa: ANN001
        sandbox = stop_sandbox(name)
        audit(request.user, "sandbox.stop", "sandbox", name, f"stopped {name}")
        return Response(SandboxSerializer(sandbox).data)

    @extend_schema(tags=["sandboxes"], summary="Start a stopped nest", request=None)
    @action(detail=True, methods=["post"])
    def start(self, request, name=None):  # noqa: ANN001
        sandbox = start_sandbox(name)
        audit(request.user, "sandbox.start", "sandbox", name, f"started {name}")
        return Response(SandboxSerializer(sandbox).data)

    @extend_schema(tags=["sandboxes"], summary="Restart a nest", request=None)
    @action(detail=True, methods=["post"])
    def restart(self, request, name=None):  # noqa: ANN001
        from apps.sandboxes.models import SandboxOperation

        sandbox = restart_sandbox(name)
        SandboxOperation.objects.create(
            sandbox=sandbox,
            kind="restart",
            state="succeeded" if sandbox.state == "running" else "failed",
            requested_by=request.user,
            details={"runtime_truth": sandbox.runtime_truth, "runtime_health": sandbox.runtime_health},
        )
        audit(request.user, "sandbox.start", "sandbox", name, f"restarted {name}")
        return Response(SandboxSerializer(sandbox).data)

    @extend_schema(tags=["sandboxes"], summary="Configuration and policy choices for guided nest creation")
    @action(detail=False, methods=["get"], url_path="guided")
    def guided(self, request):  # noqa: ANN001
        packs = AgentPack.objects.all().order_by("name")
        return Response(
            {
                "packs": [
                    {
                        "key": pack.key,
                        "name": pack.name,
                        "description": pack.description,
                        "browser": pack.browser,
                        "defaults": pack.defaults,
                        "image": pack.image_ref,
                        "policy_profile": pack.policy_profile,
                    }
                    for pack in packs
                ],
                "configuration": {"mounts_supported": False},
                "start_requirement": "Assign an active policy before starting a nest.",
            }
        )

    @extend_schema(tags=["sandboxes"], summary="Services and reachable URLs of a nest")
    @action(detail=True, methods=["get"])
    def services(self, request, name=None):  # noqa: ANN001
        sandbox = Sandbox.objects.get(name=name)
        return Response(
            {
                "name": sandbox.name,
                "url": f"https://{sandbox.url_host}/",
                "overlay_ip": sandbox.overlay_ip,
                "ports": sandbox.template.agent_pack_key if sandbox.template else None,
            }
        )

    @extend_schema(tags=["sandboxes"], summary="Topology and recent correlated connection path")
    @action(detail=True, methods=["get"])
    def topology(self, request, name=None):  # noqa: ANN001
        from apps.containers.models import Container
        from apps.network.models import ChatTrace, PrivacyIncident, TelemetryEvent

        sandbox = self.get_object()
        events = TelemetryEvent.objects.filter(sandbox=sandbox).order_by("-occurred_at")[:200]
        targets: dict[tuple[str, int | None, str], dict] = {}
        features: dict[str, dict] = {}
        for event in events:
            key = (event.host or "unknown", event.port, event.protocol or "unknown")
            target = targets.setdefault(key, {"host": key[0], "port": key[1], "protocol": key[2],
                                               "allowed": 0, "blocked": 0, "last_outcome": ""})
            if event.outcome in {"deny", "blocked", "default_deny", "would_block"}:
                target["blocked"] += 1
            elif event.outcome in {"allow", "success", "resolved", "observed"}:
                target["allowed"] += 1
            target["last_outcome"] = event.outcome
            feature_key = event.feature or event.component or "unattributed"
            feature = features.setdefault(feature_key, {
                "feature": feature_key,
                "mode": event.feature_mode or sandbox.enforcement_mode,
                "allowed": 0,
                "blocked": 0,
                "observed": 0,
                "last_outcome": "",
                "policies": [],
            })
            if event.outcome in {"deny", "blocked", "default_deny", "would_block"}:
                feature["blocked"] += 1
            elif event.outcome == "observed":
                feature["observed"] += 1
            else:
                feature["allowed"] += 1
            feature["last_outcome"] = event.outcome
            if event.policy_name and event.policy_name not in feature["policies"]:
                feature["policies"].append(event.policy_name)
        node_containers = list(Container.objects.filter(node=sandbox.node).prefetch_related("services")) if sandbox.node_id else []
        services = [service for container in node_containers for service in container.services.all()]
        incidents = PrivacyIncident.objects.filter(sandbox=sandbox).order_by("-occurred_at")[:100]
        traces = ChatTrace.objects.filter(sandbox=sandbox).order_by("-occurred_at")[:100]
        nodes = _topology_nodes(sandbox, node_containers, services, events, incidents, traces)
        edges = [
            {"from": "agent", "to": "sandbox", "state": "healthy"},
            {"from": "agent", "to": "tools", "state": _feature_state(events, "tools")},
            {"from": "sandbox", "to": "supervisor", "state": _feature_state(events, "supervisor")},
            {"from": "supervisor", "to": "controlplane", "state": sandbox.runtime_truth},
            {"from": "sandbox", "to": "dns", "state": _hop_state(events, "dns")},
            {"from": "dns", "to": "privacy", "state": _hop_state(events, "privacy")},
            {"from": "privacy", "to": "policy", "state": _hop_state(events, "policy")},
            {"from": "policy", "to": "gateway", "state": sandbox.runtime_truth},
            {"from": "gateway", "to": "destinations", "state": _hop_state(events, "connection")},
        ]
        if sandbox.node_id:
            edges.append({"from": "gateway", "to": "node", "state": _hop_state(events, "connection")})
        if sandbox.model_endpoint_id:
            edges.append({"from": "sandbox", "to": "model", "state": "healthy" if sandbox.model_endpoint.health in {"healthy", "ready"} else "blocked"})
        return Response({"sandbox": sandbox.name, "enforcement_mode": sandbox.enforcement_mode,
                          "feature_controls": SandboxFeatureControlSerializer(sandbox.feature_controls.all(), many=True).data,
                          "feature_matrix": list(features.values()), "nodes": nodes,
                          "targets": list(targets.values()), "edges": edges,
                          "events": [event.pk for event in events]})

    @extend_schema(tags=["sandboxes"], summary="Detailed evidence and runtime data for one topology component",
                   parameters=[OpenApiParameter("element", str, OpenApiParameter.PATH)])
    @action(detail=True, methods=["get"], url_path=r"topology/(?P<element>[^/.]+)")
    def topology_detail(self, request, name=None, element=None):  # noqa: ANN001
        from apps.containers.models import Container
        from apps.core.runtime import runtime
        from apps.network.models import ChatTrace, PrivacyIncident, TelemetryEvent

        sandbox = self.get_object()
        containers = list(Container.objects.filter(node=sandbox.node).prefetch_related("services")) if sandbox.node_id else []
        services = [service for container in containers for service in container.services.all()]
        events = TelemetryEvent.objects.filter(sandbox=sandbox).order_by("-occurred_at")[:200]
        incidents = PrivacyIncident.objects.filter(sandbox=sandbox).order_by("-occurred_at")[:100]
        traces = ChatTrace.objects.filter(sandbox=sandbox).order_by("-occurred_at")[:100]
        catalogue = {item["id"]: item for item in _topology_nodes(sandbox, containers, services, events, incidents, traces)}
        item = catalogue.get(element)
        if item is None:
            raise serializers.ValidationError({"element": "Unknown topology component."})
        related = _component_events(element, events, incidents, traces)
        runtime_data = _component_runtime(element, sandbox, containers, services, runtime)
        return Response({"component": item, "runtime": runtime_data, "events": related})

    @extend_schema(tags=["sandboxes"], request=SandboxEnforcementSerializer,
                   summary="Set the sandbox-wide observe, review or strict enforcement mode")
    @action(detail=True, methods=["post"])
    def enforcement(self, request, name=None):  # noqa: ANN001
        serializer = SandboxEnforcementSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        sandbox = self.get_object()
        sandbox.enforcement_mode = serializer.validated_data["mode"]
        sandbox.save(update_fields=["enforcement_mode", "updated_at"])
        SandboxOperation.objects.create(
            sandbox=sandbox,
            kind="enforcement_mode",
            state="succeeded",
            reason=serializer.validated_data["reason"],
            requested_by=request.user,
            details={"mode": sandbox.enforcement_mode},
        )
        audit(request.user, "policy.update", "sandbox", sandbox.pk, "changed sandbox enforcement mode", {
            "mode": sandbox.enforcement_mode, "reason": serializer.validated_data["reason"],
        })
        return Response(SandboxSerializer(sandbox).data)

    @extend_schema(tags=["sandboxes"], summary="List feature-level enforcement controls")
    @action(detail=True, methods=["get"])
    def features(self, request, name=None):  # noqa: ANN001
        return Response(SandboxFeatureControlSerializer(self.get_object().feature_controls.all(), many=True).data)

    @extend_schema(tags=["sandboxes"], request=FeatureControlUpdateSerializer,
                   summary="Temporarily set one sandbox feature to observe, review or strict",
                   parameters=[OpenApiParameter("feature", str, OpenApiParameter.PATH)])
    @action(detail=True, methods=["post"], url_path=r"features/(?P<feature>[^/.]+)")
    def feature(self, request, name=None, feature=None):  # noqa: ANN001
        serializer = FeatureControlUpdateSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        sandbox = self.get_object()
        allowed = {choice[0] for choice in SandboxFeatureControl._meta.get_field("feature").choices}
        if feature not in allowed:
            raise serializers.ValidationError({"feature": "Unknown sandbox feature."})
        control, _ = SandboxFeatureControl.objects.update_or_create(
            sandbox=sandbox,
            feature=feature,
            defaults={**serializer.validated_data, "updated_by": request.user},
        )
        SandboxOperation.objects.create(
            sandbox=sandbox,
            kind="feature_control",
            state="succeeded",
            reason=control.reason,
            requested_by=request.user,
            details={"feature": feature, "mode": control.mode, "enabled": control.enabled},
        )
        audit(request.user, "policy.update", "sandbox_feature", control.pk, "changed sandbox feature control", {
            "feature": feature, "mode": control.mode, "enabled": control.enabled,
        })
        return Response(SandboxFeatureControlSerializer(control).data)

    @extend_schema(tags=["sandboxes"], summary="List named volumes and lifecycle operations")
    @action(detail=True, methods=["get"])
    def operations(self, request, name=None):  # noqa: ANN001
        sandbox = self.get_object()
        return Response({
            "operations": SandboxOperationSerializer(sandbox.operations.all()[:100], many=True).data,
            "volumes": PersistentVolumeSerializer(sandbox.persistent_volumes.all(), many=True).data,
            "snapshots": VolumeSnapshotSerializer(VolumeSnapshot.objects.filter(volume__sandbox=sandbox), many=True).data,
            "migrations": SandboxMigrationSerializer(sandbox.migrations.all(), many=True).data,
        })

    @extend_schema(tags=["sandboxes"], request=MigrationPlanSerializer,
                   summary="Plan snapshot/restore migration to an online sandbox worker")
    @action(detail=True, methods=["post"], url_path="migrations/plan")
    def migration_plan(self, request, name=None):  # noqa: ANN001
        from apps.core.models import Node
        from apps.sandboxes.migration import plan_migration

        serializer = MigrationPlanSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        target = Node.objects.filter(pk=serializer.validated_data["target_node"]).first()
        if target is None:
            raise serializers.ValidationError({"target_node": "Node does not exist."})
        migration = plan_migration(sandbox_name=name, target_node=target, user=request.user,
                                   reason=serializer.validated_data["reason"])
        audit(request.user, "other", "sandbox_migration", migration.pk, "planned sandbox migration", {
            "source": migration.source_node_id, "target": migration.target_node_id,
        })
        return Response(SandboxMigrationSerializer(migration).data, status=201)

    @extend_schema(tags=["sandboxes"], request=MigrationReasonSerializer,
                   summary="Advance a migration through snapshot, validation, cutover or rollback",
                   parameters=[OpenApiParameter("migration_id", int, OpenApiParameter.PATH)])
    @action(detail=True, methods=["post"], url_path=r"migrations/(?P<migration_id>[^/.]+)/(?P<step>snapshot|validate|cutover|rollback)")
    def migration_step(self, request, name=None, migration_id=None, step=None):  # noqa: ANN001
        from apps.sandboxes.migration import cutover, restore_and_validate, rollback, snapshot_migration
        from apps.sandboxes.models import SandboxMigration

        serializer = MigrationReasonSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        migration = SandboxMigration.objects.filter(pk=migration_id, sandbox__name=name).first()
        if migration is None:
            raise serializers.ValidationError({"migration_id": "Migration does not exist for this sandbox."})
        handlers = {
            "snapshot": lambda: snapshot_migration(migration=migration, user=request.user),
            "validate": lambda: restore_and_validate(migration=migration, user=request.user),
            "cutover": lambda: cutover(migration=migration, user=request.user),
            "rollback": lambda: rollback(migration=migration, user=request.user, reason=serializer.validated_data["reason"]),
        }
        result = handlers[step]()
        audit(request.user, "other", "sandbox_migration", result.pk, f"migration {step}", {"state": result.state})
        return Response(SandboxMigrationSerializer(result).data)

    @extend_schema(tags=["sandboxes"], summary="List currently observed sandbox processes")
    @action(detail=True, methods=["get"])
    def processes(self, request, name=None):  # noqa: ANN001
        from apps.core.runtime import runtime

        sandbox = self.get_object()
        return Response({"sandbox": sandbox.name, "processes": runtime.processes(sandbox.openshell_id or sandbox.name)})

    @extend_schema(tags=["sandboxes"], request=ProcessActionSerializer,
                   summary="Gracefully stop or force-kill an observed sandbox process")
    @action(detail=True, methods=["post"], url_path="processes/action")
    def process_action(self, request, name=None):  # noqa: ANN001
        from apps.core.runtime import runtime

        serializer = ProcessActionSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        data = serializer.validated_data
        if data["signal"] == "KILL" and role_of(request.user) != "admin":
            return Response({"error": {"code": "sandbox.force_kill_admin_required"}}, status=403)
        if data["signal"] == "KILL" and not data["confirmed"]:
            return Response({"error": {"code": "sandbox.force_kill_confirmation_required"}}, status=409)
        sandbox = self.get_object()
        result = runtime.signal_process(sandbox.openshell_id or sandbox.name, data["pid"], data["signal"])
        SandboxOperation.objects.create(
            sandbox=sandbox,
            kind="process_kill" if data["signal"] == "KILL" else "process_stop",
            state="succeeded",
            reason=data["reason"],
            requested_by=request.user,
            details=result,
        )
        audit(request.user, "other", "sandbox_process", data["pid"], "requested process signal", {
            **result, "reason": data["reason"],
        })
        return Response(result)

    @extend_schema(tags=["sandboxes"], request=ConnectionEvaluationSerializer,
                   summary="Evaluate an outbound connection and record the exact policy/feature decision")
    @action(detail=True, methods=["post"], url_path="evaluate-connection")
    def evaluate_connection(self, request, name=None):  # noqa: ANN001
        from apps.policies.decision import evaluate_connection

        serializer = ConnectionEvaluationSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        return Response(evaluate_connection(sandbox_name=name, **serializer.validated_data))

    @extend_schema(tags=["sandboxes"], methods=["get"], responses=TerminalSessionSerializer(many=True),
                   summary="List persistent terminal sessions owned by the current user")
    @extend_schema(tags=["sandboxes"], methods=["post"], request=TerminalCreateSerializer,
                   responses={201: TerminalSessionSerializer}, summary="Create one persistent terminal session for a running sandbox")
    @action(detail=True, methods=["get", "post"], url_path="terminal-sessions")
    def terminal_sessions(self, request, name=None):  # noqa: ANN001
        sandbox = self.get_object()
        if request.method == "POST":
            serializer = TerminalCreateSerializer(data=request.data)
            serializer.is_valid(raise_exception=True)
            session = create_session(sandbox_name=name, user=request.user, **serializer.validated_data)
            audit(request.user, "other", "terminal_session", session.session_key, "opened persistent terminal session", {
                "sandbox": name, "title": session.title,
            })
            return Response(TerminalSessionSerializer(session).data, status=status.HTTP_201_CREATED)
        return Response(TerminalSessionSerializer(
            sandbox.terminal_sessions.filter(created_by=request.user), many=True
        ).data)

    @extend_schema(tags=["sandboxes"], methods=["get"], responses=TerminalSessionSerializer,
                   summary="Refresh a persistent terminal transcript after browser reload",
                   parameters=[OpenApiParameter("session_key", str, OpenApiParameter.PATH)])
    @extend_schema(tags=["sandboxes"], methods=["delete"], responses=TerminalSessionSerializer,
                   summary="Close one persistent terminal session",
                   parameters=[OpenApiParameter("session_key", str, OpenApiParameter.PATH)])
    @action(detail=True, methods=["get", "delete"], url_path=r"terminal-sessions/(?P<session_key>[^/.]+)")
    def terminal_session(self, request, name=None, session_key=None):  # noqa: ANN001
        if request.method == "DELETE":
            session = close_session(sandbox_name=name, session_key=session_key, user=request.user)
            audit(request.user, "other", "terminal_session", session.session_key, "closed persistent terminal session", {
                "sandbox": name,
            })
            return Response(TerminalSessionSerializer(session).data)
        return Response(TerminalSessionSerializer(
            refresh_session(sandbox_name=name, session_key=session_key, user=request.user)
        ).data)

    @extend_schema(tags=["sandboxes"], request=TerminalInputSerializer, responses=TerminalSessionSerializer,
                   summary="Send one command to a persistent terminal session",
                   parameters=[OpenApiParameter("session_key", str, OpenApiParameter.PATH)])
    @action(detail=True, methods=["post"], url_path=r"terminal-sessions/(?P<session_key>[^/.]+)/input")
    def terminal_input(self, request, name=None, session_key=None):  # noqa: ANN001
        serializer = TerminalInputSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        session = run_command(sandbox_name=name, session_key=session_key, user=request.user,
                              command=serializer.validated_data["command"])
        audit(request.user, "other", "terminal_session", session.session_key, "sent terminal input", {
            "sandbox": name, "bytes": len(serializer.validated_data["command"].encode("utf-8")),
        })
        return Response(TerminalSessionSerializer(session).data)



def _hop_state(events, category: str) -> str:  # noqa: ANN001
    """Return the latest factual state for one topology hop."""
    event = next((item for item in events if item.category == category), None)
    if event is None:
        return "unknown"
    if event.outcome in {"deny", "blocked", "default_deny", "would_block", "failed", "timeout", "nxdomain"}:
        return "blocked"
    if event.outcome in {"allow", "success", "resolved"}:
        return "healthy"
    return "unknown"


TOPOLOGY_HELP = {
    "agent": ("Agent", "The agent process plans work and asks tools or models to act. It is kept inside the sandbox so its capabilities stay bounded."),
    "tools": ("Tools and MCP", "Tools and Model Context Protocol servers extend what an agent can do. They are capabilities and should be explicitly granted per sandbox."),
    "supervisor": ("Sandbox supervisor", "The supervisor starts and monitors sandbox processes. It is separate from the agent so lifecycle failures can be diagnosed."),
    "controlplane": ("Control plane", "The Nestbox controller stores desired configuration, audit evidence and policy decisions. It does not imply that an unprobed runtime is healthy."),
    "sandbox": ("Sandbox", "The isolated workload boundary. It contains the agent and its runtime, but not long-lived controller credentials."),
    "dns": ("DNS resolver", "Resolves destination names before connections are opened. DNS evidence shows which names the sandbox attempted to reach."),
    "privacy": ("Privacy gate", "Scans requests before cloud egress. It blocks secrets or transforms configured sensitive data; evidence is redacted."),
    "policy": ("Policy and egress firewall", "Applies the sandbox network policy and records allows, denies and review-mode would-block decisions."),
    "node": ("Sandbox worker", "The enrolled host that runs this sandbox. Its reported runtime state, containers and published ports are shown when available."),
    "model": ("Local model endpoint", "An internal model route. It avoids cloud egress when the model endpoint is healthy and assigned to this sandbox."),
    "gateway": ("OpenShell gateway", "The controlled runtime gateway that creates and supervises sandbox execution."),
    "destinations": ("Destinations and internet", "Observed external targets. This shows only connections reported to the controller, not an inferred complete network inventory."),
}


def _topology_nodes(sandbox, containers, services, events, incidents, traces):  # noqa: ANN001
    privacy_blocked = sum(item.action == "blocked" for item in incidents)
    nodes = [
        _topology_node("agent", sandbox.agent_pack_key or "agent", "agent", "healthy", {}, events),
        _topology_node("sandbox", sandbox.name, "sandbox", sandbox.state, {"overlay_ip": sandbox.overlay_ip or "not assigned", "url": f"https://{sandbox.url_host}/"}, events),
        _topology_node("tools", "Tools / MCP", "tools", "unknown", {"configured": sandbox.configuration.get("tools", []) if isinstance(sandbox.configuration, dict) else []}, events),
        _topology_node("supervisor", "Sandbox supervisor", "supervisor", _feature_state(events, "supervisor"), {}, events),
        _topology_node("controlplane", "Nestbox control plane", "controlplane", "healthy", {"configuration_updated": sandbox.updated_at}, events),
        _topology_node("dns", "DNS resolver", "dns", _hop_state(events, "dns"), {}, events),
        _topology_node("privacy", "Privacy gate", "privacy", "blocked" if privacy_blocked else "healthy", {"blocked": privacy_blocked, "traces": len(traces)}, events),
        _topology_node("policy", "Policy / egress", "policy", _hop_state(events, "policy"), {"policy": sandbox.policy.name if sandbox.policy else "not assigned"}, events),
        _topology_node("gateway", "OpenShell gateway", "gateway", sandbox.runtime_truth, {"runtime_health": sandbox.runtime_health}, events),
        _topology_node("destinations", "Destinations / internet", "destinations", _hop_state(events, "connection"), {"observed_targets": len({(event.host, event.port) for event in events if event.host})}, events),
    ]
    if sandbox.node_id:
        nodes.append(_topology_node("node", sandbox.node.name, "node", sandbox.node.status, {"containers": len(containers), "services": len(services)}, events))
    if sandbox.model_endpoint_id:
        nodes.append(_topology_node("model", sandbox.model_endpoint.name, "model", sandbox.model_endpoint.health, {}, events))
    return nodes


def _topology_node(identifier, label, kind, state, data, events):  # noqa: ANN001
    title, description = TOPOLOGY_HELP[identifier]
    matching = [event for event in events if (event.feature or event.component) == identifier]
    return {"id": identifier, "label": label, "kind": kind, "state": state, "title": title, "description": description,
            "observed_events": len(matching), "data": data}


def _component_events(element, events, incidents, traces):  # noqa: ANN001
    selected = []
    if element == "privacy":
        selected += [{"kind": "privacy_incident", "occurred_at": item.occurred_at, "outcome": item.action, "message": f"{item.detector}: {item.masked_value}", "destination": item.destination, "cloud_delivery": item.cloud_delivery} for item in incidents]
        selected += [{"kind": "chat_trace", "occurred_at": item.occurred_at, "outcome": "delivered" if item.cloud_delivery else "held", "message": item.redacted_preview, "destination": item.destination, "cloud_delivery": item.cloud_delivery} for item in traces]
    else:
        categories = {"dns": "dns", "policy": "policy", "destinations": "connection"}
        for item in events:
            if element in {"agent", "sandbox", "gateway", "node", "controlplane"} or item.category == categories.get(element) or (item.feature or item.component) == element:
                selected.append({"kind": "telemetry", "occurred_at": item.occurred_at, "outcome": item.outcome, "message": item.message, "destination": item.host, "port": item.port, "protocol": item.protocol, "detail": item.detail})
    return sorted(selected, key=lambda item: item["occurred_at"], reverse=True)[:200]


def _component_runtime(element, sandbox, containers, services, runtime):  # noqa: ANN001
    base = {"observation": "reported" if containers else "not observed", "services": [{"name": item.name, "port": item.port, "url": item.url, "public": item.is_public} for item in services]}
    if element in {"sandbox", "agent", "supervisor", "tools"}:
        base.update({"state": sandbox.state, "runtime_truth": sandbox.runtime_truth, "runtime_health": sandbox.runtime_health, "ports": sandbox.port, "processes": []})
        try:
            base["live"] = runtime.snapshot(sandbox.openshell_id or sandbox.name)
            base["processes"] = runtime.processes(sandbox.openshell_id or sandbox.name)
        except Exception:  # runtime is optional; never assert a process view exists
            base["processes_observation"] = "not observed"
        if element == "tools":
            configuration = sandbox.configuration if isinstance(sandbox.configuration, dict) else {}
            base.update({"tools": configuration.get("tools", []), "mcp_servers": configuration.get("mcp_servers", []), "capability_observation": "configured capabilities; runtime invocation requires telemetry"})
    elif element in {"node", "gateway"}:
        base["containers"] = [{"name": item.name, "role": item.role, "state": item.state, "health": item.health, "ports": item.ports, "updated_at": item.updated_at} for item in containers]
        base["live_containers"] = _live_container_observations(
            runtime, containers, None if element == "node" else {"gateway"}
        )
    elif element in {"dns", "privacy", "policy", "destinations", "controlplane"}:
        roles = {
            "dns": {"dns"}, "privacy": {"traffic"}, "policy": {"traffic"},
            "destinations": {"traffic"}, "controlplane": {"controller"},
        }[element]
        base["live_containers"] = _live_container_observations(runtime, containers, roles)
    elif element == "policy":
        base.update({"policy": sandbox.policy.name if sandbox.policy else None, "version": sandbox.policy.version if sandbox.policy else None, "enforcement_mode": sandbox.enforcement_mode})
    elif element == "privacy":
        try:
            policy = sandbox.data_privacy_policy
            base.update({"mode": policy.mode, "detectors": policy.enabled_detectors, "actions": policy.detector_actions, "retention_days": policy.retention_days})
        except Exception:
            base["policy_observation"] = "not observed"
    elif element == "controlplane":
        base.update({"sandbox_configuration_updated": sandbox.updated_at, "policy_assigned": bool(sandbox.policy_id), "operations": sandbox.operations.count(), "observation": "controller database state"})
    return base


def _live_container_observations(runtime, containers, roles):  # noqa: ANN001
    """Bounded live stats/log tails for containers relevant to one topology node.

    A runtime error for one container is represented as unavailable evidence; it
    must never hide other component data or be presented as an empty healthy log.
    """
    selected = [container for container in containers if roles is None or container.role in roles]
    observations = []
    for container in selected[:20]:
        try:
            observations.append(runtime.snapshot(container.name, log_tail=100))
        except Exception:  # a remote/local Docker runtime may be unavailable
            observations.append({"name": container.name, "observation": "not observed", "reason": "runtime snapshot unavailable"})
    return observations


def _feature_state(events, feature: str) -> str:  # noqa: ANN001
    matching = [event for event in events if event.feature == feature or event.component == feature]
    return _hop_state(matching, matching[0].category) if matching else "unknown"


router = DefaultRouter()
router.register("templates", SandboxTemplateViewSet, basename="template")
router.register("sandboxes", SandboxViewSet, basename="sandbox")

urlpatterns = router.urls
