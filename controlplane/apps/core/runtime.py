"""Container runtime access.

The appliance controls containers through the local Docker/Podman socket. Everything is wrapped
so a missing socket degrades into a clear ``runtime.unavailable`` error instead of a stack trace
on a developer machine that has no Docker.
"""
from __future__ import annotations

import logging
from collections.abc import Iterator
from datetime import datetime
from typing import Any

from django.conf import settings
from django.utils import timezone

from apps.api.errors import NotFound, RuntimeUnavailable
from apps.containers.models import Container
from apps.core.models import Node

logger = logging.getLogger(__name__)

ROLE_LABEL = "io.nestbox.role"


class DockerRuntime:
    """Thin, defensive wrapper around the Docker SDK."""

    _client = None

    def client(self):  # noqa: ANN201
        if self._client is not None:
            return self._client
        try:
            import docker  # noqa: F401
        except ImportError as exc:  # pragma: no cover
            raise RuntimeUnavailable("Docker SDK is not installed.") from exc
        try:
            self._client = docker.DockerClient(base_url=settings.NESTBOX_DOCKER_SOCKET, timeout=5)
            self._client.ping()
        except Exception as exc:  # noqa: BLE001
            self._client = None
            raise RuntimeUnavailable(
                "Container runtime is not reachable.",
                code="runtime.unavailable",
                details={"socket": settings.NESTBOX_DOCKER_SOCKET, "reason": str(exc)[:200]},
            ) from exc
        return self._client

    def available(self) -> bool:
        try:
            self.client()
            return True
        except RuntimeUnavailable:
            return False

    # -- read ---------------------------------------------------------------------------------
    def list_containers(self) -> list[dict[str, Any]]:
        client = self.client()
        out: list[dict[str, Any]] = []
        for c in client.containers.list(all=True):
            attrs = c.attrs or {}
            state = (attrs.get("State") or {}).get("Status", "unknown")
            health = ((attrs.get("State") or {}).get("Health") or {}).get("Status", "")
            labels = attrs.get("Config", {}).get("Labels") or {}
            ports = []
            for container_port, bindings in (attrs.get("NetworkSettings", {}).get("Ports") or {}).items():
                for b in bindings or []:
                    ports.append(
                        {
                            "container": container_port,
                            "host_ip": b.get("HostIp", "0.0.0.0"),
                            "host_port": b.get("HostPort", ""),
                        }
                    )
            started = (attrs.get("State") or {}).get("StartedAt")
            out.append(
                {
                    "name": (attrs.get("Name") or c.name).lstrip("/"),
                    "container_id": (attrs.get("Id") or "")[:12],
                    "image": attrs.get("Config", {}).get("Image", ""),
                    "image_digest": (attrs.get("Image") or "")[:100],
                    "state": state if state in dict(Container._meta.get_field("state").choices) else "unknown",
                    "health": health,
                    "status_text": (attrs.get("State") or {}).get("Status", ""),
                    "ports": ports,
                    "labels": labels,
                    "role": labels.get(ROLE_LABEL, "other"),
                    "started_at": _parse_ts(started),
                }
            )
        return out

    def sync(self) -> int:
        """Reconcile the container table with the runtime. Returns the number of rows touched."""
        node, _ = Node.objects.get_or_create(name="local", defaults={"is_local": True})
        seen = set()
        touched = 0
        for info in self.list_containers():
            seen.add(info["name"])
            Container.objects.update_or_create(
                node=node,
                name=info["name"],
                defaults={
                    "container_id": info["container_id"],
                    "image": info["image"],
                    "image_digest": info["image_digest"],
                    "role": info["role"],
                    "state": info["state"],
                    "health": info["health"],
                    "status_text": info["status_text"],
                    "ports": info["ports"],
                    "labels": info["labels"],
                    "started_at": info["started_at"],
                },
            )
            touched += 1
        Container.objects.filter(node=node).exclude(name__in=seen).update(state="dead")
        Node.objects.filter(pk=node.pk).update(last_seen=timezone.now())
        return touched

    # -- write --------------------------------------------------------------------------------
    def action(self, name: str, verb: str) -> dict[str, Any]:
        client = self.client()
        try:
            container = client.containers.get(name)
        except Exception as exc:  # noqa: BLE001
            raise NotFound(f"Container {name!r} does not exist.", code="container.not_found") from exc

        if verb == "start":
            container.start()
        elif verb == "stop":
            container.stop(timeout=10)
        elif verb == "restart":
            container.restart(timeout=10)
        elif verb == "kill":
            container.kill()
        else:  # pragma: no cover - guarded by the view
            raise NotFound(f"Unknown action {verb!r}.", code="container.unknown_action")
        container.reload()
        return {"name": name, "state": container.status}

    def logs(self, name: str, tail: int = 200) -> Iterator[str]:
        client = self.client()
        try:
            container = client.containers.get(name)
        except Exception as exc:  # noqa: BLE001
            raise NotFound(f"Container {name!r} does not exist.", code="container.not_found") from exc
        for chunk in container.logs(stream=True, follow=True, tail=tail, timestamps=True):
            yield chunk.decode("utf-8", errors="replace")

    def processes(self, name: str) -> list[dict[str, str]]:
        """Return a bounded process inventory from a running sandbox container."""
        client = self.client()
        try:
            container = client.containers.get(name)
            rows = container.top(ps_args="-eo pid,ppid,user,%cpu,%mem,etime,args").get("Processes") or []
        except Exception as exc:  # noqa: BLE001
            raise NotFound(f"Container {name!r} does not exist or is not running.", code="runtime.processes_unavailable") from exc
        result: list[dict[str, str]] = []
        for row in rows[:1000]:
            values = list(row) if isinstance(row, (list, tuple)) else str(row).split(None, 6)
            values += [""] * (7 - len(values))
            result.append(dict(zip(("pid", "ppid", "user", "cpu", "memory", "elapsed", "command"), values, strict=True)))
        return result

    def snapshot(self, name: str, *, log_tail: int = 100) -> dict[str, Any]:
        """Return one bounded, point-in-time container observation for topology drill-down.

        Docker does not expose a durable request list. Network destinations therefore
        come from attributed gateway telemetry; this method reports only facts Docker
        can provide now: state, resource counters, listening/published ports and log tail.
        """
        client = self.client()
        try:
            container = client.containers.get(name)
            container.reload()
            attrs = container.attrs or {}
            stats = container.stats(stream=False) or {}
            state = attrs.get("State") or {}
            network = attrs.get("NetworkSettings") or {}
            raw_logs = container.logs(tail=max(1, min(log_tail, 500)), timestamps=True)
        except Exception as exc:  # noqa: BLE001
            raise NotFound(f"Container {name!r} cannot be observed.", code="runtime.snapshot_unavailable") from exc
        cpu = stats.get("cpu_stats") or {}
        cpu_prev = stats.get("precpu_stats") or {}
        cpu_delta = (cpu.get("cpu_usage") or {}).get("total_usage", 0) - (cpu_prev.get("cpu_usage") or {}).get("total_usage", 0)
        system_delta = cpu.get("system_cpu_usage", 0) - cpu_prev.get("system_cpu_usage", 0)
        online = len((cpu.get("cpu_usage") or {}).get("percpu_usage") or []) or 1
        cpu_percent = round((cpu_delta / system_delta) * online * 100, 2) if system_delta > 0 else None
        memory = stats.get("memory_stats") or {}
        return {
            "name": name,
            "state": state.get("Status", "unknown"),
            "health": (state.get("Health") or {}).get("Status", "not configured"),
            "cpu_percent": cpu_percent,
            "memory_bytes": memory.get("usage"),
            "memory_limit_bytes": memory.get("limit"),
            "network_rx_bytes": sum((value or {}).get("rx_bytes", 0) for value in (stats.get("networks") or {}).values()),
            "network_tx_bytes": sum((value or {}).get("tx_bytes", 0) for value in (stats.get("networks") or {}).values()),
            "published_ports": network.get("Ports") or {},
            "log_tail": raw_logs.decode("utf-8", errors="replace") if isinstance(raw_logs, bytes) else str(raw_logs),
            "observation": "live docker snapshot",
        }

    def signal_process(self, name: str, pid: int, signal: str) -> dict[str, Any]:
        """Signal a numeric PID without accepting a shell command from an API client."""
        if signal not in {"TERM", "KILL"}:
            raise NotFound(f"Unsupported process signal {signal!r}.", code="runtime.signal_unknown")
        client = self.client()
        try:
            container = client.containers.get(name)
            result = container.exec_run(["/bin/kill", f"-{signal}", str(pid)], demux=True)
        except Exception as exc:  # noqa: BLE001
            raise NotFound(f"Container {name!r} does not exist or is not running.", code="runtime.process_unavailable") from exc
        exit_code = getattr(result, "exit_code", 1)
        if exit_code != 0:
            raise NotFound(f"Process {pid} could not be signalled.", code="runtime.process_not_found")
        return {"container": name, "pid": pid, "signal": signal, "state": "requested"}


def _parse_ts(value: str | None) -> datetime | None:
    if not value or value.startswith("0001-01-01"):
        return None
    try:
        return datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        return None


runtime = DockerRuntime()
