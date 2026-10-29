"""Reconcile controller sandbox rows with the configured runtime adapter."""
from __future__ import annotations

from django.core.management.base import BaseCommand, CommandError

from apps.sandboxes.services import reconcile_runtime


class Command(BaseCommand):
    help = "Reconcile sandbox state with OpenShell/Docker and mark absent runtime rows as degraded."

    def handle(self, *args, **options):  # noqa: ANN002, ANN003
        try:
            result = reconcile_runtime()
        except RuntimeError as exc:
            raise CommandError(f"Sandbox runtime reconciliation is unavailable: {exc}") from exc
        self.stdout.write(
            self.style.SUCCESS(
                f"Observed {result['observed']} runtime sandbox(es); updated {result['updated']}; "
                f"marked {result['degraded']} degraded."
            )
        )
