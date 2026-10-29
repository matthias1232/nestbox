"""Seed the editable CUDA-X component catalog.

The catalog lives in ``apps/core/cudax.py`` for code defaults; this migration copies the initial
entries so a fresh appliance already offers the supported components.  Operators may edit them
in the admin afterwards; migrations never overwrite those edits.
"""
from django.db import migrations

CATALOG = [
    {"key": "cuda-toolkit", "name": "CUDA Toolkit", "category": "runtime", "version": "12.9",
     "description": "Compiler, runtime libraries and development headers for CUDA kernels.",
     "apt_packages": ["cuda-toolkit-12-9"], "container_images": ["nvidia/cuda:12.9.0-devel-ubuntu24.04"],
     "requires_gpu": False, "min_driver": "525.60", "min_cuda": "12.0", "docs_url": "https://docs.nvidia.com/cuda/"},
    {"key": "cudnn", "name": "cuDNN", "category": "math", "version": "9",
     "description": "Deep-learning primitives for convolutions, attention and normalisation.",
     "apt_packages": ["libcudnn9-cuda-12"], "container_images": [],
     "requires_gpu": True, "min_driver": "525.60", "min_cuda": "12.0", "docs_url": "https://docs.nvidia.com/deeplearning/cudnn/"},
    {"key": "cublas", "name": "cuBLAS / cuBLASLt", "category": "math", "version": "12",
     "description": "GPU-accelerated dense matrix multiplication used by every inference runtime.",
     "apt_packages": ["libcublas-12-9"], "container_images": [],
     "requires_gpu": True, "min_driver": "525.60", "min_cuda": "12.0", "docs_url": "https://docs.nvidia.com/cuda/cublas/"},
    {"key": "nccl", "name": "NCCL", "category": "communication", "version": "2",
     "description": "Collective communication for tensor, pipeline and expert parallelism.",
     "apt_packages": ["libnccl2", "libnccl-dev"], "container_images": [],
     "requires_gpu": True, "min_driver": "525.60", "min_cuda": "12.0", "docs_url": "https://docs.nvidia.com/deeplearning/nccl/"},
    {"key": "tensorrt", "name": "TensorRT", "category": "inference", "version": "10",
     "description": "Graph optimiser and runtime for low-latency NVIDIA inference.",
     "apt_packages": ["tensorrt"], "container_images": ["nvcr.io/nvidia/tensorrt:latest"],
     "requires_gpu": True, "min_driver": "535.54", "min_cuda": "12.0", "docs_url": "https://docs.nvidia.com/tensorrt/"},
    {"key": "tensorrt-llm", "name": "TensorRT-LLM", "category": "inference", "version": "latest",
     "description": "Optimised LLM runtime with in-flight batching and quantisation.",
     "apt_packages": [], "container_images": ["nvcr.io/nvidia/tensorrt-llm/release:latest"],
     "requires_gpu": True, "min_driver": "535.54", "min_cuda": "12.4", "docs_url": "https://docs.nvidia.com/tensorrt-llm/"},
    {"key": "nim", "name": "NVIDIA NIM", "category": "inference", "version": "latest",
     "description": "Containerised, OpenAI-compatible NVIDIA inference microservices.",
     "apt_packages": [], "container_images": ["nvcr.io/nim/meta/llama-3.1-8b-instruct:latest"],
     "requires_gpu": True, "min_driver": "535.54", "min_cuda": "12.4", "docs_url": "https://docs.nvidia.com/nim/"},
    {"key": "triton-inference-server", "name": "Triton Inference Server", "category": "inference", "version": "latest",
     "description": "Multi-framework model server with Prometheus metrics.",
     "apt_packages": [], "container_images": ["nvcr.io/nvidia/tritonserver:latest"],
     "requires_gpu": True, "min_driver": "535.54", "min_cuda": "12.0",
     "docs_url": "https://docs.nvidia.com/deeplearning/triton-inference-server/"},
    {"key": "vllm", "name": "vLLM", "category": "inference", "version": "latest",
     "description": "Paged-attention OpenAI-compatible serving engine.",
     "apt_packages": [], "container_images": ["vllm/vllm-openai:latest"],
     "requires_gpu": True, "min_driver": "525.60", "min_cuda": "12.0", "docs_url": "https://docs.vllm.ai/"},
    {"key": "sglang", "name": "SGLang", "category": "inference", "version": "latest",
     "description": "High-throughput serving runtime with RadixAttention prefix caching.",
     "apt_packages": [], "container_images": ["lmsysorg/sglang:latest"],
     "requires_gpu": True, "min_driver": "525.60", "min_cuda": "12.0", "docs_url": "https://docs.sglang.ai/"},
    {"key": "dcgm", "name": "DCGM / NVML", "category": "observability", "version": "4",
     "description": "GPU telemetry for utilisation, memory, power, temperature and NVLink.",
     "apt_packages": ["datacenter-gpu-manager"], "container_images": ["nvcr.io/nvidia/dcgm:latest"],
     "requires_gpu": True, "min_driver": "525.60", "min_cuda": "12.0", "docs_url": "https://docs.nvidia.com/datacenter/dcgm/"},
    {"key": "nemo", "name": "NVIDIA NeMo", "category": "framework", "version": "latest",
     "description": "Training and customisation framework for Nemotron-family models.",
     "apt_packages": [], "container_images": ["nvcr.io/nvidia/nemo:latest"],
     "requires_gpu": True, "min_driver": "535.54", "min_cuda": "12.4", "docs_url": "https://docs.nvidia.com/nemo/"},
    {"key": "rapids", "name": "RAPIDS", "category": "framework", "version": "latest",
     "description": "GPU data-science stack (cuDF, cuML, cuGraph).",
     "apt_packages": [], "container_images": ["nvcr.io/nvidia/rapidsai/base:latest"],
     "requires_gpu": True, "min_driver": "525.60", "min_cuda": "12.0", "docs_url": "https://docs.rapids.ai/"},
]


def seed(apps, schema_editor):
    CudaXPackage = apps.get_model("core", "CudaXPackage")
    for entry in CATALOG:
        CudaXPackage.objects.update_or_create(key=entry["key"], defaults=entry)


def unseed(apps, schema_editor):
    CudaXPackage = apps.get_model("core", "CudaXPackage")
    CudaXPackage.objects.filter(key__in=[entry["key"] for entry in CATALOG]).delete()


class Migration(migrations.Migration):
    dependencies = [("core", "0010_cudax_libraries")]
    operations = [migrations.RunPython(seed, unseed)]
