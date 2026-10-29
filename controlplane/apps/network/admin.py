"""Network admin: certificates, DNS records, proxy routes and the network profile."""
from __future__ import annotations

from django.contrib import admin
from django.utils.html import format_html
from unfold.admin import ModelAdmin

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


@admin.register(Certificate)
class CertificateAdmin(ModelAdmin):
    list_display = ["fqdn", "source", "status", "issuer", "expires_at", "updated_at"]
    list_filter = ["source", "status"]
    search_fields = ["fqdn", "issuer"]
    readonly_fields = ["created_at", "updated_at"]
    list_filter_submit = True
    fieldsets = [
        ("Certificate", {"fields": ["fqdn", "source", "issuer", "status", "expires_at"]}),
        ("Material", {"fields": ["cert_pem", "chain_pem", "key_pem_encrypted"]}),
        ("Status", {"fields": ["last_error", "created_at", "updated_at"]}),
    ]


@admin.register(DnsRecord)
class DnsRecordAdmin(ModelAdmin):
    list_display = ["zone", "name", "rtype", "value", "ttl", "created_at"]
    list_filter = ["zone", "rtype"]
    search_fields = ["zone", "name", "value"]
    readonly_fields = ["created_at"]
    list_filter_submit = True


@admin.register(ProxyRoute)
class ProxyRouteAdmin(ModelAdmin):
    list_display = ["match", "target", "tls_profile", "is_active", "created_at"]
    list_filter = ["is_active", "tls_profile"]
    search_fields = ["match", "target"]


@admin.register(TelemetryEvent)
class TelemetryEventAdmin(ModelAdmin):
    """Read-only evidence feed: the component and feature must stay visible to operators."""

    list_display = [
        "occurred_at", "sandbox", "feature", "feature_mode", "category", "outcome", "host", "port",
        "policy_name", "severity",
    ]
    list_filter = ["feature", "feature_mode", "category", "outcome", "severity"]
    search_fields = ["sandbox__name", "host", "correlation_id", "component", "policy_name", "message"]
    readonly_fields = [field.name for field in TelemetryEvent._meta.fields]
    date_hierarchy = "occurred_at"
    list_filter_submit = True

    def has_add_permission(self, request) -> bool:  # noqa: ANN001, ARG002
        return False

    def has_change_permission(self, request, obj=None) -> bool:  # noqa: ANN001, ARG002
        return request.method in {"GET", "HEAD"}


@admin.register(DataPrivacyPolicy)
class DataPrivacyPolicyAdmin(ModelAdmin):
    list_display = ["name", "sandbox", "mode", "block_cloud_egress", "local_review_enabled", "updated_at"]
    list_filter = ["mode", "block_cloud_egress", "local_review_enabled"]
    search_fields = ["name", "sandbox__name"]
    autocomplete_fields = ["sandbox"]
    readonly_fields = ["created_at", "updated_at"]
    list_filter_submit = True


@admin.register(PrivacyAllowlist)
class PrivacyAllowlistAdmin(ModelAdmin):
    list_display = ["sandbox", "detector", "destination", "expires_at", "created_by", "created_at"]
    list_filter = ["detector", "sandbox"]
    search_fields = ["sandbox__name", "destination", "reason"]
    readonly_fields = ["created_by", "created_at"]


@admin.register(PrivacyIncident)
class PrivacyIncidentAdmin(ModelAdmin):
    """Evidence is intentionally read-only and always value-masked."""

    list_display = ["occurred_at", "sandbox", "gateway", "detector", "action", "masked_value", "destination", "cloud_delivery"]
    list_filter = ["detector", "action", "cloud_delivery", "gateway"]
    search_fields = ["sandbox__name", "gateway__name", "correlation_id", "value_fingerprint", "destination"]
    readonly_fields = [field.name for field in PrivacyIncident._meta.fields]
    date_hierarchy = "occurred_at"
    list_filter_submit = True

    def has_add_permission(self, request) -> bool:  # noqa: ANN001, ARG002
        return False

    def has_change_permission(self, request, obj=None) -> bool:  # noqa: ANN001, ARG002
        return request.method in {"GET", "HEAD"}


@admin.register(ChatTrace)
class ChatTraceAdmin(ModelAdmin):
    list_display = ["occurred_at", "sandbox", "gateway", "direction", "destination", "cloud_delivery", "filter_version"]
    list_filter = ["direction", "cloud_delivery", "gateway"]
    search_fields = ["sandbox__name", "gateway__name", "correlation_id", "destination", "content_fingerprint"]
    readonly_fields = [field.name for field in ChatTrace._meta.fields]
    date_hierarchy = "occurred_at"
    list_filter_submit = True

    def has_add_permission(self, request) -> bool:  # noqa: ANN001, ARG002
        return False

    def has_change_permission(self, request, obj=None) -> bool:  # noqa: ANN001, ARG002
        return request.method in {"GET", "HEAD"}


@admin.register(PrivacyReport)
class PrivacyReportAdmin(ModelAdmin):
    list_display = ["created_at", "sandbox", "period_start", "period_end", "created_by"]
    list_filter = ["sandbox"]
    readonly_fields = [field.name for field in PrivacyReport._meta.fields]


@admin.register(AccessChangeRequest)
class AccessChangeRequestAdmin(ModelAdmin):
    list_display = ["sandbox", "host", "port", "protocol", "scope", "state", "created_by", "approved_by", "updated_at"]
    list_filter = ["state", "scope", "protocol"]
    search_fields = ["sandbox__name", "host", "reason"]
    readonly_fields = ["created_at", "updated_at", "created_by", "approved_by"]
    list_filter_submit = True
    readonly_fields = ["created_at"]
    list_filter_submit = True


@admin.register(NetworkProfile)
class NetworkProfileAdmin(ModelAdmin):
    list_display = ["name", "mode", "interface", "is_active", "last_applied_at", "updated_at"]
    list_filter = ["mode", "is_active"]
    search_fields = ["name", "interface", "address"]
    readonly_fields = ["last_applied_at", "last_good_yaml", "created_at", "updated_at"]
    list_filter_submit = True
    fieldsets = [
        ("Profile", {"fields": ["name", "mode", "interface", "is_active"]}),
        ("Addressing", {"fields": ["address", "gateway"]}),
        ("DNS", {"fields": ["dns_servers", "dns_domain", "dns_search"]}),
        ("Time", {"fields": ["ntp_enabled", "ntp_servers"]}),
        ("Last applied", {"fields": ["last_applied_at", "last_good_yaml"]}),
        ("Metadata", {"fields": ["created_at", "updated_at"]}),
    ]


# Kept for callers that used the helper in older code; the admin no longer renders a bespoke
# theme, so status colour is expressed with Unfold's boolean display instead.
def active_badge(is_active: bool) -> str:
    return format_html("{}", "Active" if is_active else "Inactive")
