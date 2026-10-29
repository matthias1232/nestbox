"""API surface of the Network module.

Each module owns its serializers, viewsets and routes; ``apps/api/urls.py`` composes them and only
includes the modules that are active.
"""
from __future__ import annotations

import hashlib

from django.db.models import Count
from drf_spectacular.utils import OpenApiParameter, OpenApiResponse, extend_schema
from rest_framework import serializers, status, viewsets
from rest_framework.decorators import action
from rest_framework.permissions import AllowAny
from rest_framework.response import Response
from rest_framework.routers import DefaultRouter

from apps.api.permissions import AdminOnly, OperatorOnly, ViewerOnly
from apps.core.models import OverlayPeer
from apps.identity.services import audit
from apps.network.models import (
    AccessChangeRequest,
    Certificate,
    ChatTrace,
    DataPrivacyPolicy,
    DnsRecord,
    NetworkProfile,
    PrivacyAllowlist,
    PrivacyIncident,
    PrivacyReport,
    ProxyRoute,
    TelemetryEvent,
)
from apps.network.privacy import DEFAULT_DETECTORS, inspect_and_record
from apps.network.telemetry import create_minimal_draft, record_event


class CertificateSerializer(serializers.ModelSerializer):
    days_left = serializers.SerializerMethodField()

    class Meta:
        model = Certificate
        fields = [
            "id", "fqdn", "issuer", "source", "status", "expires_at", "days_left",
            "cert_pem", "chain_pem", "key_pem_encrypted", "last_error",
            "created_at", "updated_at",
        ]
        read_only_fields = ["created_at", "updated_at", "status"]
        extra_kwargs = {"key_pem_encrypted": {"write_only": True}}

    def get_days_left(self, obj: Certificate) -> int | None:
        from apps.tls.services import days_left

        return days_left(obj)


class NetworkProfileSerializer(serializers.ModelSerializer):
    class Meta:
        model = NetworkProfile
        fields = "__all__"
        read_only_fields = ["created_at", "updated_at", "last_applied_at", "last_good_yaml"]


class DnsRecordSerializer(serializers.ModelSerializer):
    class Meta:
        model = DnsRecord
        fields = "__all__"
        read_only_fields = ["created_at"]


class ProxyRouteSerializer(serializers.ModelSerializer):
    class Meta:
        model = ProxyRoute
        fields = "__all__"
        read_only_fields = ["created_at"]


class OverlayPeerSerializer(serializers.ModelSerializer):
    class Meta:
        model = OverlayPeer
        fields = "__all__"
        read_only_fields = ["created_at"]


class TelemetryEventSerializer(serializers.ModelSerializer):
    sandbox_name = serializers.CharField(source="sandbox.name", read_only=True)
    node_name = serializers.CharField(source="node.name", read_only=True)

    class Meta:
        model = TelemetryEvent
        fields = "__all__"
        read_only_fields = ["created_at"]


class TelemetryIngestSerializer(serializers.Serializer):
    sandbox = serializers.SlugField(required=False, allow_blank=True)
    node = serializers.SlugField(required=False, allow_blank=True)
    category = serializers.ChoiceField(choices=["dns", "connection", "policy", "runtime", "node"])
    severity = serializers.ChoiceField(choices=["info", "warning", "error"], default="info")
    correlation_id = serializers.CharField(max_length=80)
    component = serializers.CharField(max_length=80, required=False, allow_blank=True)
    feature = serializers.ChoiceField(
        choices=["openshell", "supervisor", "dns", "egress_firewall", "network", "gateway", "policy", "privacy", "runtime"],
        required=False,
        allow_blank=True,
    )
    feature_mode = serializers.ChoiceField(choices=["observe", "review", "strict"], required=False, allow_blank=True)
    policy_name = serializers.CharField(max_length=100, required=False, allow_blank=True)
    policy_version = serializers.IntegerField(min_value=1, required=False, allow_null=True)
    policy_rule_id = serializers.IntegerField(min_value=1, required=False, allow_null=True)
    outcome = serializers.CharField(max_length=40, required=False, allow_blank=True)
    host = serializers.CharField(max_length=255, required=False, allow_blank=True)
    port = serializers.IntegerField(min_value=1, max_value=65535, required=False, allow_null=True)
    protocol = serializers.CharField(max_length=30, required=False, allow_blank=True)
    message = serializers.CharField(max_length=500)
    detail = serializers.JSONField(required=False)
    occurred_at = serializers.DateTimeField(required=False)


class DataPrivacyPolicySerializer(serializers.ModelSerializer):
    sandbox_name = serializers.CharField(source="sandbox.name", read_only=True, default="")

    class Meta:
        model = DataPrivacyPolicy
        fields = "__all__"
        read_only_fields = ["created_at", "updated_at"]

    def validate_enabled_detectors(self, value):  # noqa: ANN001
        invalid = sorted(set(value) - set(DEFAULT_DETECTORS))
        if invalid:
            raise serializers.ValidationError(f"Unsupported detector(s): {', '.join(invalid)}")
        return value

    def validate_detector_actions(self, value):  # noqa: ANN001
        invalid = {detector: action for detector, action in value.items()
                   if detector not in DEFAULT_DETECTORS or action not in {"block", "redact", "replace", "allow"}}
        if invalid:
            raise serializers.ValidationError("Actions must use a supported detector and block, redact, replace or allow.")
        return value


class PrivacyAllowlistSerializer(serializers.ModelSerializer):
    class Meta:
        model = PrivacyAllowlist
        fields = "__all__"
        read_only_fields = ["created_by", "created_at"]

    def validate_detector(self, value: str) -> str:
        if value not in DEFAULT_DETECTORS:
            raise serializers.ValidationError("Unsupported detector.")
        if value in {"credentials", "api_keys", "credit_cards", "iban", "national_ids"}:
            raise serializers.ValidationError("Secrets and financial identifiers cannot be allowlisted; redact or replace them instead.")
        return value


class PrivacyIncidentSerializer(serializers.ModelSerializer):
    sandbox_name = serializers.CharField(source="sandbox.name", read_only=True)
    gateway_name = serializers.CharField(source="gateway.name", read_only=True, default="")

    class Meta:
        model = PrivacyIncident
        fields = "__all__"
        read_only_fields = (
            "id", "sandbox", "gateway", "correlation_id", "detector", "action", "severity",
            "masked_value", "value_fingerprint", "destination", "cloud_delivery", "evidence",
            "occurred_at", "created_at",
        )


class ChatTraceSerializer(serializers.ModelSerializer):
    sandbox_name = serializers.CharField(source="sandbox.name", read_only=True)
    gateway_name = serializers.CharField(source="gateway.name", read_only=True, default="")

    class Meta:
        model = ChatTrace
        fields = "__all__"
        read_only_fields = (
            "id", "sandbox", "gateway", "correlation_id", "direction", "destination",
            "content_fingerprint", "redacted_preview", "cloud_delivery", "filter_version",
            "occurred_at", "created_at",
        )


class PrivacyInspectSerializer(serializers.Serializer):
    sandbox = serializers.SlugField()
    gateway = serializers.CharField(required=False, allow_blank=True)
    correlation_id = serializers.CharField(max_length=80)
    direction = serializers.ChoiceField(choices=["user_to_agent", "agent_to_cloud", "tool_to_agent", "cloud_to_agent"])
    destination = serializers.CharField(max_length=255, required=False, allow_blank=True)
    content = serializers.CharField(max_length=100_000, write_only=True)


class PrivacyAgentInspectSerializer(PrivacyInspectSerializer):
    """Same boundary decision, asserted by a node agent rather than a browser user."""

    node = serializers.SlugField()


class PrivacyDocumentInspectSerializer(PrivacyInspectSerializer):
    """Local extractors send text; the controller never uploads source documents."""

    filename = serializers.CharField(max_length=255)
    media_type = serializers.CharField(max_length=100, required=False, allow_blank=True)


class PrivacyReportRequestSerializer(serializers.Serializer):
    sandbox = serializers.SlugField(required=False, allow_blank=True)
    period_start = serializers.DateTimeField()
    period_end = serializers.DateTimeField()


class PrivacyReportSerializer(serializers.ModelSerializer):
    class Meta:
        model = PrivacyReport
        fields = "__all__"
        read_only_fields = ["created_by", "summary", "created_at"]


class AccessChangeRequestSerializer(serializers.ModelSerializer):
    class Meta:
        model = AccessChangeRequest
        fields = "__all__"
        read_only_fields = ["created_by", "approved_by", "created_at", "updated_at", "state"]


class AccessDraftSerializer(serializers.Serializer):
    source_event = serializers.IntegerField(required=False, allow_null=True)
    reason = serializers.CharField(max_length=300, required=False, allow_blank=True)


class AccessApprovalSerializer(serializers.Serializer):
    reason = serializers.CharField(max_length=300)


class CertificateViewSet(viewsets.ModelViewSet):
    queryset = Certificate.objects.all()
    serializer_class = CertificateSerializer
    permission_classes = [OperatorOnly]

    @extend_schema(
        tags=["network"],
        summary="Issue or renew a certificate",
        responses={200: OpenApiResponse(description="Renewal result with a stable error code on failure.")},
    )
    @action(detail=True, methods=["post"])
    def renew(self, request, pk=None):  # noqa: ANN001
        from apps.tls.services import refresh_status, request_letsencrypt

        cert = self.get_object()
        refresh_status(cert)
        if cert.source == "letsencrypt":
            return Response(
                request_letsencrypt(
                    cert,
                    email=request.data.get("email", ""),
                    challenge=request.data.get("challenge", "http01"),
                )
            )
        from apps.tls.services import issue_self_signed, store_certificate

        pair = issue_self_signed(cert.fqdn)
        store_certificate(cert.fqdn, source="internal_ca", cert_pem=pair.cert_pem,
                          key_pem=pair.key_pem, issuer="Nestbox internal CA")
        return Response({"ok": True, "certificate": cert.fqdn, "source": "internal_ca"})


class NetworkProfileViewSet(viewsets.ModelViewSet):
    queryset = NetworkProfile.objects.all()
    serializer_class = NetworkProfileSerializer
    permission_classes = [AdminOnly]

    @extend_schema(
        tags=["network"],
        summary="Plan a network change: diff, critical fields and risks",
        responses={200: OpenApiResponse(description="Changes, risk text and the rendered netplan.")},
    )
    @action(detail=True, methods=["get"])
    def plan(self, request, pk=None):  # noqa: ANN001
        from apps.netconfig.services import plan_change, render_diff

        profile = self.get_object()
        return Response({**plan_change(profile).as_dict(), "diff": render_diff(profile)})

    @extend_schema(
        tags=["network"],
        summary="Apply with a rollback watchdog",
        responses={200: OpenApiResponse(description="Applied or refused, with the reason.")},
    )
    @action(detail=True, methods=["post"])
    def apply(self, request, pk=None):  # noqa: ANN001
        from apps.netconfig.services import apply as apply_profile

        result = apply_profile(
            self.get_object(),
            confirm_hostname=request.data.get("confirm_hostname", ""),
            dry_run=bool(request.data.get("dry_run", False)),
        )
        audit(request.user, "other", "network_profile", pk, result["code"])
        return Response(result)


class DnsRecordViewSet(viewsets.ModelViewSet):
    queryset = DnsRecord.objects.all()
    serializer_class = DnsRecordSerializer
    permission_classes = [OperatorOnly]
    filterset_fields = ["zone", "rtype"]


class ProxyRouteViewSet(viewsets.ModelViewSet):
    queryset = ProxyRoute.objects.all()
    serializer_class = ProxyRouteSerializer
    permission_classes = [OperatorOnly]


class OverlayPeerViewSet(viewsets.ModelViewSet):
    queryset = OverlayPeer.objects.all()
    serializer_class = OverlayPeerSerializer
    permission_classes = [AdminOnly]


class TelemetryEventViewSet(viewsets.ReadOnlyModelViewSet):
    queryset = TelemetryEvent.objects.select_related("sandbox", "node")
    serializer_class = TelemetryEventSerializer
    permission_classes = [ViewerOnly]
    filterset_fields = ["sandbox", "node", "category", "outcome", "severity", "correlation_id"]
    ordering_fields = ["occurred_at", "category", "severity"]


class TelemetryIngestViewSet(viewsets.ViewSet):
    permission_classes = [AllowAny]
    authentication_classes: list = []

    @extend_schema(tags=["telemetry"], request=TelemetryIngestSerializer,
                   summary="Ingest one redacted sandbox DNS, connection, policy or runtime event",
                   responses={201: TelemetryEventSerializer})
    def create(self, request):  # noqa: ANN001
        serializer = TelemetryIngestSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        data = serializer.validated_data
        from apps.core.models import Node
        from apps.core.nodes import authenticate_agent
        from apps.sandboxes.models import Sandbox

        sandbox = Sandbox.objects.filter(name=data.pop("sandbox", "")).first()
        node_name = data.pop("node", "")
        node = Node.objects.filter(name=node_name).first()
        if request.data.get("sandbox") and sandbox is None:
            return Response({"error": {"code": "sandbox.not_found"}}, status=status.HTTP_404_NOT_FOUND)
        if request.data.get("node") and node is None:
            return Response({"error": {"code": "node.not_found"}}, status=status.HTTP_404_NOT_FOUND)
        token = request.headers.get("Authorization", "").removeprefix("Bearer ").strip()
        # Older node agents identify the sandbox but not their node.  Resolve a
        # unique token holder in that case; new agents should always provide node.
        if node is None and not node_name and token:
            token_hash = hashlib.sha256(token.encode()).hexdigest()
            node = Node.objects.filter(agent_token_hash=token_hash).first()
        if node is None or not authenticate_agent(node=node, token=token):
            return Response({"error": {"code": "node.authentication_failed"}}, status=status.HTTP_403_FORBIDDEN)
        if sandbox is not None and sandbox.node_id not in {None, node.pk}:
            return Response(
                {"error": {"code": "node.sandbox_not_assigned"}}, status=status.HTTP_403_FORBIDDEN
            )
        event = record_event(sandbox=sandbox, node=node, **data)
        return Response(TelemetryEventSerializer(event).data, status=status.HTTP_201_CREATED)


class DataPrivacyPolicyViewSet(viewsets.ModelViewSet):
    queryset = DataPrivacyPolicy.objects.select_related("sandbox")
    serializer_class = DataPrivacyPolicySerializer
    permission_classes = [OperatorOnly]
    filterset_fields = ["sandbox", "mode", "block_cloud_egress"]


class PrivacyAllowlistViewSet(viewsets.ModelViewSet):
    queryset = PrivacyAllowlist.objects.select_related("sandbox", "created_by")
    serializer_class = PrivacyAllowlistSerializer
    permission_classes = [OperatorOnly]
    filterset_fields = ["sandbox", "detector", "destination"]

    def perform_create(self, serializer):  # noqa: ANN001
        entry = serializer.save(created_by=self.request.user)
        audit(self.request.user, "policy.update", "privacy_allowlist", entry.pk, "created privacy exception", {
            "sandbox": entry.sandbox.name, "detector": entry.detector, "destination": entry.destination,
        })


class PrivacyIncidentViewSet(viewsets.ReadOnlyModelViewSet):
    queryset = PrivacyIncident.objects.select_related("sandbox", "gateway")
    serializer_class = PrivacyIncidentSerializer
    permission_classes = [ViewerOnly]
    filterset_fields = ["sandbox", "gateway", "detector", "action", "cloud_delivery", "correlation_id"]


class ChatTraceViewSet(viewsets.ReadOnlyModelViewSet):
    queryset = ChatTrace.objects.select_related("sandbox", "gateway")
    serializer_class = ChatTraceSerializer
    permission_classes = [ViewerOnly]
    filterset_fields = ["sandbox", "gateway", "direction", "cloud_delivery", "correlation_id"]


class PrivacyInspectViewSet(viewsets.ViewSet):
    permission_classes = [OperatorOnly]

    @extend_schema(tags=["privacy"], request=PrivacyInspectSerializer, responses={200: dict},
                   summary="Inspect chat content before cloud egress; store redacted trace and evidence only")
    def create(self, request):  # noqa: ANN001
        serializer = PrivacyInspectSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        data = serializer.validated_data
        from apps.openshell.models import Gateway
        from apps.sandboxes.models import Sandbox

        sandbox = Sandbox.objects.filter(name=data.pop("sandbox")).first()
        gateway_name = data.pop("gateway", "")
        gateway = Gateway.objects.filter(name=gateway_name).first() if gateway_name else None
        if sandbox is None:
            return Response({"error": {"code": "sandbox.not_found"}}, status=status.HTTP_404_NOT_FOUND)
        if gateway_name and gateway is None:
            return Response({"error": {"code": "gateway.not_found"}}, status=status.HTTP_404_NOT_FOUND)
        return Response(inspect_and_record(sandbox=sandbox, gateway=gateway, **data))

    @extend_schema(tags=["privacy"], request=PrivacyDocumentInspectSerializer, responses={200: dict},
                   summary="Inspect text extracted locally from a document before upload; source files are never retained")
    @action(detail=False, methods=["post"], url_path="document")
    def document(self, request):  # noqa: ANN001
        serializer = PrivacyDocumentInspectSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        data = serializer.validated_data
        filename, media_type = data.pop("filename"), data.pop("media_type", "")
        from apps.openshell.models import Gateway
        from apps.sandboxes.models import Sandbox

        sandbox = Sandbox.objects.filter(name=data.pop("sandbox")).first()
        gateway_name = data.pop("gateway", "")
        gateway = Gateway.objects.filter(name=gateway_name).first() if gateway_name else None
        if sandbox is None:
            return Response({"error": {"code": "sandbox.not_found"}}, status=status.HTTP_404_NOT_FOUND)
        if gateway_name and gateway is None:
            return Response({"error": {"code": "gateway.not_found"}}, status=status.HTTP_404_NOT_FOUND)
        result = inspect_and_record(sandbox=sandbox, gateway=gateway, **data)
        result["document"] = {"filename": filename, "media_type": media_type, "source_retained": False}
        return Response(result)


class PrivacyAgentInspectViewSet(viewsets.ViewSet):
    """Authenticated local proxy/agent hook that must run before provider egress."""

    permission_classes = [AllowAny]
    authentication_classes: list = []

    @extend_schema(tags=["privacy"], request=PrivacyAgentInspectSerializer, responses={200: dict},
                    summary="Node-agent pre-egress privacy decision; rejects unassigned sandboxes and unauthenticated nodes")
    def create(self, request):  # noqa: ANN001
        serializer = PrivacyAgentInspectSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        data = serializer.validated_data
        from apps.core.models import Node
        from apps.core.nodes import authenticate_agent
        from apps.openshell.models import Gateway
        from apps.sandboxes.models import Sandbox

        node_name = data.pop("node")
        node = Node.objects.filter(name=node_name).first()
        token = request.headers.get("Authorization", "").removeprefix("Bearer ").strip()
        if node is None or not authenticate_agent(node=node, token=token):
            return Response({"error": {"code": "node.authentication_failed"}}, status=status.HTTP_403_FORBIDDEN)
        sandbox = Sandbox.objects.filter(name=data.pop("sandbox"), node=node).first()
        if sandbox is None:
            return Response({"error": {"code": "sandbox.not_assigned_to_node"}}, status=status.HTTP_404_NOT_FOUND)
        gateway_name = data.pop("gateway", "")
        gateway = Gateway.objects.filter(name=gateway_name).first() if gateway_name else None
        if gateway_name and gateway is None:
            return Response({"error": {"code": "gateway.not_found"}}, status=status.HTTP_404_NOT_FOUND)
        return Response(inspect_and_record(sandbox=sandbox, gateway=gateway, **data))


class PrivacyReportViewSet(viewsets.ReadOnlyModelViewSet):
    queryset = PrivacyReport.objects.select_related("sandbox", "created_by")
    serializer_class = PrivacyReportSerializer
    permission_classes = [OperatorOnly]
    filterset_fields = ["sandbox"]

    @extend_schema(tags=["privacy"], request=PrivacyReportRequestSerializer, responses={201: PrivacyReportSerializer},
                   summary="Create an aggregate privacy report without chat or credential values")
    @action(detail=False, methods=["post"])
    def generate(self, request):  # noqa: ANN001
        serializer = PrivacyReportRequestSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        data = serializer.validated_data
        from apps.sandboxes.models import Sandbox

        sandbox = Sandbox.objects.filter(name=data.get("sandbox", "")).first() if data.get("sandbox") else None
        incidents = PrivacyIncident.objects.filter(occurred_at__gte=data["period_start"], occurred_at__lte=data["period_end"])
        traces = ChatTrace.objects.filter(occurred_at__gte=data["period_start"], occurred_at__lte=data["period_end"])
        if sandbox:
            incidents, traces = incidents.filter(sandbox=sandbox), traces.filter(sandbox=sandbox)
        summary = {
            "incidents": incidents.count(), "blocked": incidents.filter(action="blocked").count(),
            "by_detector": {row["detector"]: row["count"] for row in incidents.values("detector").annotate(count=Count("id"))},
            "chat_traces": traces.count(), "cloud_deliveries": traces.filter(cloud_delivery=True).count(),
            "guarantee": "Report contains aggregated metadata only; it never includes message or credential values.",
        }
        report = PrivacyReport.objects.create(sandbox=sandbox, created_by=request.user, period_start=data["period_start"], period_end=data["period_end"], summary=summary)
        audit(request.user, "other", "privacy_report", report.pk, "generated privacy report", {"sandbox": sandbox.name if sandbox else "organisation"})
        return Response(PrivacyReportSerializer(report).data, status=status.HTTP_201_CREATED)


class AccessChangeRequestViewSet(viewsets.ReadOnlyModelViewSet):
    queryset = AccessChangeRequest.objects.select_related("sandbox", "source_event", "created_by", "approved_by")
    serializer_class = AccessChangeRequestSerializer
    permission_classes = [OperatorOnly]
    filterset_fields = ["sandbox", "state", "scope"]

    @extend_schema(tags=["telemetry"], request=AccessDraftSerializer,
                   summary="Create a least-privilege access draft from a denied event",
                   parameters=[OpenApiParameter("sandbox_name", str, OpenApiParameter.PATH)])
    @action(detail=False, methods=["post"], url_path=r"sandboxes/(?P<sandbox_name>[^/.]+)/draft")
    def draft(self, request, sandbox_name=None):  # noqa: ANN001
        serializer = AccessDraftSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        draft = create_minimal_draft(
            sandbox_name=sandbox_name,
            user=request.user,
            source_event_id=serializer.validated_data.get("source_event"),
            reason=serializer.validated_data.get("reason", ""),
        )
        audit(request.user, "policy.update", "access_change_request", draft.pk, "created least-privilege access draft")
        return Response(AccessChangeRequestSerializer(draft).data, status=status.HTTP_201_CREATED)

    @extend_schema(tags=["telemetry"], request=AccessApprovalSerializer,
                   summary="Approve a reviewed access draft")
    @action(detail=True, methods=["post"])
    def approve(self, request, pk=None):  # noqa: ANN001
        serializer = AccessApprovalSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        draft = self.get_object()
        if draft.state != "draft":
            return Response({"error": {"code": "access_request.not_draft"}}, status=status.HTTP_409_CONFLICT)
        policy = draft.sandbox.policy
        if policy is None:
            return Response({"error": {"code": "sandbox.policy_required"}}, status=status.HTTP_409_CONFLICT)
        if policy.yaml_source != "structured":
            return Response({"error": {"code": "access_request.structured_policy_required"}}, status=status.HTTP_409_CONFLICT)
        from apps.policies.models import NetworkRule
        from apps.policies.services import save_policy

        rule = NetworkRule.objects.create(
            policy=policy,
            block="access-request",
            endpoint_host=draft.host,
            endpoint_port=draft.port,
            protocol=draft.protocol,
            access="allow",
            enforcement="enforced",
            position=policy.network_rules.count(),
        )
        save_policy(policy, user=request.user, note=f"approved access request {draft.pk}", source="structured")
        draft.state = "approved"
        draft.approved_by = request.user
        draft.reason = serializer.validated_data["reason"]
        draft.applied_rule = rule
        draft.save(update_fields=["state", "approved_by", "reason", "applied_rule", "updated_at"])
        audit(request.user, "policy.update", "access_change_request", draft.pk, "approved access draft", {
            "host": draft.host, "port": draft.port, "protocol": draft.protocol, "scope": draft.scope,
        })
        return Response(AccessChangeRequestSerializer(draft).data)

    @extend_schema(tags=["telemetry"], request=AccessApprovalSerializer,
                   summary="Revoke an approved access request and remove its generated policy rule")
    @action(detail=True, methods=["post"])
    def revoke(self, request, pk=None):  # noqa: ANN001
        serializer = AccessApprovalSerializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        draft = self.get_object()
        rule = draft.applied_rule
        if draft.state != "approved" or rule is None:
            return Response({"error": {"code": "access_request.not_approved"}}, status=status.HTTP_409_CONFLICT)
        policy = rule.policy
        if policy.yaml_source != "structured":
            return Response({"error": {"code": "access_request.structured_policy_required"}}, status=status.HTTP_409_CONFLICT)
        from apps.policies.services import save_policy

        rule.delete()
        save_policy(policy, user=request.user, note=f"revoked access request {draft.pk}", source="structured")
        draft.state = "revoked"
        draft.reason = serializer.validated_data["reason"]
        # The generated rule is intentionally gone. Clear the cached relation too so serialisation
        # cannot dereference a deleted model instance after this response is returned.
        draft.applied_rule = None
        draft.save(update_fields=["state", "reason", "applied_rule", "updated_at"])
        audit(request.user, "policy.rollback", "access_change_request", draft.pk, "revoked generated access rule")
        return Response(AccessChangeRequestSerializer(draft).data)


router = DefaultRouter()
router.register("certificates", CertificateViewSet, basename="certificate")
router.register("dns-records", DnsRecordViewSet, basename="dns-record")
router.register("proxy-routes", ProxyRouteViewSet, basename="proxy-route")
router.register("peers", OverlayPeerViewSet, basename="peer")
router.register("telemetry/events", TelemetryEventViewSet, basename="telemetry-event")
router.register("telemetry/ingest", TelemetryIngestViewSet, basename="telemetry-ingest")
router.register("privacy/policies", DataPrivacyPolicyViewSet, basename="privacy-policy")
router.register("privacy/allowlists", PrivacyAllowlistViewSet, basename="privacy-allowlist")
router.register("privacy/incidents", PrivacyIncidentViewSet, basename="privacy-incident")
router.register("privacy/chat-traces", ChatTraceViewSet, basename="chat-trace")
router.register("privacy/inspect", PrivacyInspectViewSet, basename="privacy-inspect")
router.register("privacy/agent-inspect", PrivacyAgentInspectViewSet, basename="privacy-agent-inspect")
router.register("privacy/reports", PrivacyReportViewSet, basename="privacy-report")
router.register("access-change-requests", AccessChangeRequestViewSet, basename="access-change-request")

urlpatterns = router.urls
