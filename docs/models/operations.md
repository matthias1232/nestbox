# Model operations

Model operations is the local-model management surface of the control plane. It covers CUDA-X
components per node, model deployments, their runtime configuration, live metrics and logs.

Everything in this page follows one rule: **the operator decides, the appliance warns.** A missing
GPU, an old driver, a disabled container runtime or an oversized VRAM reservation never blocks an
installation or an assignment. It produces a stored warning, and the resulting state is visible:
`installed`, `installed_but_unsupported` or `installed_but_unschedulable`.

## CUDA-X components

The catalog contains the CUDA-X components the appliance knows how to install:

| Component | Category | Requires GPU |
|---|---|---|
| CUDA Toolkit | runtime | no |
| cuDNN, cuBLAS | math | yes |
| NCCL | communication | yes |
| TensorRT, TensorRT-LLM | inference | yes |
| NVIDIA NIM | inference | yes |
| Triton Inference Server | inference | yes |
| vLLM, SGLang | inference | yes |
| DCGM / NVML | observability | yes |
| NeMo, RAPIDS | framework | yes |

Operators may add custom components in the admin; the Node Agent only receives the declarative
`apt_packages` and `container_images` lists from that catalog, never a shell command.

### Assign and install

```http
POST /api/v1/cuda-x/installations/
{"node": 3, "package": 7, "force_install": false}
```

The response contains an `assessment`:

```json
{
  "state": "planned",
  "assessment": {
    "supported": false,
    "installed_but_unsupported": true,
    "warnings": [
      "No NVIDIA GPU was detected on this node. The library will install, but GPU workloads cannot run until a GPU and driver are present."
    ],
    "blockers": ["gpu_required_but_absent"]
  }
}
```

Install it anyway:

```http
POST /api/v1/cuda-x/installations/12/install/
{"reason": "Prepare the node for the GPU delivery next week."}
```

This queues a bounded `cuda_install` Node Agent command. The controller records the operator, the
reason, the warnings and the result. On success the installation becomes `installed` or
`installed_but_unsupported`; the difference is only the warning state, never a refusal.

Assign one component to several nodes at once:

```http
POST /api/v1/cuda-x/installations/bulk/
{"package": "nccl", "nodes": ["gpu-a", "gpu-b"], "force_install": true}
```

### Attach libraries to a model

```http
POST /api/v1/model-deployments/nemotron-3-nano/libraries/
{"installations": [12, 14]}
```

Only installations on the model's node are accepted; the response repeats every warning that
applies to the selected libraries.

## Model deployments

```http
POST /api/v1/model-deployments/
{
  "name": "nemotron-3-nano",
  "node": 3,
  "runtime": "vllm",
  "model_ref": "nvidia/Nemotron-3-Nano-30B-A3B",
  "reserved_vram_mb": 40960,
  "configuration": {
    "max_model_len": 32768,
    "gpu_memory_utilization": 0.9,
    "enable_prefix_caching": true
  }
}
```

`runtime` is one of `vllm`, `sglang`, `tensorrt_llm`, `nim`, `triton`. The catalog may also contain
provider models that are not locally installable; those stay external profiles.

### Versioned configuration and live apply

```http
POST /api/v1/model-deployments/nemotron-3-nano/config/
{
  "configuration": {"max_model_len": 65536, "kv_cache_dtype": "fp8"},
  "note": "Long-context evaluation",
  "apply": true
}
```

Every save creates an immutable revision with its resource assessment. `apply` queues a bounded
`model_apply_config` command; the Node Agent recreates the runtime container with the new values.
A failure leaves the previous revision available in the admin.

### Lifecycle and force

| Operation | Endpoint | Notes |
|---|---|---|
| install | `POST /model-deployments/{name}/install/` | pulls the runtime image |
| start | `POST /model-deployments/{name}/start/` | creates the runtime container |
| stop | `POST /model-deployments/{name}/stop/` | removes the container |
| probe | `POST /model-deployments/{name}/probe/` | reports runtime state |

If the assessment contains warnings, install and start answer `409
model.resource_warning_requires_force` until the request sets `"force": true` or the deployment was
created with `"force_install": true`. A forced operation is audited with its reason and warnings.

## Metrics and logs

Node Agents post redacted samples and log lines:

```http
POST /api/v1/model-metrics/ingest/
{"deployment": "nemotron-3-nano", "sandbox": "coding-01",
 "metrics": {"gpu_utilization": 0.87, "vram_used_mb": 38210,
             "prompt_tokens": 1200, "completion_tokens": 340,
             "cache_hit_rate": 0.42}}
```

```http
POST /api/v1/model-logs/ingest/
{"deployment": "nemotron-3-nano", "level": "error", "source": "vllm",
 "message": "CUDA out of memory"}
```

Credentials and common secret patterns are redacted before storage. Prompt and completion content
is never part of a sample; only counts, timing and resource numbers are kept.

Read the series, the consuming sandboxes and the filtered logs for one model:

```http
GET /api/v1/model-deployments/nemotron-3-nano/observability/?limit=200&level=error
```

The response includes `samples`, `logs` and `consumers` (sandbox names). Admin views provide the
same data with date hierarchies and filters.

## Hardware probe

The Node Agent reports GPU name, VRAM, driver, compute capability, detected CUDA version, container
GPU runtime, DCGM availability and host memory in every heartbeat. The controller uses that probe
for the assessments above; it never assumes a node is healthy because it is reachable.

## Retention

Metric samples and log entries are ordinary tables. Prune them with a scheduled management task
when a node reports frequently; the dashboard and API always read the retained window. Nothing in
this module requires prompt retention to produce useful statistics.
