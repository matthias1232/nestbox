"""Provider-neutral node setup recommendations and copy/paste enrollment material."""
from __future__ import annotations

import shlex

WORKLOADS = {
    "sandbox_worker": {"cpu": 4, "memory_mb": 8192, "disk_gb": 80, "gpu_vram_mb": 0},
    "model_worker": {"cpu": 8, "memory_mb": 32768, "disk_gb": 200, "gpu_vram_mb": 24576},
    "cuda_x": {"cpu": 8, "memory_mb": 32768, "disk_gb": 200, "gpu_vram_mb": 24576},
}


def requirements_for(*, role: str, model_vram_mb: int = 0, requires_gpu: bool = False) -> dict:
    """Return conservative minimum resources; no provider availability or price is invented."""
    base = dict(WORKLOADS[role])
    if requires_gpu or model_vram_mb:
        base["gpu_vram_mb"] = max(base["gpu_vram_mb"], model_vram_mb)
    return base


def render_setup(*, role: str, enrollment_token: str, repo_url: str, ref: str, master_url: str,
                 requirements: dict, provider: str = "brev") -> dict:
    """Render a pinned installer; this never creates a provider VM or makes price claims."""
    token = shlex.quote(enrollment_token)
    repo = shlex.quote(repo_url)
    ref = shlex.quote(ref)
    master = shlex.quote(master_url.rstrip("/"))
    script = f"""#!/usr/bin/env bash
set -euo pipefail
# Generated Nestbox Node Agent bootstrap. This configures an existing Ubuntu node only.
sudo apt-get update -qq
sudo apt-get install -y -qq ca-certificates curl git docker.io docker-compose-plugin
git clone --depth 1 --branch {ref} {repo} /opt/nestbox
cd /opt/nestbox
sudo env NESTBOX_MASTER_URL={master} ./scripts/install-node-agent.sh --role {shlex.quote(role)} --enrollment-token {token}
"""
    brev_command = (
        "# Create/select your VM in Brev first, then pass this setup script with --setup-path.\n"
        f"# Minimum recommendation: {requirements['cpu']} vCPU, {requirements['memory_mb']} MiB RAM, "
        f"{requirements['disk_gb']} GiB disk, {requirements['gpu_vram_mb']} MiB GPU VRAM.\n"
        "brev start <your-selected-vm-or-template> --setup-path ./nestbox-node-setup.sh"
    ) if provider == "brev" else "Use the generated shell script on your chosen provider VM."
    return {
        "provider": provider,
        "requirements": requirements,
        "master_url": master_url.rstrip("/"),
        "creates_vm": False,
        "pricing": "not_requested_or_verified",
        "setup_script": script,
        "brev_command": brev_command,
        "post_install": "The Node Agent connects outbound to the Master and remains pending validation until approved.",
    }
