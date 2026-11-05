# Metrics

Two different things carry the name. **Sandbox resource history** is stored and
drawn over a window; **model metrics** are read live from the server a model
runs as. Neither is a monitoring system: both are bounded, and both say when
they have nothing.

## One sample, every five seconds

The runner takes one `docker stats` one-shot per sandbox every five seconds
(`NESTBOX_METRICS_INTERVAL`, default 5;
`services/sandbox-runner/app/stats.py`). There is no stream and no state on the
runner: a stats stream per sandbox would be a connection per sandbox that has to
survive a runner restart, and the console needs one point per interval.

The numbers are Docker's own. `cpu_pct` is the container's share of **all host
cores** — a container pinned to one core of four reads 25 at full load.
`mem_bytes` is current usage with the page cache subtracted. Network and block
I/O are cumulative counters, so two samples are needed to draw a rate.

The runner posts batches to `POST /api/v1/internal/metrics/batch` with
`x-nestbox-node`, `x-nestbox-environment` and the node's bearer token
(`services/control-api-rust/src/api/metrics.rs`). The route is not
session-authenticated: `policy_service::authenticate_node` checks the token, and
the batch is accepted only for sandboxes of that node's environment. The batch
names containers, not ids; an unknown name is dropped and counted rather than
rejecting the whole batch.

Ingest is honest about loss: a sample older than the raw retention or more than
five minutes in the future is dropped, as is a sample whose numbers cannot be
true (such as a negative byte count). The answer reports `stored`,
`dropped_out_of_window`, `dropped_implausible` and `dropped_unknown_sandbox`.

## What is stored, and for how long

Raw samples live in daily partitions of `sandbox_metrics` for **24 hours** and
are then dropped by partition (`migrations/0020_sandbox_metrics.sql`,
`metrics_service::maintain_partitions`). A one-minute rollup,
`sandbox_metrics_1m`, is kept for **7 days**; `metrics_service::rollup` is an
upsert keyed on the minute, so running it twice writes the same rows.

The work is defined as two job kinds, `metrics_partition_maintenance` (default
00:15, one day of raw) and `metrics_rollup` (default every five minutes, a
30-minute window that repairs five missed ticks; retention is clamped to 1–30
days). The migration seeds both schedules, but the control plane has **no
scheduler loop**: `POST /api/v1/schedules/{id}/run` creates the job and
`job_service::run_schedule` only executes the catalog sync itself. Until
something calls `metrics_service::run_job` for these kinds, the 24-hour and
7-day graphs have no rows, and retention does not move. The migration
pre-creates today and the next two days of raw partitions, so a fresh install
accepts samples for three days without maintenance.

## Reading it

`GET /sandboxes/{id}/metrics?range=1h|24h|7d` returns a `MetricSeries` with the
points and, in the answer, the step the server chose and which table answered
(`raw` or `rollup`). A caller asks for a window, not a table:

| Range | Source | Step | Point budget |
|---|---|---|---|
| `1h` | raw 5 s samples | 5 s | 720 |
| `24h` | one-minute rollup | 60 s | 1 440 |
| `7d` | one-minute rollup | 60 s | 10 080 |

`step` may make the answer coarser, never finer: the server clamps it to at
least the natural step and at most the window. An unknown range is `422`,
because a console that asks for something other than it draws is a bug worth
naming. The answer always says its source, so a gap is not guessed at.

## The process table

`GET /sandboxes/{id}/processes` reads the process table live from the runner,
bounded by the runner's own cap (`metrics_service::processes`). It is not
history: two reads a second apart can disagree.

`POST /sandboxes/{id}/processes/{pid}/action` applies one of five fixed verbs —
`terminate`, `kill`, `pause`, `resume`, `set_nice`. No user string becomes a
command; `set_nice` takes a value from -20 to 19, and raising priority above
normal (a negative value) is admin-only. PID 1 is refused: the entrypoint is
controlled through the sandbox's lifecycle, not by signal.

## Model metrics

`GET /models/{key}/metrics` is a different path: the runner asks the running
model server's own `http://<container>:<port>/metrics` and parses the Prometheus
text (`services/sandbox-runner/app/main.py`, `app/model_metrics.py`). A server
started without `--metrics`, or one that answers 404, produces `503` with the
reason and the URL — not an empty graph. These numbers are live and are not
stored.

## Where this lives in the code

| Concern | File |
|---|---|
| Types, ranges and point budgets | `services/control-api-rust/src/domain/metrics.rs` |
| Ingest, query, rollup, partitions, processes | `services/control-api-rust/src/services/metrics_service.rs` |
| Routes | `services/control-api-rust/src/api/metrics.rs` |
| Runner sampler | `services/sandbox-runner/app/stats.py` |
| Runner model metrics | `services/sandbox-runner/app/main.py`, `app/model_metrics.py` |
| Schema and schedules | `services/control-api-rust/migrations/0020_sandbox_metrics.sql` |
| Console | `services/web-console-solid/src/features/sandboxes/` (usage and processes tabs) |
| Decision | `docs/adr/0025-sandbox-metrics-live-in-postgresql.md` |
