"""Delete expired redacted privacy traces and incidents."""
from __future__ import annotations

from datetime import timedelta

from django.core.management.base import BaseCommand
from django.utils import timezone

from apps.network.models import ChatTrace, DataPrivacyPolicy, PrivacyIncident


class Command(BaseCommand):
    help = "Purge redacted privacy evidence after each sandbox's configured retention period."

    def handle(self, *args, **options):  # noqa: ANN002, ANN003
        deleted_incidents = deleted_traces = 0
        organisation = DataPrivacyPolicy.objects.filter(sandbox__isnull=True).first()
        for policy in DataPrivacyPolicy.objects.select_related("sandbox"):
            if policy.sandbox_id is None:
                continue
            cutoff = timezone.now() - timedelta(days=policy.retention_days)
            deleted_incidents += PrivacyIncident.objects.filter(sandbox=policy.sandbox, occurred_at__lt=cutoff).delete()[0]
            deleted_traces += ChatTrace.objects.filter(sandbox=policy.sandbox, occurred_at__lt=cutoff).delete()[0]
        if organisation:
            cutoff = timezone.now() - timedelta(days=organisation.retention_days)
            covered = DataPrivacyPolicy.objects.filter(sandbox__isnull=False).values("sandbox_id")
            deleted_incidents += PrivacyIncident.objects.exclude(sandbox_id__in=covered).filter(occurred_at__lt=cutoff).delete()[0]
            deleted_traces += ChatTrace.objects.exclude(sandbox_id__in=covered).filter(occurred_at__lt=cutoff).delete()[0]
        self.stdout.write(self.style.SUCCESS(f"Purged {deleted_incidents} incidents and {deleted_traces} chat traces."))
