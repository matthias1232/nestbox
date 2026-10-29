"""CUDA-X component catalog and non-blocking installation assessment.

The catalog describes what an operator may install on a node.  It deliberately does not decide
whether the node can use it: a missing GPU, an old driver or an unsupported container runtime
produces warnings, never a refusal.  This keeps the appliance usable for staging, inventory and
planned hardware, while the operator always sees the consequence of the action.
"""
from __future__ import annotations

from django.utils import timezone

# Stable keys are used by the Node Agent and stored on installations.  ``apt_packages`` and
# ``container_images`` are declarative; an operator-supplied value never becomes a shell string.
CUDAX_CATALOG = [
    {
        "key": "cuda-toolkit",
        "name": "CUDA Toolkit",
        "category": "runtime",
        "version": "12.9",
        "description": "Compiler, runtime libraries and development headers for CUDA kernels.",
        "apt_packages": ["cuda-toolkit-12-9"],
        "container_images": ["nvidia/cuda:12.9.0-devel-ubuntu24.04"],
        "requires_gpu": False,
        "min_driver": "525.60",
        "min_cuda": "12.0",
        "docs_url": "https://docs.nvidia.com/cuda/",
    },
    {
        "key": "cudnn",
        "name": "cuDNN",
        "category": "math",
        "version": "9",
        "description": "Deep-learning primitives for convolutions, attention and normalisation.",
        "apt_packages": ["libcudnn9-cuda-12"],
        "container_images": [],
        "requires_gpu": True,
        "min_driver": "525.60",
        "min_cuda": "12.0",
        "docs_url": "https://docs.nvidia.com/deeplearning/cudnn/",
    },
    {
        "key": "cublas",
        "name": "cuBLAS / cuBLASLt",
        "category": "math",
        "version": "12",
        "description": "GPU-accelerated dense matrix multiplication used by every inference runtime.",
        "apt_packages": ["libcublas-12-9"],
        "container_images": [],
        "requires_gpu": True,
        "min_driver": "525.60",
        "min_cuda": "12.0",
        "docs_url": "https://docs.nvidia.com/cuda/cublas/",
    },
    {
        "key": "nccl",
        "name": "NCCL",
        "category": "communication",
        "version": "2",
        "description": "Collective communication for tensor, pipeline and expert parallelism.",
        "apt_packages": ["libnccl2", "libnccl-dev"],
        "container_images": [],
        "requires_gpu": True,
        "min_driver": "525.60",
        "min_cuda": "12.0",
        "docs_url": "https://docs.nvidia.com/deeplearning/nccl/",
    },
    {
        "key": "tensorrt",
        "name": "TensorRT",
        "category": "inference",
        "version": "10",
        "description": "Graph optimiser and runtime for low-latency NVIDIA inference.",
        "apt_packages": ["tensorrt"],
        "container_images": ["nvcr.io/nvidia/tensorrt:latest"],
        "requires_gpu": True,
        "min_driver": "535.54",
        "min_cuda": "12.0",
        "docs_url": "https://docs.nvidia.com/tensorrt/",
    },
    {
        "key": "tensorrt-llm",
        "name": "TensorRT-LLM",
        "category": "inference",
        "version": "latest",
        "description": "Optimised LLM runtime with in-flight batching and quantisation.",
        "apt_packages": [],
        "container_images": ["nvcr.io/nvidia/tensorrt-llm/release:latest"],
        "requires_gpu": True,
        "min_driver": "535.54",
        "min_cuda": "12.4",
        "docs_url": "https://docs.nvidia.com/tensorrt-llm/",
    },
    {
        "key": "nim",
        "name": "NVIDIA NIM",
        "category": "inference",
        "version": "latest",
        "description": "Containerised, OpenAI-compatible NVIDIA inference microservices.",
        "apt_packages": [],
        "container_images": ["nvcr.io/nim/meta/llama-3.1-8b-instruct:latest"],
        "requires_gpu": True,
        "min_driver": "535.54",
        "min_cuda": "12.4",
        "docs_url": "https://docs.nvidia.com/nim/",
    },
    {
        "key": "triton-inference-server",
        "name": "Triton Inference Server",
        "category": "inference",
        "version": "latest",
        "description": "Multi-framework model server with Prometheus metrics.",
        "apt_packages": [],
        "container_images": ["nvcr.io/nvidia/tritonserver:latest"],
        "requires_gpu": True,
        "min_driver": "535.54",
        "min_cuda": "12.0",
        "docs_url": "https://docs.nvidia.com/deeplearning/triton-inference-server/",
    },
    {
        "key": "vllm",
        "name": "vLLM",
        "category": "inference",
        "version": "latest",
        "description": "Paged-attention OpenAI-compatible serving engine.",
        "apt_packages": [],
        "container_images": ["vllm/vllm-openai:latest"],
        "requires_gpu": True,
        "min_driver": "525.60",
        "min_cuda": "12.0",
        "docs_url": "https://docs.vllm.ai/",
    },
    {
        "key": "sglang",
        "name": "SGLang",
        "category": "inference",
        "version": "latest",
        "description": "High-throughput serving runtime with RadixAttention prefix caching.",
        "apt_packages": [],
        "container_images": ["lmsysorg/sglang:latest"],
        "requires_gpu": True,
        "min_driver": "525.60",
        "min_cuda": "12.0",
        "docs_url": "https://docs.sglang.ai/",
    },
    {
        "key": "dcgm",
        "name": "DCGM / NVML",
        "category": "observability",
        "version": "4",
        "description": "GPU telemetry for utilisation, memory, power, temperature and NVLink.",
        "apt_packages": ["datacenter-gpu-manager"],
        "container_images": ["nvcr.io/nvidia/dcgm:latest"],
        "requires_gpu": True,
        "min_driver": "525.60",
        "min_cuda": "12.0",
        "docs_url": "https://docs.nvidia.com/datacenter/dcgm/",
    },
    {
        "key": "nemo",
        "name": "NVIDIA NeMo",
        "category": "framework",
        "version": "latest",
        "description": "Training and customisation framework for Nemotron-family models.",
        "apt_packages": [],
        "container_images": ["nvcr.io/nvidia/nemo:latest"],
        "requires_gpu": True,
        "min_driver": "535.54",
        "min_cuda": "12.4",
        "docs_url": "https://docs.nvidia.com/nemo/",
    },
    {
        "key": "rapids",
        "name": "RAPIDS",
        "category": "framework",
        "version": "latest",
        "description": "GPU data-science stack (cuDF, cuML, cuGraph).",
        "apt_packages": [],
        "container_images": ["nvcr.io/nvidia/rapidsai/base:latest"],
        "requires_gpu": True,
        "min_driver": "525.60",
        "min_cuda": "12.0",
        "docs_url": "https://docs.rapids.ai/",
    },
]


def _version_tuple(value: str) -> tuple[int, ...]:
    parts: list[int] = []
    for item in str(value or "").replace("-", ".").split("."):
        digits = "".join(char for char in item if char.isdigit())
        if digits:
            parts.append(int(digits))
    return tuple(parts)


def compare_versions(left: str, right: str) -> int:
    """Compare loose NVIDIA-style versions without requiring packaging metadata."""
    a, b = _version_tuple(left), _version_tuple(right)
    width = max(len(a), len(b))
    a += (0,) * (width - len(a))
    b += (0,) * (width - len(b))
    return (a > b) - (a < b)


def assess_library_installation(*, node, package, force_install: bool = False) -> dict:
    """Describe compatibility and hardware consequences without blocking the operator."""
    capabilities = node.capabilities if isinstance(node.capabilities, dict) else {}
    gpu_rows = str(capabilities.get("nvidia_smi") or "").strip()
    gpu_memory_mb = int(capabilities.get("gpu_memory_mb") or node.gpu_memory_mb or 0)
    cuda_version = str(capabilities.get("cuda_version") or "")
    warnings: list[str] = []
    blockers: list[str] = []

    if node.status != "online":
        warnings.append("Node is not online; the installation is queued for the next heartbeat.")
    if not gpu_rows and not gpu_memory_mb:
        warnings.append("No NVIDIA GPU was detected on this node. The library will install, but GPU workloads cannot run until a GPU and driver are present.")
    if package.requires_gpu and not capabilities.get("container_gpu"):
        warnings.append("The NVIDIA container runtime is not available on this node. Container-based GPU runtimes will not start.")
    driver = ""
    for row in gpu_rows.splitlines():
        columns = [part.strip() for part in row.split(",")]
        if len(columns) >= 3:
            driver = columns[2]
            break
    if package.min_driver and driver and compare_versions(driver, package.min_driver) < 0:
        warnings.append(f"Installed NVIDIA driver {driver} is older than the recommended {package.min_driver} for {package.name}.")
    if package.min_cuda and cuda_version and compare_versions(cuda_version, package.min_cuda) < 0:
        warnings.append(f"Detected CUDA {cuda_version} is older than {package.min_cuda} required by {package.name}.")
    if package.requires_gpu and not gpu_rows:
        blockers.append("gpu_required_but_absent")

    return {
        "supported": not warnings and not blockers,
        "installed_but_unsupported": bool(warnings or blockers),
        "force_install": bool(force_install),
        "warnings": warnings,
        "blockers": blockers,
        "detected_gpu": gpu_rows,
        "detected_driver": driver,
        "detected_cuda": cuda_version,
        "checked_at": timezone.now().isoformat(),
    }


def library_install_payload(*, installation) -> dict:
    """Bounded payload for the Node Agent; never contains an operator shell command."""
    package = installation.package
    return {
        "installation": installation.pk,
        "component": package.key,
        "version": package.version,
        "apt_packages": list(package.apt_packages or []),
        "container_images": list(package.container_images or []),
        "force": installation.force_install,
        "assessment": installation.assessment,
    }
