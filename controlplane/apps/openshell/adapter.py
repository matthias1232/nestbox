"""OpenShell adapter.

Everything the controller knows about OpenShell goes through this module. No view, serializer or
task imports the SDK directly, so an OpenShell 0.1.x breaking change is a one-file problem.

The interface is intentionally narrow: create, stop, delete, exec, list, get_policy, set_policy.
``capabilities`` records what the connected gateway supports.
"""
from __future__ import annotations

import json
import logging
import subprocess
import tempfile
import uuid
from pathlib import Path
from typing import Any, Protocol

from django.conf import settings

from apps.api.errors import RuntimeUnavailable

logger = logging.getLogger(__name__)


class OpenShellAdapter(Protocol):
    capabilities: dict[str, bool]

    def create_sandbox(self, *, name: str, image: str, workspace: str, pack_key: str) -> dict[str, Any]: ...
    def stop_sandbox(self, identifier: str) -> dict[str, Any]: ...
    def restart_sandbox(self, identifier: str) -> dict[str, Any]: ...
    def delete_sandbox(self, identifier: str) -> dict[str, Any]: ...
    def list_sandboxes(self) -> list[dict[str, Any]]: ...
    def exec_sandbox(self, identifier: str, command: list[str]) -> dict[str, Any]: ...
    def get_policy(self, name: str) -> str: ...
    def set_policy(self, name: str, yaml_text: str) -> dict[str, Any]: ...


class InMemoryAdapter:
    """Development adapter: records desired state without a gateway.

    Used when the SDK is absent or no gateway is registered. It is honest about it: results carry
    ``simulated: True`` so the UI can say so instead of pretending a nest is running.
    """

    capabilities = {
        "sandboxes": True,
        "policies": True,
        "exec": False,
        "services": False,
        "simulated": True,
        "probed": False,
        "runtime_inventory": True,
    }

    def __init__(self) -> None:
        self._sandboxes: dict[str, dict[str, Any]] = {}
        self._policies: dict[str, str] = {}

    def create_sandbox(self, *, name: str, image: str, workspace: str, pack_key: str) -> dict[str, Any]:
        identifier = f"sim-{uuid.uuid4().hex[:12]}"
        self._sandboxes[identifier] = {"name": name, "image": image, "workspace": workspace, "state": "running"}
        return {
            "ok": True,
            "id": identifier,
            "name": name,
            "state": "running",
            "simulated": True,
            "reason": "no_gateway",
        }

    def stop_sandbox(self, identifier: str) -> dict[str, Any]:
        self._sandboxes.pop(identifier, None)
        return {"ok": True, "simulated": True}

    def restart_sandbox(self, identifier: str) -> dict[str, Any]:
        if identifier not in self._sandboxes:
            return {"ok": False, "reason": "not_found", "simulated": True}
        self._sandboxes[identifier]["state"] = "running"
        return {"ok": True, "simulated": True, "state": "running"}

    def delete_sandbox(self, identifier: str) -> dict[str, Any]:
        self._sandboxes.pop(identifier, None)
        return {"ok": True, "simulated": True}

    def list_sandboxes(self) -> list[dict[str, Any]]:
        return list(self._sandboxes.values())

    def exec_sandbox(self, identifier: str, command: list[str]) -> dict[str, Any]:
        return {"ok": False, "reason": "simulated_runtime_has_no_terminal", "simulated": True}

    def get_policy(self, name: str) -> str:
        return self._policies.get(name, "")

    def set_policy(self, name: str, yaml_text: str) -> dict[str, Any]:
        self._policies[name] = yaml_text
        return {"applied": True, "simulated": True, "policy": name}


class SdkAdapter:
    """Adapter over the official Python SDK.

    The SDK is imported lazily: the appliance must start (and the UI must render) even when the
    gateway or the SDK is absent. Phase 2 fills in the calls against the pinned SDK version; the
    capability flags below describe what this build can honestly do.
    """

    capabilities = {
        "sandboxes": False,
        "policies": False,
        "exec": False,
        "services": False,
        "simulated": False,
        "probed": False,
        "runtime_inventory": False,
    }

    def __init__(self) -> None:
        try:
            import openshell  # noqa: F401
        except ImportError as exc:  # pragma: no cover
            raise RuntimeError("OpenShell SDK is not installed.") from exc
        self._endpoint = settings.NESTBOX_OPENSHELL_ENDPOINT
        logger.info("OpenShell adapter initialised for %s", self._endpoint)

    def _not_wired(self) -> dict[str, Any]:
        return {
            "ok": False,
            "reason": "adapter_not_wired",
            "simulated": False,
            "probed": False,
            "detail": "The OpenShell SDK is installed but this build has no wired gateway RPC implementation.",
        }

    def create_sandbox(self, *, name: str, image: str, workspace: str, pack_key: str) -> dict[str, Any]:
        return self._not_wired()

    def stop_sandbox(self, identifier: str) -> dict[str, Any]:
        return self._not_wired()

    def restart_sandbox(self, identifier: str) -> dict[str, Any]:
        return self._not_wired()

    def delete_sandbox(self, identifier: str) -> dict[str, Any]:
        return self._not_wired()

    def list_sandboxes(self) -> list[dict[str, Any]]:
        return []

    def exec_sandbox(self, identifier: str, command: list[str]) -> dict[str, Any]:
        return self._not_wired()

    def get_policy(self, name: str) -> str:
        return ""

    def set_policy(self, name: str, yaml_text: str) -> dict[str, Any]:
        return {"applied": False, "reason": "adapter_not_wired"}


class CliAdapter:
    """Adapter around the officially installed OpenShell CLI.

    The CLI is intentionally used rather than reverse-engineering an unreleased Python SDK or
    gRPC protobuf. It is configured on the worker with its mTLS gateway metadata, so credentials
    stay outside the controller database. Every call requests JSON and returns a bounded error.
    """

    capabilities = {
        "sandboxes": True,
        "policies": True,
        "exec": True,
        "services": False,
        "simulated": False,
        "probed": True,
        "runtime_inventory": True,
    }

    def __init__(self) -> None:
        self.command = settings.NESTBOX_OPENSHELL_CLI
        self.timeout = settings.NESTBOX_OPENSHELL_TIMEOUT_SECONDS
        try:
            result = self._run("status")
        except RuntimeError as exc:
            raise RuntimeError(f"OpenShell CLI is unavailable: {exc}") from exc
        if not result.get("ok"):
            raise RuntimeError(result.get("reason", "OpenShell status failed"))

    def _run(self, *arguments: str) -> dict[str, Any]:
        try:
            completed = subprocess.run(
                [self.command, *arguments],
                check=False,
                capture_output=True,
                text=True,
                timeout=self.timeout,
            )
        except (OSError, subprocess.TimeoutExpired) as exc:
            raise RuntimeError(str(exc)) from exc
        stdout = completed.stdout.strip()
        payload: Any = {}
        if stdout:
            try:
                payload = json.loads(stdout)
            except json.JSONDecodeError:
                payload = {"raw": stdout}
        if completed.returncode:
            return {
                "ok": False,
                "reason": "openshell_cli_failed",
                "detail": (completed.stderr or stdout or f"exit status {completed.returncode}")[:500],
                "returncode": completed.returncode,
            }
        return {"ok": True, "payload": payload, "probed": True}

    @staticmethod
    def _sandbox_payload(result: dict[str, Any], name: str) -> dict[str, Any]:
        payload = result.get("payload")
        body = payload if isinstance(payload, dict) else {}
        conditions = body.get("conditions") if isinstance(body.get("conditions"), list) else []
        ready = next((item for item in conditions if isinstance(item, dict) and item.get("type") == "Ready"), {})
        condition_status = str(ready.get("status", "")).lower()
        state = str(body.get("state") or body.get("status") or "").lower()
        if not state:
            state = "running" if condition_status == "true" else "failed" if condition_status == "false" else "unknown"
        return {
            **result,
            "id": str(body.get("id") or body.get("sandbox_id") or name),
            "name": str(body.get("name") or name),
            "state": state,
            "overlay_ip": body.get("overlay_ip") or body.get("ip"),
            "ready_reason": ready.get("reason", ""),
            "ready_message": ready.get("message", ""),
        }

    def create_sandbox(self, *, name: str, image: str, workspace: str, pack_key: str) -> dict[str, Any]:
        if not image:
            return {"ok": False, "reason": "sandbox_image_required", "probed": True}
        result = self._run(
            "sandbox", "create", "--name", name, "--from", image, "--detach", "--no-tty",
            "--workspace", workspace, "--output", "json",
        )
        return self._sandbox_payload(result, name) if result.get("ok") else result

    def stop_sandbox(self, identifier: str) -> dict[str, Any]:
        return self._run("sandbox", "stop", identifier)

    def restart_sandbox(self, identifier: str) -> dict[str, Any]:
        stopped = self.stop_sandbox(identifier)
        if not stopped.get("ok"):
            return stopped
        return self._run("sandbox", "start", identifier)

    def delete_sandbox(self, identifier: str) -> dict[str, Any]:
        return self._run("sandbox", "delete", identifier)

    def list_sandboxes(self) -> list[dict[str, Any]]:
        result = self._run("sandbox", "list", "--output", "json")
        if not result.get("ok"):
            raise RuntimeUnavailable(
                "OpenShell sandbox inventory is unavailable.",
                code="openshell.inventory_unavailable",
                details={"reason": result.get("detail", result.get("reason", "unknown"))},
            )
        payload = result.get("payload")
        if isinstance(payload, list):
            return [item for item in payload if isinstance(item, dict)]
        if isinstance(payload, dict) and isinstance(payload.get("sandboxes"), list):
            return [self._sandbox_payload({"payload": item}, str(item.get("name", "")))
                    for item in payload["sandboxes"] if isinstance(item, dict)]
        return []

    def exec_sandbox(self, identifier: str, command: list[str]) -> dict[str, Any]:
        if not command:
            return {"ok": False, "reason": "terminal_command_required"}
        result = self._run("sandbox", "exec", identifier, "--no-tty", "--", *command)
        payload = result.get("payload")
        if result.get("ok") and isinstance(payload, dict) and "raw" in payload:
            result["stdout"] = payload["raw"]
        return result

    def get_policy(self, name: str) -> str:
        result = self._run("policy", "get", name, "--output", "json")
        if not result.get("ok"):
            return ""
        payload = result.get("payload")
        if isinstance(payload, dict):
            return str(payload.get("policy") or payload.get("yaml") or "")
        return ""

    def set_policy(self, name: str, yaml_text: str) -> dict[str, Any]:
        with tempfile.NamedTemporaryFile(mode="w", suffix=".yaml", encoding="utf-8", delete=False) as handle:
            handle.write(yaml_text)
            policy_path = Path(handle.name)
        try:
            result = self._run("policy", "set", name, "--policy", str(policy_path), "--output", "json")
        finally:
            policy_path.unlink(missing_ok=True)
        if result.get("ok"):
            result["applied"] = True
            result["policy"] = name
        return result


_adapter: OpenShellAdapter | None = None


def get_adapter() -> OpenShellAdapter:
    global _adapter
    if _adapter is not None:
        return _adapter
    mode = settings.NESTBOX_OPENSHELL_ADAPTER
    if mode == "cli":
        _adapter = CliAdapter()
        return _adapter
    if mode in {"auto", "sdk"}:
        try:
            _adapter = SdkAdapter()
            return _adapter
        except RuntimeError:
            if mode == "sdk":
                raise
    if mode == "auto":
        try:
            _adapter = CliAdapter()
            return _adapter
        except RuntimeError:
            pass
    _adapter = InMemoryAdapter()
    return _adapter
