"""Persistent, browser-safe sandbox terminals backed by runtime tmux sessions."""
from __future__ import annotations

import base64
import re
from typing import Any

from django.db import transaction
from django.utils import timezone

from apps.api.errors import Conflict, NotFound, RuntimeUnavailable
from apps.openshell.adapter import get_adapter
from apps.sandboxes.models import Sandbox, TerminalSession

_SHELL_NAME = re.compile(r"^nb-[a-f0-9]{12}$")
_MAX_TRANSCRIPT = 200_000


def _runtime_exec(sandbox: Sandbox, script: str) -> dict[str, Any]:
    adapter = get_adapter()
    executor = getattr(adapter, "exec_sandbox", None)
    if executor is None or not adapter.capabilities.get("exec"):
        raise RuntimeUnavailable(
            "The active runtime does not support persistent terminal sessions.",
            code="terminal.runtime_unsupported",
        )
    return executor(sandbox.openshell_id or sandbox.name, ["/bin/sh", "-lc", script])


def _capture(sandbox: Sandbox, session: TerminalSession) -> str:
    result = _runtime_exec(sandbox, f"tmux capture-pane -p -J -t {session.shell_name}:0.0 -S -2000")
    if not result.get("ok"):
        raise Conflict("The terminal runtime could not capture this session.", code="terminal.capture_failed")
    return str(result.get("stdout", ""))[-_MAX_TRANSCRIPT:]


@transaction.atomic
def create_session(*, sandbox_name: str, user, title: str = "") -> TerminalSession:
    sandbox = Sandbox.objects.filter(name=sandbox_name).first()
    if sandbox is None:
        raise NotFound(f"Nest {sandbox_name!r} does not exist.", code="sandbox.not_found")
    if sandbox.state != "running":
        raise Conflict("Start the sandbox before opening a terminal.", code="terminal.sandbox_not_running")
    active_count = TerminalSession.objects.filter(sandbox=sandbox, created_by=user, state="active").count()
    if active_count >= 4:
        raise Conflict("At most four active terminal sessions are allowed per sandbox and user.", code="terminal.limit_reached")
    session = TerminalSession(
        sandbox=sandbox,
        shell_name=f"nb-{uuid_token()}",
        title=(title or f"Terminal {active_count + 1}")[:120],
        created_by=user,
    )
    result = _runtime_exec(sandbox, f"tmux new-session -d -s {session.shell_name} /bin/bash -l")
    if not result.get("ok"):
        raise Conflict("The runtime could not open a persistent terminal session.", code="terminal.open_failed")
    session.transcript = _capture(sandbox, session)
    session.save()
    return session


def uuid_token() -> str:
    """Short shell-safe token for a tmux name, separate from the public UUID session key."""
    import uuid

    return uuid.uuid4().hex[:12]


@transaction.atomic
def run_command(*, sandbox_name: str, session_key: str, command: str, user) -> TerminalSession:
    session = _owned_session(sandbox_name=sandbox_name, session_key=session_key, user=user)
    if session.state != "active":
        raise Conflict("This terminal session is closed.", code="terminal.closed")
    if not command.strip():
        return session
    encoded = base64.b64encode(command.encode("utf-8")).decode("ascii")
    script = (
        f"printf %s {encoded} | base64 -d | tmux load-buffer -; "
        f"tmux paste-buffer -t {session.shell_name}:0.0; "
        f"tmux send-keys -t {session.shell_name}:0.0 Enter"
    )
    result = _runtime_exec(session.sandbox, script)
    if not result.get("ok"):
        session.state = "failed"
        session.last_error = str(result.get("reason", "terminal input failed"))[:500]
        session.save(update_fields=["state", "last_error", "last_active_at"])
        raise Conflict("The terminal runtime could not accept input.", code="terminal.input_failed")
    session.transcript = _capture(session.sandbox, session)
    session.save(update_fields=["transcript", "last_active_at"])
    return session


@transaction.atomic
def refresh_session(*, sandbox_name: str, session_key: str, user) -> TerminalSession:
    session = _owned_session(sandbox_name=sandbox_name, session_key=session_key, user=user)
    if session.state == "active":
        try:
            session.transcript = _capture(session.sandbox, session)
            session.save(update_fields=["transcript", "last_active_at"])
        except (Conflict, RuntimeUnavailable) as exc:
            session.state = "failed"
            session.last_error = str(exc)[:500]
            session.save(update_fields=["state", "last_error", "last_active_at"])
    return session


@transaction.atomic
def close_session(*, sandbox_name: str, session_key: str, user) -> TerminalSession:
    session = _owned_session(sandbox_name=sandbox_name, session_key=session_key, user=user)
    if session.state == "active":
        _runtime_exec(session.sandbox, f"tmux kill-session -t {session.shell_name}")
    session.state = "closed"
    session.closed_at = timezone.now()
    session.save(update_fields=["state", "closed_at", "last_active_at"])
    return session


def _owned_session(*, sandbox_name: str, session_key: str, user) -> TerminalSession:
    session = TerminalSession.objects.select_related("sandbox").filter(
        sandbox__name=sandbox_name, session_key=session_key, created_by=user
    ).first()
    if session is None:
        raise NotFound("Terminal session does not exist.", code="terminal.not_found")
    if not _SHELL_NAME.fullmatch(session.shell_name):  # defensive validation before interpolating into tmux commands
        raise Conflict("Stored terminal session name is invalid.", code="terminal.invalid_session")
    return session
