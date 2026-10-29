"""Persistent terminal sessions remain visible across browser/API reloads."""
from __future__ import annotations

import pytest
from apps.sandboxes.models import Sandbox, TerminalSession
from django.contrib.auth import get_user_model
from rest_framework.test import APIClient

pytestmark = pytest.mark.django_db


@pytest.fixture()
def client():
    user = get_user_model().objects.create_user(username="terminal-operator", is_superuser=True)
    result = APIClient()
    result.force_authenticate(user)
    return result, user


def test_terminal_sessions_persist_and_support_parallel_sessions(client, monkeypatch):
    api, user = client
    sandbox = Sandbox.objects.create(name="terminal-box", state="running", openshell_id="term-runtime")
    commands = []

    class Adapter:
        capabilities = {"exec": True}

        def exec_sandbox(self, identifier, command):
            assert identifier == "term-runtime"
            commands.append(command)
            if "tmux capture-pane -p -J" in command[-1]:
                return {"ok": True, "stdout": "operator@sandbox:~$ "}
            return {"ok": True, "stdout": ""}

    monkeypatch.setattr("apps.sandboxes.terminal.get_adapter", lambda: Adapter())
    first = api.post(f"/api/v1/sandboxes/{sandbox.name}/terminal-sessions/", {}, format="json")
    second = api.post(f"/api/v1/sandboxes/{sandbox.name}/terminal-sessions/", {"title": "Debug"}, format="json")
    assert first.status_code == second.status_code == 201
    assert first.data["session_key"] != second.data["session_key"]
    reloaded = api.get(f"/api/v1/sandboxes/{sandbox.name}/terminal-sessions/")
    assert reloaded.status_code == 200
    assert {item["title"] for item in reloaded.data} == {"Terminal 1", "Debug"}
    sent = api.post(
        f"/api/v1/sandboxes/{sandbox.name}/terminal-sessions/{first.data['session_key']}/input/",
        {"command": "pwd"}, format="json",
    )
    assert sent.status_code == 200
    assert sent.data["state"] == "active"
    refreshed = api.get(f"/api/v1/sandboxes/{sandbox.name}/terminal-sessions/{first.data['session_key']}/")
    assert refreshed.status_code == 200
    assert refreshed.data["transcript"] == "operator@sandbox:~$ "
    closed = api.delete(f"/api/v1/sandboxes/{sandbox.name}/terminal-sessions/{first.data['session_key']}/")
    assert closed.status_code == 200
    assert closed.data["state"] == "closed"
    assert TerminalSession.objects.filter(sandbox=sandbox, created_by=user).count() == 2
    assert any("tmux new-session" in command[-1] for command in commands)
