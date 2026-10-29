"""The scheduled reconciliation entry point remains honest when the runtime cannot report state."""
from __future__ import annotations

import pytest
from django.core.management import call_command
from django.core.management.base import CommandError


@pytest.mark.django_db
def test_reconcile_command_reports_counts(monkeypatch, capsys):
    monkeypatch.setattr(
        "apps.sandboxes.management.commands.reconcile_sandboxes.reconcile_runtime",
        lambda: {"observed": 2, "updated": 1, "degraded": 1},
    )
    call_command("reconcile_sandboxes")
    assert "Observed 2 runtime sandbox(es); updated 1; marked 1 degraded." in capsys.readouterr().out


@pytest.mark.django_db
def test_reconcile_command_surfaces_runtime_failure(monkeypatch):
    monkeypatch.setattr(
        "apps.sandboxes.management.commands.reconcile_sandboxes.reconcile_runtime",
        lambda: (_ for _ in ()).throw(RuntimeError("gateway unavailable")),
    )
    with pytest.raises(CommandError, match="gateway unavailable"):
        call_command("reconcile_sandboxes")
