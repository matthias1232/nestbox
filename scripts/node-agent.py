#!/usr/bin/env python3
"""Headless Nestbox Node Agent.

The agent deliberately exposes no web UI. It establishes outbound enrollment and heartbeats to
the Master, reports hardware capabilities and forwards already-redacted runtime telemetry. Egress
proxies/Resolvers call the same ingest endpoint with this node credential.
"""
from __future__ import annotations

import contextlib
import json
import os
import platform
import subprocess
import sys
import time
from pathlib import Path
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

STATE_PATH = Path(os.environ.get("NESTBOX_NODE_STATE", "/var/lib/nestbox/node-agent.json"))
MASTER = os.environ.get("NESTBOX_MASTER_URL", "").rstrip("/")
ENROLLMENT = os.environ.get("NESTBOX_ENROLLMENT_TOKEN", "")
ROLE = os.environ.get("NESTBOX_NODE_ROLE", "sandbox_worker")


def request(path: str, payload: dict, token: str = "") -> dict:
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    body = json.dumps(payload).encode()
    with urlopen(Request(f"{MASTER}{path}", data=body, headers=headers), timeout=10) as response:  # noqa: S310
        text = response.read().decode()
        return json.loads(text) if text else {}


def forward_spool(state: dict) -> None:
    """Forward line-delimited resolver/proxy events produced by local runtime components.

    The spool is append-only for producers and truncated only after a successful per-event ingest.
    Invalid lines are retained with a diagnostic rather than silently treated as network traffic.
    """
    spool = Path(os.environ.get("NESTBOX_TELEMETRY_SPOOL", "/var/lib/nestbox/telemetry.ndjson"))
    if not spool.exists():
        return
    pending = spool.read_text(encoding="utf-8").splitlines()
    remaining: list[str] = []
    for line in pending[:1000]:
        try:
            event = json.loads(line)
            event["node"] = state["name"]
            request("/api/v1/telemetry/ingest/", event, state["agent_token"])
        except (HTTPError, URLError, OSError, ValueError, KeyError) as exc:
            print(f"[nestbox-node-agent] telemetry ingest deferred: {exc}", file=sys.stderr, flush=True)
            remaining.append(line)
    remaining.extend(pending[1000:])
    spool.write_text("\n".join(remaining) + ("\n" if remaining else ""), encoding="utf-8")


def forward_privacy_spool(state: dict) -> None:
    """Submit local proxy pre-egress checks; content lives only until this request finishes.

    The proxy writes a request immediately before it would contact an external model.
    A failed controller call is retained: the proxy must fail closed in strict mode rather
    than make an unreviewed cloud request.
    """
    spool = Path(os.environ.get("NESTBOX_PRIVACY_SPOOL", "/var/lib/nestbox/privacy.ndjson"))
    if not spool.exists():
        return
    pending, remaining = spool.read_text(encoding="utf-8").splitlines(), []
    for line in pending[:1000]:
        try:
            event = json.loads(line)
            event["node"] = state["name"]
            decision = request("/api/v1/privacy/agent-inspect/", event, state["agent_token"])
            # The local proxy consumes this decision from its own response channel or spool
            # acknowledgement.  Never log event content here.
            if not decision.get("permitted", False):
                print("[nestbox-node-agent] privacy boundary blocked cloud egress", file=sys.stderr, flush=True)
        except (HTTPError, URLError, OSError, ValueError, KeyError) as exc:
            print(f"[nestbox-node-agent] privacy decision deferred: {exc}", file=sys.stderr, flush=True)
            remaining.append(line)
    remaining.extend(pending[1000:])
    spool.write_text("\n".join(remaining) + ("\n" if remaining else ""), encoding="utf-8")


def run_command(command: dict) -> tuple[bool, dict, str]:
    """Execute only the command kinds emitted by the Master whitelist."""
    kind = command["kind"]
    if kind == "health_probe":
        return True, {"docker": bool(shell("docker", "version", "--format", "{{.Server.Version}}")), "kernel": platform.release()}, ""
    if kind == "hardware_probe":
        return True, capabilities(), ""
    if kind == "runtime_sync":
        return True, {"containers": shell("docker", "ps", "--all", "--format", "{{.Names}}") .splitlines()}, ""
    if kind.startswith("model_"):
        return run_model_command(kind, command.get("input") or {})
    if kind in {"cuda_install", "cuda_remove"}:
        return run_cudax_command(kind, command.get("input") or {})
    return False, {}, f"unsupported command kind: {kind}"


def process_command(state: dict) -> None:
    """Claim and complete one bounded command; never execute a caller-provided shell string."""
    command = request(f"/api/v1/nodes/{state['name']}/commands/claim/", {}, state["agent_token"])
    if not command:
        return
    ok, result, error = run_command(command)
    request(
        f"/api/v1/nodes/{state['name']}/commands/{command['id']}/complete/",
        {"ok": ok, "result": result, "error": error},
        state["agent_token"],
    )


def sync_runtime_config(state: dict) -> None:
    """Persist the Master-approved workload view locally for the runtime supervisor/proxy."""
    config = request(f"/api/v1/nodes/{state['name']}/runtime-config/", {}, state["agent_token"])
    path = Path(os.environ.get("NESTBOX_RUNTIME_CONFIG", "/var/lib/nestbox/runtime-config.json"))
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(config, indent=2), encoding="utf-8")
    path.chmod(0o600)


def shell(*command: str) -> str:
    try:
        return subprocess.check_output(command, text=True, stderr=subprocess.DEVNULL, timeout=5).strip()
    except (OSError, subprocess.SubprocessError):
        return ""


def capabilities() -> dict:
    gpu = shell("nvidia-smi", "--query-gpu=name,memory.total,driver_version,compute_cap", "--format=csv,noheader,nounits")
    gpu_memory_mb = 0
    for row in gpu.splitlines():
        parts = [item.strip() for item in row.split(",")]
        if len(parts) > 1:
            with contextlib.suppress(ValueError):
                gpu_memory_mb += int(float(parts[1]))
    memory_mb = 0
    with contextlib.suppress(AttributeError, OSError, ValueError):
        memory_mb = int(os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES") / 1024 / 1024)
    return {
        "role": ROLE,
        "docker": bool(shell("docker", "version", "--format", "{{.Server.Version}}")),
        "os": platform.platform(),
        "kernel": platform.release(),
        "cpu_count": os.cpu_count() or 0,
        "nvidia_smi": gpu,
        "gpu_memory_mb": gpu_memory_mb,
        "memory_mb": memory_mb,
        "container_gpu": bool(shell("docker", "info", "--format", "{{json .Runtimes.nvidia}}")),
        "cuda_version": _cuda_version(),
        "dcgm": bool(shell("dcgmi", "discovery", "-l")),
    }


def _cuda_version() -> str:
    output = shell("nvidia-smi")
    marker = "CUDA Version:"
    if marker not in output:
        return ""
    return output.split(marker, 1)[1].split()[0]


def _model_container(name: str) -> str:
    return f"nestbox-model-{name}"


def _model_args(runtime: str, model_ref: str, config: dict) -> list[str]:
    """Translate a reviewed configuration allowlist to runtime arguments.

    Unknown keys remain controller metadata.  This blocks user supplied flags from becoming a
    Node-Agent shell escape while retaining the raw configuration in the audited revision.
    """
    if runtime == "vllm":
        mapping = {"max_model_len": "--max-model-len", "gpu_memory_utilization": "--gpu-memory-utilization",
                   "tensor_parallel_size": "--tensor-parallel-size", "pipeline_parallel_size": "--pipeline-parallel-size",
                   "max_num_seqs": "--max-num-seqs", "max_num_batched_tokens": "--max-num-batched-tokens",
                   "quantization": "--quantization", "dtype": "--dtype", "kv_cache_dtype": "--kv-cache-dtype",
                   "attention_backend": "--attention-backend", "served_model_name": "--served-model-name"}
        args = ["--model", model_ref, "--host", "0.0.0.0", "--port", str(config.get("port", 8000))]
        for key, flag in mapping.items():
            value = config.get(key)
            if value not in (None, "", False):
                args.extend([flag, str(value)])
        if config.get("enable_prefix_caching"):
            args.append("--enable-prefix-caching")
        if config.get("enforce_eager"):
            args.append("--enforce-eager")
        return args
    if runtime in {"sglang", "tensorrt_llm", "nim", "triton"}:
        # Images expose their own entrypoint. Model identifiers and the reviewed JSON are passed
        # as environment metadata, avoiding shell evaluation and retaining runtime portability.
        return []
    raise ValueError("unsupported runtime")


def run_model_command(kind: str, payload: dict) -> tuple[bool, dict, str]:
    name = str(payload.get("deployment") or "")
    runtime = str(payload.get("runtime") or "")
    image = str(payload.get("image") or "")
    model_ref = str(payload.get("model_ref") or "")
    config = payload.get("configuration") if isinstance(payload.get("configuration"), dict) else {}
    if not name or runtime not in {"vllm", "sglang", "tensorrt_llm", "nim", "triton"} or not image or not model_ref:
        return False, {}, "invalid bounded model command payload"
    container = _model_container(name)
    if kind == "model_install":
        result = subprocess.run(["docker", "pull", image], text=True, capture_output=True, timeout=3600)
        return (result.returncode == 0, {"image": image, "state": "installed"}, result.stderr[-500:])
    if kind == "model_stop":
        result = subprocess.run(["docker", "rm", "-f", container], text=True, capture_output=True, timeout=60)
        return (result.returncode == 0 or "No such container" in result.stderr, {"state": "stopped"}, result.stderr[-500:])
    if kind in {"model_start", "model_apply_config"}:
        subprocess.run(["docker", "rm", "-f", container], text=True, capture_output=True, timeout=60)
        command = ["docker", "run", "-d", "--name", container, "--restart", "unless-stopped", "--gpus", "all",
                   "-e", f"NESTBOX_MODEL_REF={model_ref}", "-e", f"NESTBOX_MODEL_CONFIG={json.dumps(config, separators=(',', ':'))}"]
        if runtime == "vllm":
            command.extend(["-p", f"{int(config.get('port', 8000))}:8000"])
        command.append(image)
        command.extend(_model_args(runtime, model_ref, config))
        result = subprocess.run(command, text=True, capture_output=True, timeout=180)
        return (result.returncode == 0, {"state": "running", "container": container,
                "endpoint": str(config.get("endpoint") or f"http://127.0.0.1:{int(config.get('port', 8000))}/v1")}, result.stderr[-500:])
    if kind == "model_probe":
        state = shell("docker", "inspect", "-f", "{{.State.Status}}", container)
        return (state == "running", {"state": "running" if state == "running" else "degraded", "container": container}, "" if state == "running" else f"container state: {state or 'missing'}")
    if kind in {"model_metrics", "model_logs"}:
        return True, {}, ""
    return False, {}, "unsupported model command"


def run_cudax_command(kind: str, payload: dict) -> tuple[bool, dict, str]:
    """Install or remove one catalogued CUDA-X component.

    Only images and package names declared in the controller catalog reach this function.  There is
    no shell interpolation; that is what keeps an "install anyway" button from becoming remote code
    execution.  Missing GPUs do not abort the install -- they are reported as warnings by the
    controller and the component is recorded as installed_but_unsupported.
    """
    component = str(payload.get("component") or "")
    version = str(payload.get("version") or "")
    images = [str(item) for item in payload.get("container_images") or []][:4]
    packages = [str(item) for item in payload.get("apt_packages") or []][:20]
    if not component:
        return False, {}, "invalid CUDA-X payload"
    errors: list[str] = []
    details: dict = {"component": component, "version": version, "images": [], "packages": []}

    if kind == "cuda_install":
        for image in images:
            result = subprocess.run(["docker", "pull", image], text=True, capture_output=True, timeout=3600)
            if result.returncode == 0:
                details["images"].append(image)
            else:
                errors.append(f"docker pull {image}: {result.stderr.strip()[-300:]}")
        allow_apt = os.environ.get("NESTBOX_ALLOW_APT", "1" if os.geteuid() == 0 else "0") == "1"
        if packages and allow_apt:
            subprocess.run(["apt-get", "update"], text=True, capture_output=True, timeout=600)
            result = subprocess.run(["apt-get", "install", "-y", "--no-install-recommends", *packages],
                                    text=True, capture_output=True, timeout=3600)
            if result.returncode == 0:
                details["packages"] = packages
            else:
                errors.append(f"apt-get install: {result.stderr.strip()[-300:]}")
        elif packages:
            errors.append("apt installation is disabled on this node (NESTBOX_ALLOW_APT=0).")
        if not images and not packages:
            details["note"] = "Component has no declarative image or package; recorded for assignment only."
        return (not errors, details, "; ".join(errors)[-500:])

    if kind == "cuda_remove":
        for image in images:
            subprocess.run(["docker", "rmi", image], text=True, capture_output=True, timeout=600)
        allow_apt = os.environ.get("NESTBOX_ALLOW_APT", "1" if os.geteuid() == 0 else "0") == "1"
        if packages and allow_apt:
            subprocess.run(["apt-get", "remove", "-y", *packages], text=True, capture_output=True, timeout=1800)
        return True, details, ""
    return False, {}, "unsupported CUDA-X command"


def enroll() -> dict:
    if STATE_PATH.exists():
        return json.loads(STATE_PATH.read_text(encoding="utf-8"))
    if not MASTER or not ENROLLMENT:
        raise RuntimeError("NESTBOX_MASTER_URL and NESTBOX_ENROLLMENT_TOKEN are required")
    hostname = platform.node() or "nestbox-node"
    result = request("/api/v1/nodes/enroll/", {
        "token": ENROLLMENT, "hostname": hostname, "capabilities": capabilities(),
    })
    STATE_PATH.parent.mkdir(parents=True, exist_ok=True)
    STATE_PATH.write_text(json.dumps({"name": result["name"], "agent_token": result["agent_token"]}), encoding="utf-8")
    STATE_PATH.chmod(0o600)
    return json.loads(STATE_PATH.read_text(encoding="utf-8"))


def main() -> int:
    state = enroll()
    interval = max(5, int(os.environ.get("NESTBOX_NODE_HEARTBEAT_SECONDS", "15")))
    while True:
        try:
            request(f"/api/v1/nodes/{state['name']}/heartbeat/", {"capabilities": capabilities()}, state["agent_token"])
            forward_spool(state)
            forward_privacy_spool(state)
            process_command(state)
            sync_runtime_config(state)
        except (HTTPError, URLError, OSError, ValueError) as exc:
            print(f"[nestbox-node-agent] heartbeat failed: {exc}", file=sys.stderr, flush=True)
        time.sleep(interval)


if __name__ == "__main__":
    raise SystemExit(main())
