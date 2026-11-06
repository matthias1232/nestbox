"""Nestbox accounting proxy — agent model traffic, accounted and privacy-checked.

The agent talks to this service as if it were the model provider; this service
talks to the provider. Every request is inspected before it leaves, and every
answer is turned into one metadata row. Two facts make the design what it is:

* **Credentials are forwarded, never stored.** The client's own `Authorization`
  (or `x-api-key`) header is passed on untouched. The proxy never logs in, never
  mints a token, and holds no provider key of its own.
* **Content is never kept.** Only a SHA-256 digest of the request body, the
  usage counters, the status, and the latency leave this process. Prompts and
  completions are not written to a row, not logged, and not sent anywhere except
  the upstream the agent chose — and, when `NESTBOX_LIVE_EVENTS=1` turns the
  live view on, the control API's live endpoint, which masks the text and
  stores nothing (see "live reports" below).

The three pieces, in the order they happen:

1. **Routing** picks an upstream from the path (`/v1/messages` is Anthropic,
   `/v1/chat/completions` is OpenAI, `/v1beta/models/...` is Gemini-style) and
   lets an `X-Nestbox-Upstream` header override the choice outright.
2. **Inspection** asks the control API (`POST /api/v1/internal/privacy/inspect`)
   about the request text. A refusal answers `403` and the request is not
   forwarded; a rewrite is written back into the JSON body before forwarding.
3. **Accounting** posts one row to `POST /api/v1/internal/accounting/record`
   after the client has its answer.

A body that is not inspectable JSON (binary uploads, pre-encoded streams) is
forwarded unchanged and marked `not_inspectable` — the honest label, because
"we did not look" and "we looked and it was clean" are different facts.

One path carries its own routing: `/s/<sandbox>/r/…` is the sandbox's **model
router**. The control plane grants models per sandbox, several of them may live
on different upstreams (a gateway, a local llama.cpp on a node, a provider), and
the agent names one model. The router therefore picks the upstream and the
credential from the grant named in the request body, instead of from the path
family or the caller's headers. `GET /s/<sandbox>/r/v1/models` answers the
granted list in the OpenAI shape, so an agent's model picker can ask for it.
A grant that names a model cluster is served **in this process**: the member is
picked here rather than by an HTTP call to this proxy's own address, so one
request writes one accounting row and no container name has to resolve.

Standard library only, for the same reason as `services/tool-images/mcp-hub`:
this image has no package manager step, so a registry outage or a hijacked
dependency cannot change what ships.
"""
from __future__ import annotations

import dataclasses
import hashlib
import hmac
import json
import os
import re
import threading
import time
import uuid
from dataclasses import dataclass
from http.client import HTTPConnection, HTTPSConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any
from urllib.parse import quote, urlsplit

# Path families. A path that is in none of them still goes to the default
# upstream, because an agent may use a provider we have not heard of yet.
ANTHROPIC_PATHS = frozenset({"/v1/messages", "/v1/complete"})
OPENAI_PATHS = frozenset(
    {"/v1/chat/completions", "/v1/responses", "/v1/embeddings"}
)
GEMINI_PREFIX = "/v1beta/models/"

INSPECT_PATH = "/api/v1/internal/privacy/inspect"
ACCOUNT_PATH = "/api/v1/internal/accounting/record"
# The live view of a request in flight. Nothing is stored there; the control API
# masks the text and publishes it on the bus.
LIVE_PATH = "/api/v1/internal/chats/live"
# The per-sandbox model grants the router routes by. The sandbox name is
# appended, already checked against `_SANDBOX_SEGMENT`.
MODELS_PATH = "/api/v1/internal/accounting/models/"

# The model list an agent asks for, and the path segment that marks the router.
ROUTER_MODELS = "/v1/models"
ROUTER_SEGMENT = "r"

UPSTREAM_HEADER = "x-nestbox-upstream"

# Headers that belong to one hop and must not be copied across either way.
HOP_BY_HOP = frozenset(
    {
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "trailers",
        "transfer-encoding",
        "upgrade",
    }
)

# Our own headers: the routing hint is ours, and `host`/`content-length` are
# recomputed for the upstream connection rather than copied.
REQUEST_DROP = HOP_BY_HOP | {"host", "content-length", UPSTREAM_HEADER}
RESPONSE_DROP = HOP_BY_HOP | {"content-length"}

CHUNK = 65536
MAX_REQUEST_BYTES = 32 * 1024 * 1024

# Live-report bounds. The user text is a caption and the answer text is a preview:
# the control API masks both and stores neither.
LIVE_USER_MAX = 2000
LIVE_TEXT_MAX = 16384
# The shortest gap between two delta reports of one request, so a fast answer
# cannot turn into one report per chunk.
LIVE_GAP = 0.4
# A live report is best effort: it never holds the answer it describes.
LIVE_TIMEOUT = 1.0


@dataclass(frozen=True)
class Config:
    """Everything this service knows, read from the environment once.

    Frozen so that a request handler cannot talk itself into a different
    upstream halfway through a request.
    """

    anthropic_upstream: str
    openai_upstream: str
    default_upstream: str
    control_api: str
    accounting_token: str
    sandbox: str
    agent_instance: str
    privacy_fail_closed: bool
    port: int
    upstream_timeout: float
    control_timeout: float
    # Off unless an operator turns it on: a live report carries text.
    live_events: bool = False
    # How long a cluster member has to accept a TCP connection. Deliberately
    # much shorter than `upstream_timeout`: a dead member must be skipped in
    # seconds, while a slow answer may still take minutes (ADR 0065 amendment).
    cluster_connect_timeout: float = 5.0

    @classmethod
    def from_env(cls, env: dict[str, str] | None = None) -> "Config":
        """Read the configuration. Every knob is an env var, none is a file."""
        source = os.environ if env is None else env
        return cls(
            anthropic_upstream=source.get(
                "NESTBOX_ANTHROPIC_UPSTREAM", "https://api.anthropic.com"
            ).rstrip("/"),
            openai_upstream=source.get(
                "NESTBOX_OPENAI_UPSTREAM", "https://api.openai.com"
            ).rstrip("/"),
            default_upstream=source.get("NESTBOX_DEFAULT_UPSTREAM", "").rstrip("/"),
            control_api=source.get(
                "NESTBOX_CONTROL_API", "http://127.0.0.1:8080"
            ).rstrip("/"),
            accounting_token=source.get("NESTBOX_ACCOUNTING_TOKEN", ""),
            sandbox=source.get("NESTBOX_SANDBOX", ""),
            agent_instance=source.get("NESTBOX_AGENT_INSTANCE", ""),
            privacy_fail_closed=source.get("NESTBOX_PRIVACY_FAIL_CLOSED", "0")
            in {"1", "true", "yes", "on"},
            port=int(source.get("NESTBOX_ACCOUNTING_PROXY_PORT", "8099")),
            upstream_timeout=float(
                source.get("NESTBOX_UPSTREAM_TIMEOUT", "120")
            ),
            control_timeout=float(source.get("NESTBOX_CONTROL_TIMEOUT", "5")),
            live_events=source.get("NESTBOX_LIVE_EVENTS", "0")
            in {"1", "true", "yes", "on"},
            cluster_connect_timeout=float(
                source.get("NESTBOX_CLUSTER_CONNECT_TIMEOUT", "5")
            ),
        )


CONFIG = Config.from_env()


class ControlError(Exception):
    """The control API could not be reached or answered with something unusable.

    The message carries a path and a status, never a body: a body here could
    contain the very content we are inspecting.
    """


class PrivacyBlocked(Exception):
    """The control API refused the request. The detector names the reason."""

    def __init__(self, detector: str | None) -> None:
        super().__init__(detector or "privacy")
        self.detector = detector


class UpstreamUnavailable(Exception):
    """No usable upstream for this path, with the error code to answer with."""

    def __init__(self, message: str, code: str) -> None:
        super().__init__(message)
        self.code = code


@dataclass
class Outcome:
    """What inspection decided about one request body."""

    action: str
    detector: str | None
    body: bytes


# -- routing ---------------------------------------------------------------


_SANDBOX_SEGMENT = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$")
_UPSTREAM_HOST = re.compile(r"^[A-Za-z0-9.-]+(:[0-9]{1,5})?$")


def split_identity(raw_path: str) -> tuple[str, str | None, str, bool] | None:
    """Read `/s/<sandbox>[/u/<scheme>/<host>][/r]/rest` off a request path.

    Returns `(sandbox, upstream_or_None, remaining_path_with_query, router)`,
    or `None` when the path carries no identity prefix. A malformed prefix is
    treated as no prefix at all, so it can never smuggle a value into a row or
    an upstream.

    `router` is True for `/s/<sandbox>/r/…`: that path asks this service to pick
    the upstream from the sandbox's model grants instead of from the path family
    or the caller's headers. The `/u/` form keeps its meaning and is still
    parsed in front of `/r/`, but a router request ignores it: the grant, not the
    caller, names the upstream there.
    """
    parts = urlsplit(raw_path)
    segments = parts.path.split("/")
    # ["", "s", "<sandbox>", ...]
    if len(segments) < 3 or segments[1] != "s" or not _SANDBOX_SEGMENT.match(segments[2]):
        return None
    sandbox = segments[2]
    rest = segments[3:]
    upstream: str | None = None
    if (
        len(rest) >= 3
        and rest[0] == "u"
        and rest[1] in {"http", "https"}
        and _UPSTREAM_HOST.match(rest[2])
    ):
        upstream = f"{rest[1]}://{rest[2]}"
        rest = rest[3:]
    router = False
    if rest and rest[0] == ROUTER_SEGMENT:
        router = True
        rest = rest[1:]
    remaining = "/" + "/".join(rest)
    if parts.query:
        remaining += "?" + parts.query
    return sandbox, upstream, remaining, router


def dialect_of(path: str) -> str:
    """The API family a path belongs to: `anthropic`, `openai`, `gemini`, `other`.

    Only the path decides. The `X-Nestbox-Upstream` header moves the request,
    it does not change what dialect the body is written in.
    """
    clean = urlsplit(path).path
    if clean in ANTHROPIC_PATHS:
        return "anthropic"
    if clean in OPENAI_PATHS:
        return "openai"
    if clean.startswith(GEMINI_PREFIX) or clean.startswith("/v1beta/"):
        return "gemini"
    return "other"


def upstream_for(config: Config, path: str, override: str | None) -> str:
    """The base URL a request goes to.

    An explicit `X-Nestbox-Upstream` wins over the path, because an operator
    running a gateway or a local model server needs to say so per request. The
    override is validated, not trusted: only `http` and `https` are forwarded,
    so the header cannot turn the proxy into a `file://` reader.
    """
    if override:
        parts = urlsplit(override.strip())
        if parts.scheme not in {"http", "https"} or not parts.netloc:
            raise UpstreamUnavailable(
                "X-Nestbox-Upstream must be an http(s) URL", "upstream.invalid"
            )
        return override.strip().rstrip("/")
    dialect = dialect_of(path)
    if dialect == "anthropic":
        return config.anthropic_upstream
    if dialect == "openai":
        return config.openai_upstream
    if config.default_upstream:
        return config.default_upstream
    raise UpstreamUnavailable(
        "no default upstream is configured", "upstream.unconfigured"
    )


def upstream_target(base: str, rest: str) -> str:
    """The path a request takes at `base`: one `/v1`, never two.

    An OpenAI-compatible server is configured either as `http://host:port` or as
    `http://host:port/v1`, and both mean the same server. Every real install's
    profile stores the `/v1` form, while this proxy appends the family's own
    `/v1/chat/completions`, which produced `/v1/v1/chat/completions` and a 404
    from the model server (ADR 0065 amendment). Both forms are normalised here,
    so the grant, the cluster view and the provider profile may each say what
    their source says.
    """
    prefix = urlsplit(base).path.rstrip("/")
    if prefix.endswith("/v1"):
        prefix = prefix[: -len("/v1")]
    return prefix + (rest if rest.startswith("/") else "/" + rest)


# -- the model router ------------------------------------------------------


def route_base(entry: dict[str, Any]) -> str:
    """The upstream base URL of one granted model, validated.

    A grant is written by an operator through the control API, but it is still
    not trusted here: only `http` and `https` are forwarded, so a grant can
    never turn this proxy into a `file://` reader.
    """
    base = str(entry.get("upstream_base") or "").strip().rstrip("/")
    parts = urlsplit(base)
    if parts.scheme not in {"http", "https"} or not parts.netloc:
        raise UpstreamUnavailable(
            "the granted model has no usable upstream_base", "upstream.invalid"
        )
    return base


def cluster_of_base(base: str) -> str | None:
    """The cluster id when an upstream base ends in this proxy's cluster path.

    A cluster's provider profile stores `…/c/<id>` as its endpoint (ADR 0065),
    so the path alone is enough to recognise it. Pruning the path is exact here:
    nothing else this proxy serves starts with `/c/`.
    """
    path = urlsplit(base).path.rstrip("/")
    if not path.startswith("/c/"):
        return None
    candidate = path[len("/c/"):]
    return candidate if _CLUSTER_SEGMENT.match(candidate) else None


def cluster_of_grant(entry: dict[str, Any], base: str) -> str | None:
    """The cluster a grant points at, or None for a plain upstream.

    The control API names the cluster in the route entry, which is the form this
    proxy prefers; the endpoint's `/c/<id>` path is the second form, so a proxy
    that is newer than its control API still dispatches in process instead of
    calling its own address over HTTP.
    """
    value = entry.get("cluster_id")
    if isinstance(value, str) and _CLUSTER_SEGMENT.match(value.strip()):
        return value.strip()
    return cluster_of_base(base)


def route_authorization(entry: dict[str, Any]) -> str | None:
    """The grant's own `Authorization` value, or None to keep the caller's.

    A value here belongs to the gateway that serves the model (an OmniRoute key,
    a shared local server): the sandbox gets the model without holding the key.
    """
    value = entry.get("authorization")
    return value if isinstance(value, str) and value else None


def requested_model(routes: dict[str, Any], body: Any) -> Any:
    """The model name a request asks for, else the sandbox's default."""
    if isinstance(body, dict):
        value = body.get("model")
        if isinstance(value, str) and value:
            return value
    return routes.get("default")


def choose_route(
    routes: dict[str, Any], body: Any
) -> tuple[dict[str, Any] | None, Any]:
    """Pick the granted model a request names, and the body to forward.

    Returns `(entry, new_body)`. `entry` is None when the sandbox has no grant
    for that name — the caller answers 404 rather than forwarding, because a
    model that is not granted must not be reachable by guessing its name. When
    the grant renames the model (`fast` is `qwen3:1.7b` on the node), `new_body`
    carries the upstream's own name; otherwise it is the body unchanged.
    """
    unchanged = body if isinstance(body, dict) else {}
    name = requested_model(routes, body)
    if not isinstance(name, str) or not name:
        return None, unchanged
    for entry in routes.get("models") or []:
        if not isinstance(entry, dict) or entry.get("model_name") != name:
            continue
        upstream_model = entry.get("upstream_model")
        if (
            isinstance(upstream_model, str)
            and upstream_model
            and upstream_model != name
            and isinstance(body, dict)
        ):
            renamed = dict(body)
            renamed["model"] = upstream_model
            return entry, renamed
        return entry, unchanged
    return None, unchanged


def model_list(routes: dict[str, Any]) -> dict[str, Any]:
    """The sandbox's granted models in the OpenAI list format.

    An agent asks for this list when it starts and builds its model picker from
    it, so the ids are the *granted* names — the ones an agent may ask for — not
    the upstream's internal names.
    """
    data: list[dict[str, Any]] = []
    for entry in routes.get("models") or []:
        if not isinstance(entry, dict):
            continue
        name = entry.get("model_name")
        if isinstance(name, str) and name:
            data.append({"id": name, "object": "model", "owned_by": "nestbox"})
    return {"object": "list", "data": data}


def not_granted_error(name: Any) -> dict[str, Any]:
    """The 404 body for a model this sandbox has no grant for."""
    label = name if isinstance(name, str) and name else "unknown"
    return {
        "error": {
            "type": "model_not_granted",
            "message": f"Model {label} is not granted to this sandbox.",
        }
    }


# -- reading the text out of a request -------------------------------------


# A slot is (holder, key) addressing one string in the parsed body, so a rewrite
# can be written back exactly where it came from. Nothing is rebuilt from a
# template: an unknown body shape simply yields no slots.
Slot = tuple[Any, Any]


def _content_slots(value: Any, holder: Any, key: Any, slots: list[Slot]) -> None:
    """Collect the text of a `content`/`parts` value: a string, or a block list."""
    if isinstance(value, str):
        slots.append((holder, key))
        return
    if not isinstance(value, list):
        return
    for part in value:
        if isinstance(part, dict) and isinstance(part.get("text"), str):
            slots.append((part, "text"))


def _response_input_slots(value: Any, holder: Any, key: Any, slots: list[Slot]) -> None:
    """Collect `/v1/responses` input: a string, or items that carry content."""
    if isinstance(value, str):
        slots.append((holder, key))
        return
    if not isinstance(value, list):
        return
    for index, item in enumerate(value):
        if isinstance(item, str):
            slots.append((value, index))
            continue
        if not isinstance(item, dict):
            continue
        if isinstance(item.get("text"), str):
            slots.append((item, "text"))
            continue
        if "content" in item:
            _content_slots(item["content"], item, "content", slots)


def text_slots(body: dict[str, Any]) -> list[Slot]:
    """Every string in a request body that a model would read as a prompt.

    Shapes covered: Anthropic `messages`/`system`, OpenAI chat `messages`, OpenAI
    responses `input`/`instructions`, legacy `prompt`, embeddings `input`, and
    Gemini `contents`. An unrecognised body has no slots.
    """
    slots: list[Slot] = []

    messages = body.get("messages")
    if isinstance(messages, list):
        for message in messages:
            if isinstance(message, dict) and "content" in message:
                _content_slots(message["content"], message, "content", slots)

    system = body.get("system")
    if isinstance(system, str):
        slots.append((body, "system"))
    elif isinstance(system, list):
        for block in system:
            if isinstance(block, dict) and isinstance(block.get("text"), str):
                slots.append((block, "text"))

    if "input" in body:
        _response_input_slots(body["input"], body, "input", slots)

    instructions = body.get("instructions")
    if isinstance(instructions, str):
        slots.append((body, "instructions"))

    prompt = body.get("prompt")
    if isinstance(prompt, str):
        slots.append((body, "prompt"))
    elif isinstance(prompt, list):
        for index, item in enumerate(prompt):
            if isinstance(item, str):
                slots.append((prompt, index))

    contents = body.get("contents")
    if isinstance(contents, list):
        for content in contents:
            if isinstance(content, dict) and "parts" in content:
                _content_slots(content["parts"], content, "parts", slots)

    return slots


def _dump(body: dict[str, Any]) -> bytes:
    return json.dumps(body, ensure_ascii=False, separators=(",", ":")).encode()


def _detector_of(answer: dict[str, Any]) -> str | None:
    """The first detector a finding names, or None when there is no finding."""
    findings = answer.get("findings")
    if not isinstance(findings, list):
        return None
    for finding in findings:
        if isinstance(finding, dict) and isinstance(finding.get("detector"), str):
            return finding["detector"]
    return None


# -- the control API -------------------------------------------------------


def _connection(base: str, timeout: float) -> HTTPConnection:
    parts = urlsplit(base)
    host = parts.hostname or ""
    port = parts.port
    if parts.scheme == "https":
        return HTTPSConnection(host, port, timeout=timeout)
    if parts.scheme != "http":
        raise ControlError(f"unsupported control API scheme: {parts.scheme}")
    return HTTPConnection(host, port, timeout=timeout)


def _control_call(
    config: Config, method: str, path: str, payload: dict[str, Any] | None = None
) -> dict[str, Any]:
    """One JSON call to the control API, or `ControlError`.

    The token is `NESTBOX_ACCOUNTING_TOKEN`, a node token for the *internal*
    endpoints — it is not a provider credential and never leaves this container
    except to the control API.
    """
    body = b"" if payload is None else json.dumps(payload).encode()
    headers: dict[str, str] = {}
    if body:
        headers["Content-Type"] = "application/json"
        headers["Content-Length"] = str(len(body))
    if config.accounting_token:
        headers["Authorization"] = f"Bearer {config.accounting_token}"
    base = urlsplit(config.control_api)
    target = (base.path.rstrip("/") or "") + path
    connection = None
    try:
        connection = _connection(config.control_api, config.control_timeout)
        connection.request(method, target, body=body or None, headers=headers)
        response = connection.getresponse()
        data = response.read()
        status = response.status
    except (OSError, ValueError) as exc:
        raise ControlError(f"{path} unreachable: {type(exc).__name__}") from None
    finally:
        if connection is not None:
            connection.close()
    if status // 100 != 2:
        raise ControlError(f"{path} answered {status}")
    if not data:
        # `204 No Content` is the honest answer for a row that was stored.
        return {}
    try:
        answer = json.loads(data)
    except ValueError:
        raise ControlError(f"{path} answered non-JSON") from None
    if not isinstance(answer, dict):
        raise ControlError(f"{path} answered a non-object")
    return answer


def control_post(
    config: Config, path: str, payload: dict[str, Any]
) -> dict[str, Any]:
    """One JSON POST to the control API, or `ControlError`."""
    return _control_call(config, "POST", path, payload)


def control_get(config: Config, path: str) -> dict[str, Any]:
    """One JSON GET from the control API, or `ControlError`."""
    return _control_call(config, "GET", path)


# -- the model grants of one sandbox ---------------------------------------

# Fetched per sandbox and kept for a few seconds: the router asks on every
# request, but a grant changes only when an operator edits one. Each entry is
# `(monotonic_fetch_time, routes_document)`.
_ROUTES: dict[str, tuple[float, dict[str, Any]]] = {}
_ROUTES_LOCK = threading.Lock()
ROUTES_TTL = 10.0


def routes_for(sandbox: str) -> dict[str, Any]:
    """The sandbox's granted models from the control API, cached for 10 s.

    A failure does not lose a working route: a cached answer is used even when it
    is old, because a short control API outage must not take every running agent
    down. With nothing cached the answer is an empty grant list, and every model
    request then gets the honest 404 from `not_granted_error`.

    The document carries upstream `Authorization` values, so neither it nor any
    field of it is ever logged.
    """
    now = time.monotonic()
    cached = _ROUTES.get(sandbox)
    if cached is not None and now - cached[0] < ROUTES_TTL:
        return cached[1]
    try:
        answer = control_get(CONFIG, MODELS_PATH + quote(sandbox, safe=""))
    except ControlError:
        if cached is not None:
            print(f"routes for {sandbox} unavailable, using cached", flush=True)
            return cached[1]
        return {"default": None, "models": []}
    models = answer.get("models")
    routes = {
        "default": answer.get("default"),
        "models": models if isinstance(models, list) else [],
    }
    with _ROUTES_LOCK:
        _ROUTES[sandbox] = (now, routes)
    return routes


def inspect_payload(config: Config, content: str, destination: str) -> dict[str, Any]:
    """The inspect request body: the text, never a whole request body."""
    return {
        "sandbox": config.sandbox,
        "direction": "outbound",
        "content": content,
        "destination": destination,
    }


def inspect_request(
    config: Config, body: bytes, destination: str
) -> Outcome:
    """Inspect one request body and say what may be forwarded.

    Raises `PrivacyBlocked` when the request must not go on, and
    `ControlError` only when `NESTBOX_PRIVACY_FAIL_CLOSED` is on — otherwise an
    unreachable control API is recorded as `not_inspected` and the request is
    forwarded, because a proxy that is down for inspection should not take the
    agent down with it unless an operator said that it should.
    """
    try:
        parsed = json.loads(body)
    except (ValueError, UnicodeDecodeError):
        return Outcome("not_inspectable", None, body)
    if not isinstance(parsed, dict):
        return Outcome("not_inspectable", None, body)

    slots = text_slots(parsed)
    if not slots:
        return Outcome("not_inspectable", None, body)

    texts = [holder[key] for holder, key in slots]
    joined = "\n".join(texts)

    try:
        answer = control_post(
            config, INSPECT_PATH, inspect_payload(config, joined, destination)
        )
    except ControlError:
        if config.privacy_fail_closed:
            raise
        return Outcome("not_inspected", None, body)

    if not answer.get("permitted", False):
        raise PrivacyBlocked(_detector_of(answer))

    detector = _detector_of(answer)
    action = str(answer.get("action") or "allowed")
    if action != "replaced":
        return Outcome("allowed" if action == "allowed" else action, detector, body)

    transformed = answer.get("transformed_content")
    if not isinstance(transformed, str):
        # `replaced` without a replacement is not a rewrite we can perform. Fail
        # closed on the *decision*: the control API asked for a change we cannot
        # carry out, and forwarding the original would ignore it.
        raise PrivacyBlocked(detector)

    if len(slots) == 1:
        holder, key = slots[0]
        holder[key] = transformed
        return Outcome("replaced", detector, _dump(parsed))

    # More than one text field: the combined answer cannot be put back into the
    # individual messages, so each one is inspected on its own with the same
    # call. A refusal on any single message blocks the whole request.
    for (holder, key), text in zip(slots, texts):
        try:
            one = control_post(
                config, INSPECT_PATH, inspect_payload(config, text, destination)
            )
        except ControlError:
            if config.privacy_fail_closed:
                raise
            return Outcome("not_inspected", None, body)
        if not one.get("permitted", False):
            raise PrivacyBlocked(_detector_of(one) or detector)
        detector = detector or _detector_of(one)
        replacement = one.get("transformed_content")
        if one.get("action") == "replaced" and isinstance(replacement, str):
            holder[key] = replacement
    return Outcome("replaced", detector, _dump(parsed))


# -- usage -----------------------------------------------------------------


def _as_int(value: Any) -> int | None:
    return value if isinstance(value, int) and not isinstance(value, bool) else None


def extract_usage(answer: Any) -> dict[str, int | None] | None:
    """Normalise a provider's counters into one shape.

    OpenAI `prompt_tokens`/`completion_tokens`/`prompt_tokens_details.cached_tokens`,
    Anthropic `input_tokens`/`output_tokens`/`cache_read_input_tokens`, and
    Gemini `promptTokenCount`/`candidatesTokenCount` all become
    `prompt_tokens`/`completion_tokens`/`cached_tokens`/`total_tokens`, so the
    accounting table does not need a column per provider.
    """
    if not isinstance(answer, dict):
        return None
    usage = answer.get("usage")
    if not isinstance(usage, dict):
        usage = answer.get("usageMetadata")
    if not isinstance(usage, dict):
        return None

    prompt = _as_int(usage.get("prompt_tokens"))
    completion = _as_int(usage.get("completion_tokens"))
    cached = None
    total = _as_int(usage.get("total_tokens"))

    if prompt is None and completion is None:
        prompt = _as_int(usage.get("input_tokens"))
        completion = _as_int(usage.get("output_tokens"))
        cached = _as_int(usage.get("cache_read_input_tokens"))
    else:
        details = usage.get("prompt_tokens_details")
        if isinstance(details, dict):
            cached = _as_int(details.get("cached_tokens"))

    if prompt is None and completion is None:
        prompt = _as_int(usage.get("promptTokenCount"))
        completion = _as_int(usage.get("candidatesTokenCount"))
        cached = _as_int(usage.get("cachedContentTokenCount"))
        total = _as_int(usage.get("totalTokenCount"))

    if total is None and prompt is not None and completion is not None:
        total = prompt + completion
    if prompt is None and completion is None:
        return None
    return {
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "cached_tokens": cached,
        "total_tokens": total,
    }


def model_of(answer: Any, request_body: Any) -> str | None:
    """The model the response names, else the one the request asked for."""
    if isinstance(answer, dict):
        for key in ("model", "modelVersion"):
            value = answer.get(key)
            if isinstance(value, str) and value:
                return value
    if isinstance(request_body, dict):
        value = request_body.get("model")
        if isinstance(value, str) and value:
            return value
    return None


def wants_stream(request_body: Any, path: str) -> bool:
    """Whether the client asked for an incremental answer."""
    if isinstance(request_body, dict) and request_body.get("stream") is True:
        return True
    # Gemini spells it in the path rather than in the body.
    return urlsplit(path).path.endswith(":streamGenerateContent")


def record_row(
    config: Config,
    *,
    provider: str,
    model: str | None,
    endpoint: str,
    status: int,
    latency_ms: int,
    usage: dict[str, int | None] | None,
    content_digest: str,
    privacy_action: str,
    privacy_detector: str | None,
) -> None:
    """Post one metadata row. A failure changes the log, never the answer."""
    row = {
        "sandbox": config.sandbox,
        "agent_instance": config.agent_instance,
        "provider": provider,
        "model": model,
        "direction": "outbound",
        "endpoint": endpoint,
        "status": status,
        "latency_ms": latency_ms,
        "usage": usage,
        "content_digest": content_digest,
        "privacy_action": privacy_action,
        "privacy_detector": privacy_detector,
    }
    try:
        answer = control_post(config, ACCOUNT_PATH, row)
    except ControlError as exc:
        # Metadata can be lost; the agent's answer cannot be. No content here.
        print(f"accounting row dropped: {exc}", flush=True)
        return
    # The ingest answer is the only place a sandbox *id* appears: the path names
    # the sandbox, the row names it too, but the live endpoint takes an id.
    remember_sandbox_id(config.sandbox, answer)


def digest_of(body: bytes) -> str:
    """The lowercase hex SHA-256 of the bytes that were forwarded."""
    return hashlib.sha256(body).hexdigest()


# -- model clusters -------------------------------------------------------

# The proxy's view of one model cluster (contract C7). The cluster id is
# appended, already checked against `_CLUSTER_SEGMENT`.
CLUSTERS_PATH = "/api/v1/internal/accounting/clusters/"
CLUSTER_TTL = 10.0
# How long a member that failed sits out before it gets its one trial.
UNHEALTHY_FOR = 30.0
# The member an answer came from: the documented header, and the older spelling
# the console help text and the first acceptance script read.
CLUSTER_MEMBER_HEADER = "x-nestbox-member"
CLUSTER_MEMBER_HEADER_LEGACY = "x-nestbox-cluster-member"
# A member answer that means "try the next one": nothing has been sent to the
# client yet, and these three say the member is not serving, not that the model
# refused. A 500 or a 4xx is the member's answer and goes straight back.
RETRY_STATUSES = frozenset({502, 503, 504})

_CLUSTER_SEGMENT = re.compile(r"^[A-Za-z0-9-]{1,64}$")

# `cluster_id -> (monotonic_fetch_time, view)`.
_CLUSTERS: dict[str, tuple[float, dict[str, Any]]] = {}
# `(cluster_id, install_id) -> monotonic time until which the member sits out`.
_UNHEALTHY: dict[tuple[str, str], float] = {}
# In-flight requests per install, and the round-robin counter per cluster.
_INFLIGHT: dict[str, int] = {}
_COUNTERS: dict[str, int] = {}
_CLUSTER_LOCK = threading.Lock()


def cluster_view(cluster_id: str) -> dict[str, Any] | None:
    """The cluster definition from the control API, cached for 10 s.

    A failed refresh returns the stale cached view if there is one, so a short
    control API outage does not stop a working agent; with nothing cached the
    answer is `None` and the caller answers `503 cluster.unavailable`.
    """
    now = time.monotonic()
    cached = _CLUSTERS.get(cluster_id)
    if cached is not None and now - cached[0] < CLUSTER_TTL:
        return cached[1]
    try:
        answer = control_get(CONFIG, CLUSTERS_PATH + quote(cluster_id, safe=""))
    except ControlError:
        if cached is not None:
            print(f"cluster {cluster_id} unavailable, using cached", flush=True)
            return cached[1]
        return None
    members = answer.get("members")
    view = {
        "id": cluster_id,
        "strategy": answer.get("strategy"),
        "model_key": answer.get("model_key"),
        "members": members if isinstance(members, list) else [],
    }
    with _CLUSTER_LOCK:
        _CLUSTERS[cluster_id] = (now, view)
    return view


def choose_member(
    view: dict[str, Any], inflight: dict[str, int], counters: dict[str, int]
) -> dict[str, Any] | None:
    """Pick one healthy member by the cluster's strategy, or `None`.

    `round_robin` walks the members expanded by weight with a counter per
    cluster; `least_loaded` takes the fewest in-flight requests (ties go to the
    first); `failover` takes the first healthy member in definition order.
    """
    healthy = [
        m
        for m in view.get("members") or []
        if isinstance(m, dict) and m.get("healthy") is True and m.get("endpoint")
    ]
    if not healthy:
        return None
    strategy = view.get("strategy")
    if strategy == "least_loaded":
        return min(healthy, key=lambda m: inflight.get(str(m.get("install_id")), 0))
    if strategy == "round_robin":
        expanded: list[dict[str, Any]] = []
        for member in healthy:
            weight = member.get("weight")
            count = weight if isinstance(weight, int) and weight > 0 else 1
            expanded.extend([member] * count)
        key = str(view.get("id"))
        index = counters.get(key, 0)
        counters[key] = index + 1
        return expanded[index % len(expanded)]
    return healthy[0]


def _usable_view(view: dict[str, Any], skip: set[str]) -> dict[str, Any]:
    """The view with sitting-out members and `skip` marked unhealthy.

    A member whose sit-out has passed is healthy again: its next pick is the one
    trial it gets, and no probe is needed to bring it back (ADR 0065 amendment).
    """
    now = time.monotonic()
    cluster_id = str(view.get("id"))
    members = []
    for member in view.get("members") or []:
        if not isinstance(member, dict):
            continue
        install = str(member.get("install_id"))
        down = _UNHEALTHY.get((cluster_id, install), 0.0) > now or install in skip
        members.append({**member, "healthy": member.get("healthy") is True and not down})
    return {**view, "members": members}


def _mark_down(cluster_id: str, install: str) -> None:
    """Make a member sit out `UNHEALTHY_FOR`. The caller holds `_CLUSTER_LOCK`."""
    _UNHEALTHY[(cluster_id, install)] = time.monotonic() + UNHEALTHY_FOR


def _mark_up(cluster_id: str, install: str) -> None:
    """Clear a member's sit-out: it answered. The caller holds `_CLUSTER_LOCK`."""
    _UNHEALTHY.pop((cluster_id, install), None)


def _take_trial(cluster_id: str, install: str) -> bool:
    """Consume the one trial of a member whose sit-out has passed.

    Re-arming the window here, before the attempt, is what makes it *one* trial:
    ten concurrent requests must not all hammer a member that is still dead,
    while a single answer clears the mark again (`_mark_up`). The caller holds
    `_CLUSTER_LOCK`.
    """
    key = (cluster_id, install)
    deadline = _UNHEALTHY.get(key)
    if deadline is None or deadline > time.monotonic():
        return False
    _UNHEALTHY[key] = time.monotonic() + UNHEALTHY_FOR
    return True


def _member_labels(view: dict[str, Any], attempted: list[str]) -> list[str]:
    """One label per member with the reason it did not answer.

    A 503 that says only "no healthy member" is a dead end for whoever reads it,
    so the sentence names each member and what the proxy knows about it. The
    caller holds `_CLUSTER_LOCK`, because a label reads the sit-out window.
    """
    now = time.monotonic()
    cluster_id = str(view.get("id"))
    labels: list[str] = []
    for member in view.get("members") or []:
        if not isinstance(member, dict):
            continue
        install = str(member.get("install_id"))
        node = member.get("node")
        name = node if isinstance(node, str) and node else install
        if install in attempted:
            reason = "did not answer"
        elif _UNHEALTHY.get((cluster_id, install), 0.0) > now:
            reason = "sits out"
        elif member.get("healthy") is not True:
            reason = "is unhealthy"
        else:
            reason = "was not tried"
        labels.append(f"{name} ({install}) {reason}")
    return labels


def _accounting_token_ok(header: str | None) -> bool:
    """Whether a caller presented this proxy's own node token.

    The token is `NESTBOX_ACCOUNTING_TOKEN`, the one the proxy itself presents to
    the control API. An unset token closes the path instead of opening it: a
    deployment that forgot the token must not publish every cluster.
    """
    expected = CONFIG.accounting_token
    if not expected or not header:
        return False
    scheme, _, value = header.partition(" ")
    if scheme.lower() != "bearer":
        return False
    return hmac.compare_digest(value.strip(), expected)


class _MarkedResponse:
    """An upstream response that also carries the answering member's header."""

    def __init__(self, response: Any, install_id: str) -> None:
        self._response = response
        self._install_id = install_id
        self.status = response.status

    def getheader(self, name: str, default: Any = None) -> Any:
        """Read one header of the wrapped response."""
        return self._response.getheader(name, default)

    def getheaders(self) -> list[tuple[str, str]]:
        """All headers of the wrapped response plus the member headers."""
        seen = {CLUSTER_MEMBER_HEADER, CLUSTER_MEMBER_HEADER_LEGACY}
        headers = [
            (k, v) for k, v in self._response.getheaders() if k.lower() not in seen
        ]
        headers.append((CLUSTER_MEMBER_HEADER, self._install_id))
        # The first acceptance script and the console help text read this name;
        # both are kept until a console release stops reading it.
        headers.append((CLUSTER_MEMBER_HEADER_LEGACY, self._install_id))
        return headers

    def read(self, *args: Any) -> bytes:
        """Read from the wrapped response."""
        return self._response.read(*args)


def cluster_live_ticker(
    config: Config, sandbox: str, body: Any, cluster_id: str
) -> LiveTicker | None:
    """Announce a cluster request in the live view, once per request.

    Same rule as every other path: without a sandbox id this proxy learned from
    an ingest answer there is nothing to attach the report to, so the request
    stays silent. The destination names the cluster; the answering member is in
    the answer and in the row, not in the caption the console shows.
    """
    if not config.live_events:
        return None
    sandbox_id = known_sandbox_id(sandbox)
    if sandbox_id is None:
        return None
    request_ref = uuid.uuid4().hex
    send_live(
        config,
        live_payload(
            request_ref,
            sandbox_id,
            started={
                "model": model_of(None, body),
                "host": f"cluster-{cluster_id}",
                "account_kind": "gateway",
                "user_text": user_text_of(body),
            },
        ),
    )
    return LiveTicker(config, sandbox_id, request_ref)


def serve_cluster(
    handler: "Handler",
    started: float,
    cluster_id: str,
    rest: str,
    body: bytes,
    parsed_body: Any,
    config: Config,
    sandbox: str,
) -> None:
    """Serve one request through a cluster, inside this process.

    Two callers reach this: `/c/<cluster_id>/…` (a caller holding the node
    token) and the sandbox router, when the grant it picked names a cluster. The
    second one used to be an HTTP request to this proxy's own address, which
    failed whenever the proxy could not resolve its own container name, wrote a
    second accounting row and lost the sandbox name on the way; now one request
    writes exactly one row naming sandbox, install and node (ADR 0065 amendment).

    Members are tried in strategy order, each once, until one answers. A member
    that refuses the connection sits out for `UNHEALTHY_FOR` and then gets one
    trial; a 502/503/504 sends the request on, a 500 or a 4xx does not. Nothing
    is retried once a byte has gone to the client.
    """
    dialect = dialect_of(rest)
    clean = urlsplit(rest).path
    view = cluster_view(cluster_id)
    if view is None:
        handler._send_json(
            503,
            {
                "error": {
                    "code": "cluster.unavailable",
                    "message": f"cluster {cluster_id} is unknown or its definition is unavailable",
                }
            },
        )
        return

    attempted: list[str] = []

    def row(
        status: int,
        usage: Any,
        model: Any,
        outcome_body: bytes,
        action: str,
        detector: str | None,
        install_id: str | None,
        node: str | None,
    ) -> None:
        payload = {
            "sandbox": sandbox,
            "agent_instance": config.agent_instance,
            "provider": dialect,
            "model": model,
            "direction": "outbound",
            "endpoint": clean,
            "status": status,
            "latency_ms": int((time.monotonic() - started) * 1000),
            "usage": usage,
            "content_digest": digest_of(outcome_body),
            "privacy_action": action,
            "privacy_detector": detector,
            "detail": {
                "cluster_id": cluster_id,
                "install_id": install_id,
                "node": node,
                "attempted": list(attempted),
            },
        }
        try:
            control_post(config, ACCOUNT_PATH, payload)
        except ControlError as exc:
            print(f"accounting row dropped: {exc}", flush=True)

    try:
        outcome = inspect_request(config, body, f"cluster-{cluster_id}")
    except PrivacyBlocked as exc:
        handler._send_json(
            403,
            {"error": {"code": "privacy.blocked",
                       "message": "the content was refused by the privacy policy",
                       "detector": exc.detector}},
        )
        row(403, None, None, body, "blocked", exc.detector, None, None)
        return
    except ControlError:
        handler._send_json(
            503,
            {"error": {"code": "privacy.unavailable",
                       "message": "content inspection is unavailable and fail-closed is on"}},
        )
        row(503, None, None, body, "not_inspected", None, None, None)
        return

    streaming = wants_stream(parsed_body, rest)
    live = cluster_live_ticker(config, sandbox, parsed_body, cluster_id)
    while True:
        with _CLUSTER_LOCK:
            member = choose_member(
                _usable_view(view, set(attempted)), _INFLIGHT, _COUNTERS
            )
            if member is None:
                break
            install_id = str(member.get("install_id"))
            _INFLIGHT[install_id] = _INFLIGHT.get(install_id, 0) + 1
            trial = _take_trial(cluster_id, install_id)
        attempted.append(install_id)
        raw_node = member.get("node")
        node = raw_node if isinstance(raw_node, str) and raw_node else None
        if trial:
            print(
                f"cluster {cluster_id}: trial of {node or install_id} after its sit-out",
                flush=True,
            )
        connection = None
        try:
            # 1. Connect. The short timeout belongs here and only here: a member
            # that does not take a TCP connection in five seconds is out, while
            # an answer that is slow to arrive may take the upstream timeout.
            try:
                base = urlsplit(str(member.get("endpoint") or ""))
                if base.scheme not in {"http", "https"} or not base.hostname:
                    raise ValueError("a member has no usable endpoint")
                cls = HTTPSConnection if base.scheme == "https" else HTTPConnection
                connection = cls(
                    base.hostname, base.port, timeout=config.cluster_connect_timeout
                )
                connection.connect()
            except (OSError, ValueError):
                if connection is not None:
                    connection.close()
                with _CLUSTER_LOCK:
                    _mark_down(cluster_id, install_id)
                continue
            if connection.sock is not None:
                connection.sock.settimeout(config.upstream_timeout)
            # 2. Send and read the status line. This is past the connect, so it
            # is not a connect error: a member that breaks off here may already
            # hold the request, and a retry could run the completion twice.
            try:
                connection.request(
                    handler.command,
                    upstream_target(str(member["endpoint"]), rest),
                    body=outcome.body if outcome.body else None,
                    headers=handler._upstream_headers(outcome.body),
                )
                response = connection.getresponse()
            except (OSError, ValueError):
                connection.close()
                with _CLUSTER_LOCK:
                    _mark_down(cluster_id, install_id)
                handler._send_json(
                    502,
                    {
                        "error": {
                            "code": "cluster.member_failed",
                            "message": f"the member {node or install_id} broke off the request",
                        }
                    },
                )
                row(502, None, None, outcome.body, outcome.action, outcome.detector,
                    install_id, node)
                if live is not None:
                    live.finish()
                return
            # 3. Nothing has gone to the client yet, so a "not serving" answer
            # may be retried on the next member. Every other status is relayed.
            if response.status in RETRY_STATUSES:
                response.close()
                connection.close()
                with _CLUSTER_LOCK:
                    _mark_down(cluster_id, install_id)
                continue
            with _CLUSTER_LOCK:
                _mark_up(cluster_id, install_id)
            # The member answered, so this request is one row even when the
            # client is gone: `_relay` can raise on a stream that breaks off, and
            # a missing row would make that request disappear from the account.
            status = response.status
            usage = None
            model = None
            try:
                status, usage, model = handler._relay(
                    _MarkedResponse(response, install_id), streaming, live
                )
            finally:
                connection.close()
                row(status, usage, model or model_of(None, parsed_body), outcome.body,
                    outcome.action, outcome.detector, install_id, node)
            return
        finally:
            with _CLUSTER_LOCK:
                _INFLIGHT[install_id] = max(0, _INFLIGHT.get(install_id, 1) - 1)

    if live is not None:
        live.finish()
    with _CLUSTER_LOCK:
        labels = _member_labels(view, attempted)
    if labels:
        message = f"no member of cluster {cluster_id} answered: " + ", ".join(labels)
    else:
        message = f"cluster {cluster_id} has no member to answer"
    handler._send_json(
        503,
        {"error": {"code": "cluster.no_healthy_member", "message": message}},
    )
    row(503, None, None, outcome.body, outcome.action, outcome.detector,
        attempted[-1] if attempted else None, None)


def handle_cluster(handler: "Handler", started: float) -> None:
    """Serve `/c/<cluster_id>/<rest>` for a caller holding the node token.

    The path is a cluster's published endpoint (ADR 0065), and it is not open: a
    grant is the whole permission (ADR 0057), so a caller has to prove it belongs
    to this appliance with `NESTBOX_ACCOUNTING_TOKEN`. A sandbox never needs
    this path — its router dispatch runs in process — so the token can stay a
    node secret and never reach an agent.
    """
    parts = urlsplit(handler.path)
    segments = parts.path.split("/")
    # ["", "c", "<id>", ...]
    if len(segments) < 3 or not _CLUSTER_SEGMENT.match(segments[2]):
        handler._send_json(
            404, {"error": {"code": "cluster.not_found", "message": "no such cluster path"}}
        )
        return
    if not _accounting_token_ok(handler.headers.get("authorization")):
        handler._send_json(
            403,
            {
                "error": {
                    "code": "cluster.forbidden",
                    "message": "the cluster path needs the accounting token",
                }
            },
        )
        return
    cluster_id = segments[2]
    rest = "/" + "/".join(segments[3:])
    if parts.query:
        rest += "?" + parts.query
    config = CONFIG
    sandbox = config.sandbox
    sandbox_header = handler.headers.get("x-nestbox-sandbox") or ""
    if _SANDBOX_SEGMENT.match(sandbox_header):
        sandbox = sandbox_header
        config = dataclasses.replace(config, sandbox=sandbox)

    try:
        body = handler._read_body()
    except ValueError as exc:
        handler._send_json(
            413, {"error": {"code": "request.too_large", "message": str(exc)}}
        )
        return
    try:
        parsed_body: Any = json.loads(body) if body else None
    except (ValueError, UnicodeDecodeError):
        parsed_body = None
    handler.path = rest
    serve_cluster(
        handler, started, cluster_id, rest, body, parsed_body, config, sandbox
    )


# -- live reports ----------------------------------------------------------
#
# The console shows a request while it is still running: what the agent asked,
# where it went, and the answer as it grows. The live endpoint takes a sandbox
# *id*, which this proxy learns from an ingest answer and keeps per name, because
# the path a request arrives on names only the sandbox. A sandbox whose id is not
# known yet is silent, so its first request never shows up live (AGENTS.md).

# Sandbox name -> the id the control API answered with.
_SANDBOX_IDS: dict[str, str] = {}
_SANDBOX_IDS_LOCK = threading.Lock()


def remember_sandbox_id(name: str, answer: dict[str, Any]) -> None:
    """Keep the sandbox id an ingest answer names, so later requests are live.

    An answer without `sandbox_id` (or with something that is not a non-empty
    string) changes nothing: a wrong id must never be reported.
    """
    value = answer.get("sandbox_id")
    if name and isinstance(value, str) and value:
        with _SANDBOX_IDS_LOCK:
            _SANDBOX_IDS[name] = value


def known_sandbox_id(name: str) -> str | None:
    """The sandbox id learned for a name, or None when no ingest answer had one."""
    with _SANDBOX_IDS_LOCK:
        return _SANDBOX_IDS.get(name)


def _text_of_content(value: Any) -> str:
    """The text of a message content value: a string, or a list of text blocks."""
    if isinstance(value, str):
        return value
    if not isinstance(value, list):
        return ""
    parts: list[str] = []
    for part in value:
        if isinstance(part, dict) and isinstance(part.get("text"), str):
            parts.append(part["text"])
    return "\n".join(parts)


def user_text_of(body: Any) -> str:
    """The last thing the user said, at most `LIVE_USER_MAX` characters.

    Only the live view's caption needs it. Shapes covered: Anthropic and OpenAI
    chat `messages` with `role: user`, OpenAI responses `input` items, a legacy
    `prompt`, and Gemini `contents`. An unrecognised body yields an empty string
    rather than a guess; the control API masks whatever is sent either way.
    """
    if not isinstance(body, dict):
        return ""
    found = ""
    messages = body.get("messages")
    if isinstance(messages, list):
        for message in reversed(messages):
            if isinstance(message, dict) and message.get("role") == "user":
                text = _text_of_content(message.get("content"))
                if text:
                    found = text
                    break
    if not found:
        items = body.get("input")
        if isinstance(items, str):
            found = items
        elif isinstance(items, list):
            for item in reversed(items):
                if isinstance(item, str):
                    found = item
                    break
                if isinstance(item, dict) and item.get("role") == "user":
                    text = _text_of_content(item.get("content"))
                    if text:
                        found = text
                        break
    if not found:
        prompt = body.get("prompt")
        if isinstance(prompt, str):
            found = prompt
    if not found:
        contents = body.get("contents")
        if isinstance(contents, list):
            for content in reversed(contents):
                if not isinstance(content, dict):
                    continue
                if content.get("role") not in (None, "user"):
                    continue
                text = _text_of_content(content.get("parts"))
                if text:
                    found = text
                    break
    return found[:LIVE_USER_MAX]


def account_kind_of(router: bool, path_upstream: str | None) -> str:
    """How the upstream is paid for, as far as this proxy can tell.

    `gateway` for the router and for an explicit `/u/<host>` upstream: there the
    appliance named the upstream and the credential. `subscription` for the plain
    `/s/<sandbox>/…` form, where the agent brings its own login. This proxy
    cannot see further than the shape of the path, so the label is a heuristic
    and is documented as one.
    """
    return "gateway" if router or path_upstream else "subscription"


def _first_int(value: Any, *keys: str) -> int | None:
    """The first integer among `value[key]`, or None when none is one."""
    for key in keys:
        found = _as_int(value.get(key))
        if found is not None:
            return found
    return None


def stream_event_parts(event: Any) -> tuple[str, int | None, int | None]:
    """The text and the (input, output) counters one SSE event adds.

    Anthropic says `delta.text` and puts the counters on `message.usage` (start)
    or `usage` (a later `message_delta`); OpenAI says `choices[0].delta.content`
    and puts them on the final `usage` object; Gemini says
    `candidates[0].content.parts[*].text`. An event that carries none of these
    adds nothing, which is the common case for a heartbeat or a `[DONE]`.
    """
    if not isinstance(event, dict):
        return "", None, None
    text = ""
    delta = event.get("delta")
    if isinstance(delta, dict) and isinstance(delta.get("text"), str):
        text = delta["text"]
    if not text:
        choices = event.get("choices")
        if isinstance(choices, list) and choices and isinstance(choices[0], dict):
            choice = choices[0]
            choice_delta = choice.get("delta")
            if isinstance(choice_delta, dict) and isinstance(
                choice_delta.get("content"), str
            ):
                text = choice_delta["content"]
    if not text:
        candidates = event.get("candidates")
        if (
            isinstance(candidates, list)
            and candidates
            and isinstance(candidates[0], dict)
        ):
            content = candidates[0].get("content")
            if isinstance(content, dict) and isinstance(content.get("parts"), list):
                pieces = [
                    part["text"]
                    for part in content["parts"]
                    if isinstance(part, dict) and isinstance(part.get("text"), str)
                ]
                text = "".join(pieces)

    usages: list[dict[str, Any]] = []
    for candidate in (event.get("usage"), event.get("usageMetadata")):
        if isinstance(candidate, dict):
            usages.append(candidate)
    message = event.get("message")
    if isinstance(message, dict) and isinstance(message.get("usage"), dict):
        usages.append(message["usage"])
    input_tokens: int | None = None
    output_tokens: int | None = None
    for usage in usages:
        input_tokens = input_tokens or _first_int(
            usage, "input_tokens", "prompt_tokens", "promptTokenCount"
        )
        output_tokens = output_tokens or _first_int(
            usage, "output_tokens", "completion_tokens", "candidatesTokenCount"
        )
    return text, input_tokens, output_tokens


def answer_text_of(answer: Any) -> str:
    """The text of a complete answer, at most `LIVE_TEXT_MAX` characters.

    A whole (non-streamed) answer is reported once, as the single `done` event:
    there is nothing to watch grow, but the live view still gets the request and
    its result.
    """
    text = ""
    if isinstance(answer, dict):
        content = answer.get("content")
        if isinstance(content, list):
            text = _text_of_content(content)
        if not text:
            choices = answer.get("choices")
            if isinstance(choices, list) and choices and isinstance(choices[0], dict):
                message = choices[0].get("message")
                if isinstance(message, dict):
                    text = _text_of_content(message.get("content"))
        if not text:
            candidates = answer.get("candidates")
            if (
                isinstance(candidates, list)
                and candidates
                and isinstance(candidates[0], dict)
            ):
                inner = candidates[0].get("content")
                if isinstance(inner, dict):
                    text = _text_of_content(inner.get("parts"))
    return text[:LIVE_TEXT_MAX]


def live_payload(
    request_ref: str,
    sandbox_id: str,
    *,
    text_so_far: str = "",
    input_tokens: int | None = None,
    output_tokens: int | None = None,
    done: bool = False,
    started: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """One report in the shape `POST /api/v1/internal/chats/live` takes."""
    payload: dict[str, Any] = {
        "request_ref": request_ref,
        "sandbox_id": sandbox_id,
        "text_so_far": text_so_far,
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "done": done,
    }
    if started is not None:
        payload["started"] = started
    return payload


def send_live(config: Config, payload: dict[str, Any]) -> None:
    """Report one live event, never on the request's own time.

    The post runs in a daemon thread with a one-second timeout. A control API that
    is slow, down or refusing must not add latency to the answer being relayed,
    and must never raise into the request; a failure prints one line naming the
    path and the status, never the text.
    """
    if not config.live_events:
        return
    live_config = dataclasses.replace(config, control_timeout=LIVE_TIMEOUT)
    # Bound now, not inside the thread: a test (or a future caller) that swaps
    # the client must not change a report that was already decided.
    post = control_post

    def report() -> None:
        try:
            post(live_config, LIVE_PATH, payload)
        except ControlError as exc:
            print(f"live report dropped: {exc}", flush=True)

    threading.Thread(target=report, daemon=True).start()


class LiveTicker:
    """The answer text of one request, reported while it arrives.

    A stream is relayed byte for byte; this class only reads a copy of the same
    chunks, so a parse that finds nothing changes nothing for the client. It
    reports at most one delta per `LIVE_GAP` and exactly one `done`. The first
    chunk always reports, because a stream that carries its whole answer in one
    event would otherwise leave the live view with only the end.
    """

    def __init__(self, config: Config, sandbox_id: str, request_ref: str) -> None:
        self.config = config
        self.sandbox_id = sandbox_id
        self.request_ref = request_ref
        self.text = ""
        self.input_tokens: int | None = None
        self.output_tokens: int | None = None
        self._buffer = ""
        # Zero, not `monotonic()`: the first report is never held back.
        self._last = 0.0
        self._sent_text = ""
        self._finished = False

    def feed(self, chunk: bytes) -> None:
        """Read one relayed chunk as SSE text and report a delta when due."""
        try:
            text = chunk.decode("utf-8", "replace")
        except AttributeError:
            return
        self._buffer += text
        lines = self._buffer.split("\n")
        # The last element is an unfinished line; keep it for the next chunk.
        self._buffer = lines.pop()
        for line in lines:
            self._event(line)
        self._flush(done=False)

    def _event(self, line: str) -> None:
        """Absorb one SSE line, if it is a `data:` line carrying a JSON event."""
        line = line.strip()
        if not line.startswith("data:"):
            return
        data = line[len("data:") :].strip()
        if not data or data == "[DONE]":
            return
        try:
            event = json.loads(data)
        except ValueError:
            return
        text, input_tokens, output_tokens = stream_event_parts(event)
        if text:
            self.text = (self.text + text)[:LIVE_TEXT_MAX]
        if input_tokens is not None:
            self.input_tokens = input_tokens
        if output_tokens is not None:
            self.output_tokens = output_tokens

    def _flush(self, done: bool) -> None:
        """Send a report now if it is due (`done` always is)."""
        now = time.monotonic()
        if not done and (
            not self.text
            or now - self._last < LIVE_GAP
            or self.text == self._sent_text
        ):
            # A delta without text says nothing, and one report per gap is
            # enough: a fast answer must not become one report per chunk.
            return
        self._last = now
        self._sent_text = self.text
        send_live(
            self.config,
            live_payload(
                self.request_ref,
                self.sandbox_id,
                text_so_far=self.text,
                input_tokens=self.input_tokens,
                output_tokens=self.output_tokens,
                done=done,
            ),
        )

    def finish(self, answer: Any = None) -> None:
        """Send the one `done` report; a whole answer supplies its own text.

        Called once per request, from the relay's `finally`, so a client that
        hangs up mid-stream still ends its live entry instead of leaving it
        "running" forever.
        """
        if self._finished:
            return
        self._finished = True
        if answer is not None:
            text = answer_text_of(answer)
            if text:
                self.text = text
            usage = extract_usage(answer)
            if isinstance(usage, dict):
                if usage.get("prompt_tokens") is not None:
                    self.input_tokens = usage["prompt_tokens"]
                if usage.get("completion_tokens") is not None:
                    self.output_tokens = usage["completion_tokens"]
        self._flush(done=True)


# -- the HTTP surface ------------------------------------------------------


class Handler(BaseHTTPRequestHandler):
    """One request in, one request out, one row written."""

    protocol_version = "HTTP/1.1"
    server_version = "nestbox-accounting-proxy/0.1"
    # Set as soon as a status line is on the wire, so the last line of defence
    # knows whether a `500` can still be sent without corrupting the framing.
    _responded = False
    # The status this request already put on the wire, so the accounting row
    # still names it when the client breaks off mid-stream.
    _relayed_status: int | None = None

    def log_message(self, format: str, *args: Any) -> None:  # noqa: A002 - stdlib
        # Path, status, duration. Never headers, never bodies.
        print(f"{self.address_string()} {format % args}", flush=True)

    # -- small helpers --------------------------------------------------

    def _send_json(self, status: int, payload: dict[str, Any]) -> None:
        body = json.dumps(payload).encode()
        self.send_response(status)
        self._responded = True
        self._relayed_status = status
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def _read_body(self) -> bytes:
        try:
            length = int(self.headers.get("content-length") or 0)
        except ValueError:
            return b""
        if length <= 0:
            return b""
        if length > MAX_REQUEST_BYTES:
            raise ValueError(f"body exceeds {MAX_REQUEST_BYTES} bytes")
        return self.rfile.read(length)

    # -- the pipeline ---------------------------------------------------

    def do_GET(self) -> None:  # noqa: N802 - stdlib naming
        self._handle()

    def do_POST(self) -> None:  # noqa: N802 - stdlib naming
        self._handle()

    def do_PUT(self) -> None:  # noqa: N802 - stdlib naming
        self._handle()

    def do_PATCH(self) -> None:  # noqa: N802 - stdlib naming
        self._handle()

    def do_DELETE(self) -> None:  # noqa: N802 - stdlib naming
        self._handle()

    def do_HEAD(self) -> None:  # noqa: N802 - stdlib naming
        self._handle()

    def do_OPTIONS(self) -> None:  # noqa: N802 - stdlib naming
        self._handle()

    def _handle(self) -> None:
        """Run the pipeline. A bug is a `500`, never a dropped connection."""
        self._responded = False
        self._relayed_status = None
        try:
            self._pipeline()
        except Exception as exc:  # noqa: BLE001 - last line of defence
            # Type and message only: an exception message here can name a JSON
            # field, never a prompt, and the body is not in this line.
            print(f"{self.path} failed: {type(exc).__name__}: {exc}", flush=True)
            if self._responded:
                self.close_connection = True
                return
            self._send_json(
                500,
                {"error": {"code": "proxy.failed", "message": "internal error"}},
            )

    def _pipeline(self) -> None:
        started = time.monotonic()
        config = CONFIG
        clean = urlsplit(self.path).path

        if clean == "/healthz":
            self._send_json(200, {"status": "ok", "service": "accounting-proxy"})
            return

        # Identity travels in the path, not in a header: the egress proxy that
        # sits between a sandbox and this service drops `X-Nestbox-*` headers, so
        # a header-borne identity would arrive empty. `/s/<sandbox>/…` names the
        # sandbox; an optional `/u/<scheme>/<host[:port]>/…` right after it names
        # the upstream (the gateway an agent is configured for). Both are
        # stripped before the request is forwarded.
        path_upstream: str | None = None
        router = False
        identity = split_identity(self.path)
        if identity is not None:
            sandbox_name, path_upstream, rest, router = identity
            config = dataclasses.replace(config, sandbox=sandbox_name)
            self.path = rest
            clean = urlsplit(self.path).path

        # `/c/<cluster_id>/…`: a model cluster's published endpoint, for a caller
        # holding the node token; a healthy member answers.
        if identity is None and clean.startswith("/c/"):
            handle_cluster(self, started)
            return

        try:
            body = self._read_body()
        except ValueError as exc:
            self._send_json(
                413, {"error": {"code": "request.too_large", "message": str(exc)}}
            )
            return

        try:
            parsed_body: Any = json.loads(body) if body else None
        except (ValueError, UnicodeDecodeError):
            parsed_body = None

        dialect = dialect_of(self.path)
        authorization: str | None = None
        if router:
            # `/s/<sandbox>/r/…`: the grant named in the body decides the
            # upstream and the credential, not the path family or the headers.
            routes = routes_for(config.sandbox)
            if self.command == "GET" and urlsplit(self.path).path == ROUTER_MODELS:
                self._send_json(200, model_list(routes))
                return
            entry, routed_body = choose_route(routes, parsed_body)
            if entry is None:
                name = requested_model(routes, parsed_body)
                self._send_json(404, not_granted_error(name))
                return
            try:
                base = route_base(entry)
            except UpstreamUnavailable as exc:
                self._send_json(
                    400, {"error": {"code": exc.code, "message": str(exc)}}
                )
                return
            authorization = route_authorization(entry)
            if routed_body is not parsed_body and routed_body:
                # A grant may rename the model (`fast` is `qwen3:1.7b` on the
                # node). The rewrite happens before inspection so the bytes that
                # are inspected are the bytes that are forwarded.
                body = _dump(routed_body)
            parsed_body = routed_body
            cluster_id = cluster_of_grant(entry, base)
            if cluster_id is not None:
                # A granted model that is a cluster is served right here: no
                # HTTP call to this proxy's own address, one accounting row
                # naming the sandbox, and no container name to resolve.
                serve_cluster(
                    self, started, cluster_id, self.path, body, parsed_body,
                    config, config.sandbox,
                )
                return
        else:
            try:
                base = upstream_for(
                    config, self.path, self.headers.get(UPSTREAM_HEADER) or path_upstream
                )
            except UpstreamUnavailable as exc:
                self._send_json(
                    502 if exc.code == "upstream.unconfigured" else 400,
                    {"error": {"code": exc.code, "message": str(exc)}},
                )
                return

        destination = urlsplit(base).hostname or base

        # 1. Inspection, before anything leaves this process.
        try:
            outcome = inspect_request(config, body, destination)
        except PrivacyBlocked as exc:
            answer = {
                "error": {
                    "code": "privacy.blocked",
                    "message": "the content was refused by the privacy policy",
                    "detector": exc.detector,
                }
            }
            self._send_json(403, answer)
            record_row(
                config,
                provider=dialect,
                model=None,  # nothing was forwarded, so no model was used
                endpoint=clean,
                status=403,
                latency_ms=int((time.monotonic() - started) * 1000),
                usage=None,
                content_digest=digest_of(body),
                privacy_action="blocked",
                privacy_detector=exc.detector,
            )
            return
        except ControlError:
            self._send_json(
                503,
                {
                    "error": {
                        "code": "privacy.unavailable",
                        "message": "content inspection is unavailable and fail-closed is on",
                    }
                },
            )
            record_row(
                config,
                provider=dialect,
                model=None,
                endpoint=clean,
                status=503,
                latency_ms=int((time.monotonic() - started) * 1000),
                usage=None,
                content_digest=digest_of(body),
                privacy_action="not_inspected",
                privacy_detector=None,
            )
            return

        # 2. Forwarding, with the inspect verdict applied to the body.
        streaming = wants_stream(parsed_body, self.path)
        live = self._live_ticker(
            config, parsed_body, router, path_upstream, destination
        )
        status: int | None = None
        usage: dict[str, int | None] | None = None
        model: str | None = None
        try:
            status, usage, model = self._forward(
                base, outcome.body, streaming, authorization, live
            )
        finally:
            latency_ms = int((time.monotonic() - started) * 1000)

            # 3. Accounting, after the client has its answer. In a `finally`,
            # because a stream that breaks off halfway still made a request:
            # `status` is what `_relay` sent before the pipe failed.
            record_row(
                config,
                provider=dialect,
                model=model or model_of(None, parsed_body),
                endpoint=clean,
                status=status if status is not None else (self._relayed_status or 499),
                latency_ms=latency_ms,
                usage=usage,
                content_digest=digest_of(outcome.body),
                privacy_action=outcome.action,
                privacy_detector=outcome.detector,
            )

    def _live_ticker(
        self,
        config: Config,
        body: Any,
        router: bool,
        path_upstream: str | None,
        destination: str,
    ) -> LiveTicker | None:
        """Announce a live request and return the ticker that will finish it.

        The live endpoint identifies a sandbox by id only, and this proxy knows
        the id only from an earlier ingest answer for the same name. Without one
        the request is simply not live; the accounting row is unaffected.
        """
        if not config.live_events:
            return None
        sandbox_id = known_sandbox_id(config.sandbox)
        if sandbox_id is None:
            return None
        request_ref = uuid.uuid4().hex
        started = {
            "model": model_of(None, body),
            "host": destination,
            "account_kind": account_kind_of(router, path_upstream),
            "user_text": user_text_of(body),
        }
        send_live(config, live_payload(request_ref, sandbox_id, started=started))
        return LiveTicker(config, sandbox_id, request_ref)

    def _upstream_headers(
        self, body: bytes, authorization: str | None = None
    ) -> dict[str, str]:
        """The client's headers, minus what belongs to this hop.

        `Authorization` and `x-api-key` are copied as they arrived, because this
        service has no credential of its own to substitute. The one exception is
        a granted model that carries its own `Authorization` (`authorization`):
        then that value replaces the caller's, since the grant is what the
        upstream accepts and the sandbox is not supposed to hold it.
        """
        headers: dict[str, str] = {}
        for name, value in self.headers.items():
            lower = name.lower()
            if lower in REQUEST_DROP:
                continue
            if authorization is not None and lower == "authorization":
                continue
            headers[name] = value
        if authorization is not None:
            headers["Authorization"] = authorization
        headers["Content-Length"] = str(len(body))
        return headers

    def _forward(
        self,
        base: str,
        body: bytes,
        streaming: bool,
        authorization: str | None = None,
        live: LiveTicker | None = None,
    ) -> tuple[int, dict[str, int | None] | None, str | None]:
        """Send the request on, relay the answer, return (status, usage, model)."""
        config = CONFIG
        parts = urlsplit(base)
        path = urlsplit(self.path)
        rest = path.path + (f"?{path.query}" if path.query else "")
        target = upstream_target(base, rest)

        connection = None
        try:
            if parts.scheme == "https":
                connection = HTTPSConnection(
                    parts.hostname, parts.port, timeout=config.upstream_timeout
                )
            else:
                connection = HTTPConnection(
                    parts.hostname, parts.port, timeout=config.upstream_timeout
                )
            connection.request(
                self.command,
                target,
                body=body if body else None,
                headers=self._upstream_headers(body, authorization),
            )
            response = connection.getresponse()
        except (OSError, ValueError):
            if connection is not None:
                connection.close()
            self._send_json(
                502,
                {
                    "error": {
                        "code": "upstream.unreachable",
                        "message": "the upstream did not answer",
                    }
                },
            )
            return 502, None, None

        try:
            return self._relay(response, streaming, live)
        finally:
            connection.close()

    def _relay(
        self, response: Any, streaming: bool, live: LiveTicker | None = None
    ) -> tuple[int, dict[str, int | None] | None, str | None]:
        content_type = (response.getheader("content-type") or "").lower()
        is_stream = streaming or "text/event-stream" in content_type
        length_header = response.getheader("content-length")

        self.send_response(response.status)
        self._responded = True
        self._relayed_status = response.status
        for name, value in response.getheaders():
            if name.lower() in RESPONSE_DROP:
                continue
            self.send_header(name, value)

        if is_stream:
            # No length is known: the connection itself delimits the body, and
            # it must close so the client sees the end.
            self.send_header("Connection", "close")
            self.close_connection = True
            self.end_headers()
            try:
                while True:
                    chunk = response.read(CHUNK)
                    if not chunk:
                        break
                    if live is not None:
                        # A copy of the same bytes: what the client gets is
                        # unchanged, whatever the parse finds.
                        live.feed(chunk)
                    self.wfile.write(chunk)
                    self.wfile.flush()
            finally:
                if live is not None:
                    live.finish()
            return response.status, None, None

        if length_header is not None:
            data = response.read()
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(data)
        else:
            # Upstream sent a close-delimited body; relay it the same way.
            self.send_header("Connection", "close")
            self.close_connection = True
            self.end_headers()
            try:
                while True:
                    chunk = response.read(CHUNK)
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    self.wfile.flush()
            finally:
                if live is not None:
                    live.finish()
            return response.status, None, None

        usage: dict[str, int | None] | None = None
        model: str | None = None
        try:
            answer = json.loads(data) if data else None
        except (ValueError, UnicodeDecodeError):
            answer = None
        if isinstance(answer, dict):
            usage = extract_usage(answer)
            model = model_of(answer, None)
        if live is not None:
            live.finish(answer if isinstance(answer, dict) else None)
        return response.status, usage, model


def main() -> None:
    if not CONFIG.accounting_token:
        print(
            "NESTBOX_ACCOUNTING_TOKEN is unset: no inspection and no accounting "
            "will succeed",
            flush=True,
        )
    if CONFIG.privacy_fail_closed:
        print("privacy fail-closed is ON: an unreachable control API answers 503", flush=True)
    ThreadingHTTPServer(("0.0.0.0", CONFIG.port), Handler).serve_forever()


if __name__ == "__main__":
    main()
