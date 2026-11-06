"""Tests for the Nestbox accounting proxy.

Run with `python3 -m unittest -v` in this folder, or
`python3 -m unittest discover -s services/accounting-proxy -p 'test_*.py'` from
the repository root.

Three real servers are started on ephemeral ports: two stand in for the model
providers, one stands in for the control API, and the proxy under test sits
between them. Nothing is mocked inside the proxy, so what is exercised is the
process that ships.

Accounting rows are posted *after* the client has its answer (that is the
design), so a row can still be in flight when the next test starts. Every test
therefore names its own row — by model, endpoint, or privacy action — instead of
assuming the first row it sees is its own.
"""
from __future__ import annotations

import hashlib
import http.client
import json
import socket
import struct
import threading
import time
import unittest
from dataclasses import replace
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest import mock

import server as proxy

ACCOUNTING_TOKEN = "node-token"
SANDBOX = "sbx-0001"
AGENT = "agent-0001"


class _Quiet(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format: str, *args: object) -> None:  # noqa: A002
        pass


def _parsed(body: bytes) -> dict:
    try:
        value = json.loads(body) if body else {}
    except (ValueError, UnicodeDecodeError):
        return {}
    return value if isinstance(value, dict) else {}


class UpstreamHandler(_Quiet):
    """A provider stand-in: records what arrived, answers per path.

    The response names the model the request asked for, so a test can identify
    its own accounting row by model.
    """

    def do_POST(self) -> None:  # noqa: N802 - stdlib naming
        length = int(self.headers.get("content-length") or 0)
        body = self.rfile.read(length) if length else b""
        self.server.requests.append(  # type: ignore[attr-defined]
            {
                "method": self.command,
                "path": self.path,
                "headers": {name.lower(): value for name, value in self.headers.items()},
                "body": body,
            }
        )
        request = _parsed(body)
        model = request.get("model") if isinstance(request.get("model"), str) else "stub-model"
        path = self.path.split("?")[0]
        if path == "/v1/messages":
            self._json(
                {
                    "id": "msg_1",
                    "model": model,
                    "content": [{"type": "text", "text": "hi"}],
                    "usage": {
                        "input_tokens": 5,
                        "output_tokens": 9,
                        "cache_read_input_tokens": 2,
                    },
                }
            )
            return
        if path == "/v1/chat/completions":
            if request.get("stream") is True:
                if model == "gpt-slow-stream":
                    self._stream(slow=True)
                else:
                    self._stream()
                return
            self._json(
                {
                    "id": "chatcmpl-1",
                    "model": model,
                    "choices": [
                        {"index": 0, "message": {"role": "assistant", "content": "hi"}}
                    ],
                    "usage": {
                        "prompt_tokens": 11,
                        "completion_tokens": 7,
                        "total_tokens": 18,
                        "prompt_tokens_details": {"cached_tokens": 3},
                    },
                }
            )
            return
        self._json({"model": model, "ok": True})

    def _json(self, payload: dict) -> None:
        body = json.dumps(payload).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _stream(self, slow: bool = False) -> None:
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        events = (
            (b'data: {"chunk":%d}\n\n' % index for index in range(40))
            if slow
            else (b'data: {"chunk":1}\n\n', b'data: {"chunk":2}\n\n')
        )
        for event in events:
            self.wfile.write(event)
            self.wfile.flush()
            if slow:
                time.sleep(0.02)
        self.close_connection = True


class ControlHandler(_Quiet):
    """The control API stand-in: records calls, answers inspect from the text."""

    def do_GET(self) -> None:  # noqa: N802 - stdlib naming
        self.server.calls.append(  # type: ignore[attr-defined]
            {
                "path": self.path,
                "authorization": self.headers.get("authorization"),
                "payload": {},
            }
        )
        if self.path.startswith("/api/v1/internal/accounting/models/"):
            answer = self.server.models  # type: ignore[attr-defined]
            if answer is None:
                self._status(500)
                return
            self._json(answer)
            return
        self._status(404)

    def do_POST(self) -> None:  # noqa: N802 - stdlib naming
        length = int(self.headers.get("content-length") or 0)
        raw = self.rfile.read(length) if length else b""
        payload = json.loads(raw) if raw else {}
        self.server.calls.append(  # type: ignore[attr-defined]
            {
                "path": self.path,
                "authorization": self.headers.get("authorization"),
                "payload": payload,
            }
        )
        if self.path == "/api/v1/internal/privacy/inspect":
            status = self.server.inspect_status  # type: ignore[attr-defined]
            if status != 200:
                self._status(status)
                return
            decide = self.server.inspect  # type: ignore[attr-defined]
            self._json(decide(payload.get("content", "")))
            return
        self._status(204)

    def _json(self, payload: dict) -> None:
        body = json.dumps(payload).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def _status(self, status: int) -> None:
        self.send_response(status)
        self.send_header("Content-Length", "0")
        self.end_headers()


class Stub:
    """One stub server on an ephemeral port, with what it saw."""

    def __init__(self, handler: type[BaseHTTPRequestHandler]) -> None:
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
        self.server.daemon_threads = True
        self.server.requests = []  # type: ignore[attr-defined]
        self.server.calls = []  # type: ignore[attr-defined]
        self.server.models = None  # type: ignore[attr-defined]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    @property
    def base(self) -> str:
        host, port = self.server.server_address[0], self.server.server_address[1]
        return f"http://{host}:{port}"

    @property
    def requests(self) -> list[dict]:
        return self.server.requests  # type: ignore[attr-defined]

    @property
    def calls(self) -> list[dict]:
        return self.server.calls  # type: ignore[attr-defined]

    def stop(self) -> None:
        self.server.shutdown()
        self.server.server_close()


class ProxyTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.anthropic = Stub(UpstreamHandler)
        cls.openai = Stub(UpstreamHandler)
        cls.default = Stub(UpstreamHandler)
        cls.control = Stub(ControlHandler)
        cls.control.server.inspect_status = 200  # type: ignore[attr-defined]
        cls.control.server.inspect = inspect_decision  # type: ignore[attr-defined]

        cls.saved = proxy.CONFIG
        proxy.CONFIG = cls.config()
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), proxy.Handler)
        cls.server.daemon_threads = True
        cls.port = cls.server.server_address[1]
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def config(cls) -> proxy.Config:
        return proxy.Config(
            anthropic_upstream=cls.anthropic.base,
            openai_upstream=cls.openai.base,
            default_upstream=cls.default.base,
            control_api=cls.control.base,
            accounting_token=ACCOUNTING_TOKEN,
            sandbox=SANDBOX,
            agent_instance=AGENT,
            privacy_fail_closed=False,
            port=0,
            upstream_timeout=10.0,
            control_timeout=5.0,
        )

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()
        proxy.CONFIG = cls.saved
        cls.anthropic.stop()
        cls.openai.stop()
        cls.default.stop()
        cls.control.stop()

    def setUp(self) -> None:
        for stub in (self.anthropic, self.openai, self.default):
            stub.requests.clear()
        self.control.calls.clear()
        self.control.server.inspect_status = 200  # type: ignore[attr-defined]
        proxy.CONFIG = self.config()

    # -- helpers ------------------------------------------------------------

    def post(
        self,
        path: str,
        payload: object,
        headers: dict[str, str] | None = None,
        raw: bytes | None = None,
    ) -> tuple[int, dict[str, str], bytes]:
        body = raw if raw is not None else json.dumps(payload).encode()
        sent = {"Content-Type": "application/json"}
        sent.update(headers or {})
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=15)
        connection.request("POST", path, body=body, headers=sent)
        response = connection.getresponse()
        data = response.read()
        result = (response.status, dict(response.getheaders()), data)
        connection.close()
        return result

    def get(self, path: str) -> tuple[int, bytes]:
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=15)
        connection.request("GET", path)
        response = connection.getresponse()
        data = response.read()
        connection.close()
        return response.status, data

    def rows(self) -> list[dict]:
        return [
            call["payload"]
            for call in self.control.calls
            if call["path"] == "/api/v1/internal/accounting/record"
        ]

    def inspects(self) -> list[dict]:
        return [
            call["payload"]
            for call in self.control.calls
            if call["path"] == "/api/v1/internal/privacy/inspect"
        ]

    def wait_row(self, **matches: object) -> dict:
        """Wait for the accounting row this test caused.

        A row is posted after the answer, so it lands a moment later — and a
        previous test's row may still be in flight. `matches` names the row by
        fields that only this test can produce.
        """
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            for row in self.rows():
                if all(row.get(key) == value for key, value in matches.items()):
                    return row
            time.sleep(0.01)
        self.fail(f"no accounting row matched {matches}; rows: {self.rows()}")

    # -- liveness -----------------------------------------------------------

    def test_healthz_answers_without_a_token(self) -> None:
        status, body = self.get("/healthz")
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body)["status"], "ok")

    # -- routing ------------------------------------------------------------

    def test_an_anthropic_path_goes_to_the_anthropic_upstream(self) -> None:
        status, _, _ = self.post(
            "/v1/messages",
            {"model": "claude-routing", "messages": [{"role": "user", "content": "hi"}]},
        )
        self.assertEqual(status, 200)
        self.assertEqual(len(self.anthropic.requests), 1)
        self.assertEqual(self.anthropic.requests[0]["path"], "/v1/messages")
        self.assertEqual(self.openai.requests, [])
        row = self.wait_row(model="claude-routing")
        self.assertEqual(row["provider"], "anthropic")

    def test_an_openai_path_goes_to_the_openai_upstream(self) -> None:
        self.post(
            "/v1/chat/completions",
            {"model": "gpt-routing", "messages": [{"role": "user", "content": "hi"}]},
        )
        self.assertEqual([r["path"] for r in self.openai.requests], ["/v1/chat/completions"])
        self.assertEqual(self.anthropic.requests, [])
        self.assertEqual(self.wait_row(model="gpt-routing")["provider"], "openai")

    def test_an_embeddings_path_goes_to_the_openai_upstream(self) -> None:
        self.post("/v1/embeddings", {"model": "text-embedding-3-small", "input": "hi"})
        self.assertEqual([r["path"] for r in self.openai.requests], ["/v1/embeddings"])

    def test_a_gemini_path_goes_to_the_default_upstream(self) -> None:
        path = "/v1beta/models/gemini-2.0-flash:generateContent"
        self.post(path, {"contents": [{"parts": [{"text": "hi"}]}]})
        self.assertEqual([r["path"] for r in self.default.requests], [path])
        row = self.wait_row(endpoint=path)
        self.assertEqual(row["provider"], "gemini")

    def test_the_upstream_header_overrides_the_path(self) -> None:
        self.post(
            "/v1/chat/completions",
            {"model": "gpt-override", "messages": [{"role": "user", "content": "hi"}]},
            headers={"X-Nestbox-Upstream": self.default.base},
        )
        self.assertEqual(len(self.default.requests), 1)
        self.assertEqual(self.openai.requests, [])
        # The override moves the request; the dialect still describes the body.
        self.assertEqual(self.wait_row(model="gpt-override")["provider"], "openai")

    def test_a_bad_upstream_header_is_refused(self) -> None:
        status, _, body = self.post(
            "/v1/chat/completions",
            {"model": "gpt-bad-header", "messages": [{"role": "user", "content": "hi"}]},
            headers={"X-Nestbox-Upstream": "file:///etc/passwd"},
        )
        self.assertEqual(status, 400)
        self.assertEqual(json.loads(body)["error"]["code"], "upstream.invalid")
        self.assertEqual(self.openai.requests, [])

    def test_a_path_with_no_upstream_configured_is_refused(self) -> None:
        proxy.CONFIG = replace(self.config(), default_upstream="")
        status, _, body = self.post(
            "/v1beta/models/gemini-2.0-flash:generateContent",
            {"contents": [{"parts": [{"text": "hi"}]}]},
        )
        self.assertEqual(status, 502)
        self.assertEqual(json.loads(body)["error"]["code"], "upstream.unconfigured")
        self.assertEqual(self.default.requests, [])

    # -- credentials --------------------------------------------------------

    def test_the_clients_token_is_forwarded_unchanged(self) -> None:
        self.post(
            "/v1/messages",
            {"model": "claude-credentials", "messages": [{"role": "user", "content": "hi"}]},
            headers={
                "Authorization": "Bearer client-own-token",
                "x-api-key": "sk-client-own",
                "anthropic-version": "2023-06-01",
            },
        )
        seen = self.anthropic.requests[0]["headers"]
        self.assertEqual(seen["authorization"], "Bearer client-own-token")
        self.assertEqual(seen["x-api-key"], "sk-client-own")
        self.assertEqual(seen["anthropic-version"], "2023-06-01")

    def test_the_upstream_header_is_not_forwarded_on(self) -> None:
        self.post(
            "/v1/chat/completions",
            {"model": "gpt-header-drop", "messages": [{"role": "user", "content": "hi"}]},
            headers={"X-Nestbox-Upstream": self.openai.base},
        )
        seen = self.openai.requests[0]["headers"]
        self.assertNotIn("x-nestbox-upstream", seen)

    # -- privacy ------------------------------------------------------------

    def test_a_blocked_request_is_not_forwarded(self) -> None:
        status, _, body = self.post(
            "/v1/chat/completions",
            {
                "model": "gpt-blocked",
                "messages": [{"role": "user", "content": "ship SECRET-TOKEN upstream"}],
            },
        )
        self.assertEqual(status, 403)
        answer = json.loads(body)["error"]
        self.assertEqual(answer["code"], "privacy.blocked")
        self.assertEqual(answer["detector"], "api_keys")
        self.assertEqual(self.openai.requests, [], "a blocked request must not be forwarded")
        row = self.wait_row(privacy_action="blocked")
        self.assertEqual(row["privacy_detector"], "api_keys")
        self.assertEqual(row["status"], 403)
        self.assertIsNone(row["usage"])
        self.assertIsNone(row["model"])

    def test_the_inspect_call_names_the_destination_host(self) -> None:
        self.post(
            "/v1/chat/completions",
            {"model": "gpt-inspect", "messages": [{"role": "user", "content": "hi"}]},
        )
        inspect = self.inspects()[0]
        self.assertEqual(inspect["sandbox"], SANDBOX)
        self.assertEqual(inspect["direction"], "outbound")
        self.assertEqual(inspect["content"], "hi")
        self.assertEqual(inspect["destination"], "127.0.0.1")
        self.assertEqual(self.control.calls[0]["authorization"], f"Bearer {ACCOUNTING_TOKEN}")

    def test_a_replaced_body_is_forwarded_with_the_replacement(self) -> None:
        self.post(
            "/v1/chat/completions",
            {
                "model": "gpt-replaced",
                "messages": [{"role": "user", "content": "please REDACT this"}],
            },
        )
        forwarded = json.loads(self.openai.requests[0]["body"])
        self.assertEqual(forwarded["messages"][0]["content"], "please [redacted] this")
        row = self.wait_row(model="gpt-replaced")
        self.assertEqual(row["privacy_action"], "replaced")
        self.assertEqual(row["privacy_detector"], "credentials")

    def test_each_message_is_inspected_when_there_are_several(self) -> None:
        self.post(
            "/v1/chat/completions",
            {
                "model": "gpt-multi",
                "messages": [
                    {"role": "system", "content": "be brief"},
                    {"role": "user", "content": "REDACT one"},
                    {"role": "user", "content": "REDACT two"},
                ],
            },
        )
        forwarded = json.loads(self.openai.requests[0]["body"])
        contents = [message["content"] for message in forwarded["messages"]]
        self.assertEqual(contents, ["be brief", "[redacted] one", "[redacted] two"])
        inspected = [inspect["content"] for inspect in self.inspects()]
        self.assertIn("REDACT one", inspected, "each message is inspected on its own")
        self.assertIn("REDACT two", inspected)
        self.assertEqual(self.wait_row(model="gpt-multi")["privacy_action"], "replaced")

    def test_a_blocked_message_among_several_blocks_the_request(self) -> None:
        status, _, _ = self.post(
            "/v1/chat/completions",
            {
                "model": "gpt-multi-blocked",
                "messages": [
                    {"role": "user", "content": "REDACT one"},
                    {"role": "user", "content": "SECRET-TOKEN two"},
                ],
            },
        )
        self.assertEqual(status, 403)
        self.assertEqual(self.openai.requests, [])

    def test_an_allowed_body_is_forwarded_byte_for_byte(self) -> None:
        raw = (
            b'{ "model" : "gpt-allowed",  "messages" : '
            b'[ { "role": "user", "content": "hi" } ] }'
        )
        self.post("/v1/chat/completions", None, raw=raw)
        self.assertEqual(self.openai.requests[0]["body"], raw)
        self.assertEqual(self.wait_row(model="gpt-allowed")["privacy_action"], "allowed")

    def test_a_non_json_body_is_forwarded_and_marked_not_inspectable(self) -> None:
        raw = b"\x89PNG\r\n\x1a\n\x00\x00binary"
        status, _, _ = self.post(
            "/v1/messages",
            None,
            raw=raw,
            headers={"Content-Type": "application/octet-stream"},
        )
        self.assertEqual(status, 200)
        self.assertEqual(self.anthropic.requests[0]["body"], raw)
        self.assertEqual(self.inspects(), [], "there is nothing to inspect")
        row = self.wait_row(privacy_action="not_inspectable", endpoint="/v1/messages")
        self.assertEqual(row["status"], 200)
        self.assertIsNone(row["privacy_detector"])
        self.assertEqual(row["content_digest"], hashlib.sha256(raw).hexdigest())

    def test_a_json_body_without_text_is_not_inspectable(self) -> None:
        self.post("/v1/embeddings", {"model": "text-embedding-3-small", "input": [1, 2, 3]})
        row = self.wait_row(endpoint="/v1/embeddings")
        self.assertEqual(row["privacy_action"], "not_inspectable")

    def test_an_unreachable_control_api_is_open_by_default(self) -> None:
        self.control.server.inspect_status = 500  # type: ignore[attr-defined]
        status, _, _ = self.post(
            "/v1/chat/completions",
            {"model": "gpt-open", "messages": [{"role": "user", "content": "hi"}]},
        )
        self.assertEqual(status, 200)
        self.assertEqual(len(self.openai.requests), 1)
        self.assertEqual(self.wait_row(model="gpt-open")["privacy_action"], "not_inspected")

    def test_an_unreachable_control_api_is_closed_when_asked(self) -> None:
        self.control.server.inspect_status = 500  # type: ignore[attr-defined]
        proxy.CONFIG = replace(self.config(), privacy_fail_closed=True)
        status, _, body = self.post(
            "/v1/chat/completions",
            {"model": "gpt-closed", "messages": [{"role": "user", "content": "hi"}]},
        )
        self.assertEqual(status, 503)
        self.assertEqual(json.loads(body)["error"]["code"], "privacy.unavailable")
        self.assertEqual(self.openai.requests, [], "fail-closed must not forward")

    # -- accounting ---------------------------------------------------------

    def test_an_openai_row_carries_the_usage_numbers(self) -> None:
        raw = json.dumps(
            {"model": "gpt-usage", "messages": [{"role": "user", "content": "hi"}]}
        ).encode()
        self.post("/v1/chat/completions", None, raw=raw)
        row = self.wait_row(model="gpt-usage")
        self.assertEqual(row["sandbox"], SANDBOX)
        self.assertEqual(row["agent_instance"], AGENT)
        self.assertEqual(row["provider"], "openai")
        self.assertEqual(row["direction"], "outbound")
        self.assertEqual(row["endpoint"], "/v1/chat/completions")
        self.assertEqual(row["status"], 200)
        self.assertIsInstance(row["latency_ms"], int)
        self.assertEqual(
            row["usage"],
            {
                "prompt_tokens": 11,
                "completion_tokens": 7,
                "cached_tokens": 3,
                "total_tokens": 18,
            },
        )
        self.assertEqual(row["content_digest"], hashlib.sha256(raw).hexdigest())

    def test_an_anthropic_row_carries_the_usage_numbers(self) -> None:
        self.post(
            "/v1/messages",
            {
                "model": "claude-usage",
                "messages": [{"role": "user", "content": "hi"}],
            },
        )
        row = self.wait_row(model="claude-usage")
        self.assertEqual(
            row["usage"],
            {
                "prompt_tokens": 5,
                "completion_tokens": 9,
                "cached_tokens": 2,
                "total_tokens": 14,
            },
        )
        self.assertEqual(row["privacy_action"], "allowed")

    def test_the_digest_is_of_the_bytes_that_were_forwarded(self) -> None:
        self.post(
            "/v1/chat/completions",
            {"model": "gpt-digest", "messages": [{"role": "user", "content": "REDACT me"}]},
        )
        forwarded = self.openai.requests[0]["body"]
        row = self.wait_row(model="gpt-digest")
        self.assertEqual(row["privacy_action"], "replaced")
        self.assertEqual(row["content_digest"], hashlib.sha256(forwarded).hexdigest())

    def test_a_stream_is_relayed_byte_for_byte_without_usage(self) -> None:
        status, headers, body = self.post(
            "/v1/chat/completions",
            {
                "model": "gpt-stream",
                "stream": True,
                "messages": [{"role": "user", "content": "hi"}],
            },
        )
        self.assertEqual(status, 200)
        self.assertEqual(headers.get("Content-Type"), "text/event-stream")
        self.assertEqual(body, b'data: {"chunk":1}\n\ndata: {"chunk":2}\n\n')
        row = self.wait_row(model="gpt-stream")
        self.assertIsNone(row["usage"])
        self.assertEqual(row["status"], 200)

    def test_a_stream_that_breaks_off_still_writes_its_row(self) -> None:
        # A client that hangs up mid-stream must still appear in the account:
        # the request reached the provider, so the row is the only trace of it.
        body = json.dumps(
            {
                "model": "gpt-slow-stream",
                "stream": True,
                "messages": [{"role": "user", "content": "hi"}],
            }
        ).encode()
        client = socket.create_connection(("127.0.0.1", self.port), timeout=10)
        head = (
            b"POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\n"
            b"Content-Type: application/json\r\nContent-Length: "
            + str(len(body)).encode()
            + b"\r\n\r\n"
        )
        client.sendall(head + body)
        time.sleep(0.3)  # the stream has started; the client never reads it
        client.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
        client.close()

        row = self.wait_row(model="gpt-slow-stream")
        self.assertEqual(row["status"], 200)
        self.assertIsNone(row["usage"])

    def test_no_row_carries_content(self) -> None:
        self.post(
            "/v1/chat/completions",
            {
                "model": "gpt-no-content",
                "messages": [{"role": "user", "content": "a private phrase"}],
            },
        )
        row = self.wait_row(model="gpt-no-content")
        self.assertNotIn("a private phrase", json.dumps(row))
        self.assertEqual(
            set(row),
            {
                "sandbox",
                "agent_instance",
                "provider",
                "model",
                "direction",
                "endpoint",
                "status",
                "latency_ms",
                "usage",
                "content_digest",
                "privacy_action",
                "privacy_detector",
            },
        )


def inspect_decision(content: str) -> dict:
    """The stub's policy: one blocked marker, one rewritten marker."""
    if "SECRET-TOKEN" in content:
        return {
            "permitted": False,
            "action": "blocked",
            "transformed_content": content.replace("SECRET-TOKEN", "*****"),
            "findings": [
                {"detector": "api_keys", "masked_value": "S*****N", "action": "blocked"}
            ],
        }
    if "REDACT" in content:
        return {
            "permitted": True,
            "action": "replaced",
            "transformed_content": content.replace("REDACT", "[redacted]"),
            "findings": [
                {"detector": "credentials", "masked_value": "R****T", "action": "replaced"}
            ],
        }
    return {
        "permitted": True,
        "action": "allowed",
        "transformed_content": content,
        "findings": [],
    }


class SplitIdentityTests(unittest.TestCase):
    """The sandbox rides in the path because the egress proxy drops headers."""

    def test_a_sandbox_prefix_is_read_and_stripped(self):
        self.assertEqual(
            proxy.split_identity("/s/claude-01/v1/messages?beta=1"),
            ("claude-01", None, "/v1/messages?beta=1", False),
        )

    def test_an_upstream_can_follow_the_sandbox(self):
        self.assertEqual(
            proxy.split_identity("/s/a/u/https/llm.example.com:443/v1/chat/completions"),
            ("a", "https://llm.example.com:443", "/v1/chat/completions", False),
        )

    def test_a_router_prefix_is_read_and_stripped(self):
        self.assertEqual(
            proxy.split_identity("/s/box1/r/v1/chat/completions"),
            ("box1", None, "/v1/chat/completions", True),
        )

    def test_the_router_marker_comes_right_after_the_sandbox(self):
        self.assertEqual(
            proxy.split_identity("/s/a/r/x/v1/messages"),
            ("a", None, "/x/v1/messages", True),
        )
        self.assertEqual(
            proxy.split_identity("/s/a/u/https/h.example.com/r/v1/models"),
            ("a", "https://h.example.com", "/v1/models", True),
        )

    def test_a_malformed_prefix_is_no_prefix(self):
        for raw in ("/v1/messages", "/s/", "/s/../v1", "/s/a b/v1", "/s//v1"):
            self.assertIsNone(proxy.split_identity(raw), raw)

    def test_a_bad_upstream_scheme_stays_in_the_path(self):
        found = proxy.split_identity("/s/a/u/file/etc/passwd")
        self.assertEqual(found, ("a", None, "/u/file/etc/passwd", False))


def grants(base: str, default: str | None = "fast") -> dict:
    """A routes document in the shape the control API answers with."""
    return {
        "default": default,
        "models": [
            {
                "model_name": "fast",
                "upstream_base": base,
                "upstream_model": "qwen3:1.7b",
                "authorization": "Bearer gateway-key",
            },
            {
                "model_name": "smart",
                "upstream_base": base,
                "upstream_model": "smart",
                "authorization": None,
            },
        ],
    }


class RouteChoiceTests(unittest.TestCase):
    """A granted model decides the upstream, the model name and the credential."""

    def test_a_granted_model_is_renamed_to_the_upstream_name(self):
        entry, body = proxy.choose_route(grants("http://llm"), {"model": "fast"})
        self.assertEqual(entry["model_name"], "fast")
        self.assertEqual(body, {"model": "qwen3:1.7b"})

    def test_a_name_the_upstream_knows_is_forwarded_unchanged(self):
        given = {"model": "smart", "messages": []}
        entry, body = proxy.choose_route(grants("http://llm"), given)
        self.assertEqual(entry["model_name"], "smart")
        self.assertIs(body, given)

    def test_a_body_without_a_model_takes_the_default(self):
        entry, _ = proxy.choose_route(grants("http://llm"), {"messages": []})
        self.assertEqual(entry["model_name"], "fast")
        self.assertEqual(proxy.requested_model(grants("http://llm"), {}), "fast")

    def test_a_model_that_is_not_granted_has_no_route(self):
        entry, _ = proxy.choose_route(grants("http://llm"), {"model": "gpt-9"})
        self.assertIsNone(entry)

    def test_an_empty_grant_list_routes_nothing(self):
        empty = {"default": None, "models": []}
        self.assertIsNone(proxy.choose_route(empty, {"model": "x"})[0])
        self.assertIsNone(proxy.choose_route(empty, {})[0])

    def test_the_error_names_the_model_and_the_reason(self):
        answer = proxy.not_granted_error("gpt-9")
        self.assertEqual(answer["error"]["type"], "model_not_granted")
        self.assertIn("gpt-9", answer["error"]["message"])

    def test_the_model_list_uses_the_granted_names(self):
        answer = proxy.model_list(grants("http://llm"))
        self.assertEqual(answer["object"], "list")
        self.assertEqual([entry["id"] for entry in answer["data"]], ["fast", "smart"])
        self.assertEqual(answer["data"][0]["owned_by"], "nestbox")

    def test_a_grant_without_a_usable_upstream_is_refused(self):
        for base in ("", "file:///etc", "not-a-url"):
            with self.assertRaises(proxy.UpstreamUnavailable):
                proxy.route_base({"upstream_base": base})

    def test_a_grant_without_an_authorization_keeps_the_callers(self):
        self.assertIsNone(proxy.route_authorization({"authorization": None}))
        self.assertEqual(
            proxy.route_authorization({"authorization": "Bearer k"}), "Bearer k"
        )


class RoutesCacheTests(unittest.TestCase):
    """The router asks the control API at most once per ten seconds per sandbox."""

    def setUp(self) -> None:
        proxy._ROUTES.clear()

    def tearDown(self) -> None:
        proxy._ROUTES.clear()

    def test_two_calls_fetch_once(self):
        with mock.patch.object(
            proxy, "control_get", return_value=grants("http://llm")
        ) as get:
            first = proxy.routes_for("box1")
            second = proxy.routes_for("box1")
        self.assertEqual(get.call_count, 1)
        self.assertEqual(first["default"], "fast")
        self.assertEqual(second, first)

    def test_the_control_api_is_asked_for_this_sandbox(self):
        with mock.patch.object(
            proxy, "control_get", return_value=grants("http://llm")
        ) as get:
            proxy.routes_for("box-42")
        self.assertTrue(get.call_args[0][1].endswith("/models/box-42"))

    def test_a_stale_answer_is_used_when_the_control_api_fails(self):
        proxy._ROUTES["box1"] = (
            time.monotonic() - proxy.ROUTES_TTL - 1.0,
            grants("http://llm"),
        )
        with mock.patch.object(
            proxy, "control_get", side_effect=proxy.ControlError("down")
        ):
            with mock.patch("builtins.print") as printed:
                routes = proxy.routes_for("box1")
        self.assertEqual(routes["default"], "fast")
        self.assertTrue(
            any("routes for box1 unavailable, using cached" in str(call)
                for call in printed.call_args_list),
            printed.call_args_list,
        )

    def test_no_grant_and_no_control_api_is_an_empty_list(self):
        with mock.patch.object(
            proxy, "control_get", side_effect=proxy.ControlError("down")
        ):
            routes = proxy.routes_for("box-new")
        self.assertEqual(routes, {"default": None, "models": []})


class RouterTest(unittest.TestCase):
    """`/s/<sandbox>/r/…` routes by the granted model, not by the path family."""

    @classmethod
    def setUpClass(cls) -> None:
        cls.upstream = Stub(UpstreamHandler)
        cls.control = Stub(ControlHandler)
        cls.control.server.inspect_status = 200  # type: ignore[attr-defined]
        cls.control.server.inspect = inspect_decision  # type: ignore[attr-defined]

        cls.saved_config = proxy.CONFIG
        proxy.CONFIG = cls.config()
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), proxy.Handler)
        cls.server.daemon_threads = True
        cls.port = cls.server.server_address[1]
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def config(cls) -> proxy.Config:
        return proxy.Config(
            anthropic_upstream=cls.upstream.base,
            openai_upstream=cls.upstream.base,
            default_upstream="",
            control_api=cls.control.base,
            accounting_token=ACCOUNTING_TOKEN,
            sandbox=SANDBOX,
            agent_instance=AGENT,
            privacy_fail_closed=False,
            port=0,
            upstream_timeout=10.0,
            control_timeout=5.0,
        )

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()
        proxy.CONFIG = cls.saved_config
        cls.upstream.stop()
        cls.control.stop()

    def setUp(self) -> None:
        self.upstream.requests.clear()
        self.control.calls.clear()
        self.control.server.models = None  # type: ignore[attr-defined]
        proxy._ROUTES.clear()

    # -- helpers ------------------------------------------------------------

    def post(
        self,
        path: str,
        payload: object,
        headers: dict[str, str] | None = None,
    ) -> tuple[int, dict[str, str], bytes]:
        body = json.dumps(payload).encode()
        sent = {"Content-Type": "application/json"}
        sent.update(headers or {})
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=15)
        connection.request("POST", path, body=body, headers=sent)
        response = connection.getresponse()
        data = response.read()
        result = (response.status, dict(response.getheaders()), data)
        connection.close()
        return result

    def get(self, path: str) -> tuple[int, bytes]:
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=15)
        connection.request("GET", path)
        response = connection.getresponse()
        data = response.read()
        connection.close()
        return response.status, data

    def wait_row(self, **matches: object) -> dict:
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline:
            for call in self.control.calls:
                if call["path"] != "/api/v1/internal/accounting/record":
                    continue
                row = call["payload"]
                if all(row.get(key) == value for key, value in matches.items()):
                    return row
            time.sleep(0.01)
        self.fail(f"no accounting row matched {matches}")

    def granted(self):
        """The sandbox's grants, pointing at the upstream stand-in."""
        return mock.patch.object(
            proxy, "routes_for", return_value=grants(self.upstream.base)
        )

    # -- the model list -----------------------------------------------------

    def test_the_model_list_names_the_granted_models(self) -> None:
        with self.granted():
            status, body = self.get("/s/box1/r/v1/models")
        self.assertEqual(status, 200)
        answer = json.loads(body)
        self.assertEqual(answer["object"], "list")
        self.assertEqual([entry["id"] for entry in answer["data"]], ["fast", "smart"])
        self.assertEqual(self.upstream.requests, [], "the list is answered here")

    # -- routing ------------------------------------------------------------

    def test_the_grants_are_fetched_with_the_node_token_and_cached(self) -> None:
        self.control.server.models = grants(self.upstream.base)  # type: ignore[attr-defined]
        for _ in range(2):
            status, body = self.get("/s/box1/r/v1/models")
            self.assertEqual(status, 200)
            self.assertEqual(
                [entry["id"] for entry in json.loads(body)["data"]], ["fast", "smart"]
            )
        fetches = [
            call
            for call in self.control.calls
            if call["path"].startswith("/api/v1/internal/accounting/models/")
        ]
        self.assertEqual(len(fetches), 1, "the second call is served from the cache")
        self.assertEqual(fetches[0]["path"], "/api/v1/internal/accounting/models/box1")
        self.assertEqual(fetches[0]["authorization"], f"Bearer {ACCOUNTING_TOKEN}")

    def test_a_control_api_without_grants_lists_nothing(self) -> None:
        status, body = self.get("/s/box1/r/v1/models")
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body), {"object": "list", "data": []})

    def test_a_granted_model_is_routed_with_its_own_key(self) -> None:
        with self.granted():
            status, _, _ = self.post(
                "/s/box1/r/v1/chat/completions",
                {"model": "fast", "messages": [{"role": "user", "content": "hi"}]},
                headers={"Authorization": "Bearer sandbox-own"},
            )
        self.assertEqual(status, 200)
        seen = self.upstream.requests[0]
        self.assertEqual(seen["path"], "/v1/chat/completions")
        self.assertEqual(json.loads(seen["body"])["model"], "qwen3:1.7b")
        self.assertEqual(seen["headers"]["authorization"], "Bearer gateway-key")

    def test_the_callers_credential_stays_when_the_grant_has_none(self) -> None:
        with self.granted():
            self.post(
                "/s/box1/r/v1/chat/completions",
                {"model": "smart", "messages": [{"role": "user", "content": "hi"}]},
                headers={"Authorization": "Bearer sandbox-own"},
            )
        self.assertEqual(
            self.upstream.requests[0]["headers"]["authorization"], "Bearer sandbox-own"
        )

    def test_the_default_model_is_used_when_the_body_names_none(self) -> None:
        with self.granted():
            self.post(
                "/s/box1/r/v1/chat/completions",
                {"messages": [{"role": "user", "content": "hi"}]},
            )
        self.assertEqual(
            json.loads(self.upstream.requests[0]["body"])["model"], "qwen3:1.7b"
        )

    def test_the_upstream_header_cannot_override_a_grant(self) -> None:
        with self.granted():
            status, _, _ = self.post(
                "/s/box1/r/v1/chat/completions",
                {"model": "smart", "messages": [{"role": "user", "content": "hi"}]},
                headers={"X-Nestbox-Upstream": self.control.base},
            )
        self.assertEqual(status, 200, "the grant wins, the header is ignored")
        self.assertEqual(len(self.upstream.requests), 1)

    def test_an_ungranted_model_is_a_404_and_is_not_forwarded(self) -> None:
        with self.granted():
            status, _, body = self.post(
                "/s/box1/r/v1/chat/completions",
                {"model": "gpt-9", "messages": [{"role": "user", "content": "hi"}]},
            )
        self.assertEqual(status, 404)
        answer = json.loads(body)["error"]
        self.assertEqual(answer["type"], "model_not_granted")
        self.assertIn("gpt-9", answer["message"])
        self.assertEqual(self.upstream.requests, [])

    # -- accounting ---------------------------------------------------------

    def test_a_routed_request_still_gets_an_accounting_row(self) -> None:
        with self.granted():
            self.post(
                "/s/box1/r/v1/chat/completions",
                {"model": "fast", "messages": [{"role": "user", "content": "hi"}]},
            )
        row = self.wait_row(endpoint="/v1/chat/completions")
        self.assertEqual(row["sandbox"], "box1", "the path names the sandbox")
        self.assertEqual(row["provider"], "openai")
        self.assertEqual(row["model"], "qwen3:1.7b")
        self.assertEqual(row["usage"]["prompt_tokens"], 11)
        self.assertEqual(row["privacy_action"], "allowed")


def _member(
    install: str,
    weight: int = 1,
    healthy: bool = True,
    endpoint: str = "http://x",
    node: str | None = None,
) -> dict:
    member = {
        "install_id": install,
        "endpoint": endpoint,
        "weight": weight,
        "healthy": healthy,
    }
    if node is not None:
        member["node"] = node
    return member


class ChooseMemberTest(unittest.TestCase):
    def test_round_robin_follows_the_weights(self) -> None:
        view = {"id": "c1", "strategy": "round_robin",
                "members": [_member("a", 2), _member("b", 1)]}
        counters: dict[str, int] = {}
        picks = [proxy.choose_member(view, {}, counters)["install_id"] for _ in range(6)]
        self.assertEqual(picks, ["a", "a", "b", "a", "a", "b"])

    def test_round_robin_skips_unhealthy_members(self) -> None:
        view = {"id": "c1", "strategy": "round_robin",
                "members": [_member("a", healthy=False), _member("b")]}
        counters: dict[str, int] = {}
        picks = {proxy.choose_member(view, {}, counters)["install_id"] for _ in range(3)}
        self.assertEqual(picks, {"b"})

    def test_least_loaded_takes_the_fewest_in_flight(self) -> None:
        view = {"id": "c1", "strategy": "least_loaded",
                "members": [_member("a"), _member("b"), _member("c")]}
        self.assertEqual(
            proxy.choose_member(view, {"a": 3, "b": 1, "c": 2}, {})["install_id"], "b"
        )

    def test_failover_takes_the_first_healthy_member(self) -> None:
        view = {"id": "c1", "strategy": "failover",
                "members": [_member("a", healthy=False), _member("b"), _member("c")]}
        self.assertEqual(proxy.choose_member(view, {}, {})["install_id"], "b")

    def test_no_healthy_member_is_none(self) -> None:
        view = {"id": "c1", "strategy": "failover", "members": [_member("a", healthy=False)]}
        self.assertIsNone(proxy.choose_member(view, {}, {}))


class ClusterViewTest(unittest.TestCase):
    def setUp(self) -> None:
        proxy._CLUSTERS.clear()

    def test_a_view_is_cached_then_expires(self) -> None:
        answer = {"strategy": "failover", "model_key": "m", "members": [_member("a")]}
        with mock.patch.object(proxy, "control_get", return_value=answer) as get:
            proxy.cluster_view("cx")
            proxy.cluster_view("cx")
            self.assertEqual(get.call_count, 1)
            fetched, view = proxy._CLUSTERS["cx"]
            proxy._CLUSTERS["cx"] = (fetched - proxy.CLUSTER_TTL - 1, view)
            proxy.cluster_view("cx")
            self.assertEqual(get.call_count, 2)

    def test_an_error_returns_the_stale_view_or_none(self) -> None:
        with mock.patch.object(proxy, "control_get", side_effect=proxy.ControlError("x")):
            self.assertIsNone(proxy.cluster_view("cy"))
        proxy._CLUSTERS["cy"] = (time.monotonic() - 100, {"id": "cy", "members": []})
        with mock.patch.object(proxy, "control_get", side_effect=proxy.ControlError("x")):
            self.assertEqual(proxy.cluster_view("cy")["id"], "cy")


class _Member(_Quiet):
    """A cluster member stand-in: records the path it got, answers a set status."""

    def do_POST(self) -> None:  # noqa: N802 - stdlib naming
        length = int(self.headers.get("content-length") or 0)
        body = self.rfile.read(length) if length else b""
        self.server.seen.append(  # type: ignore[attr-defined]
            {"path": self.path, "body": body}
        )
        data = json.dumps({"served_by": self.server.name}).encode()  # type: ignore[attr-defined]
        self.send_response(self.server.status)  # type: ignore[attr-defined]
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        try:
            self.wfile.write(data)
        except OSError:
            pass  # the proxy stopped reading a body it does not use


def _closed_port() -> int:
    """A port nothing listens on any more: a connection there is refused."""
    server = ThreadingHTTPServer(("127.0.0.1", 0), _Quiet)
    port = int(server.server_address[1])
    server.server_close()
    return port


def _base(server: ThreadingHTTPServer) -> str:
    return f"http://127.0.0.1:{server.server_address[1]}"


AUTH = {"Authorization": f"Bearer {ACCOUNTING_TOKEN}"}


class ClusterPathTest(unittest.TestCase):
    """`/c/<id>` and the sandbox router to a cluster, end to end.

    One proxy process, real member servers and a control API that answers with
    a cluster view and a grant document. Every test names its own cluster id, so
    the caches and the sit-out table cannot leak a previous test's state.
    """

    @classmethod
    def setUpClass(cls) -> None:
        cls.saved = proxy.CONFIG
        proxy.CONFIG = proxy.Config(
            anthropic_upstream="",
            openai_upstream="",
            default_upstream="",
            control_api="http://127.0.0.1:1",
            accounting_token=ACCOUNTING_TOKEN,
            sandbox="",
            agent_instance=AGENT,
            privacy_fail_closed=False,
            port=0,
            upstream_timeout=10.0,
            control_timeout=5.0,
            cluster_connect_timeout=2.0,
        )
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), proxy.Handler)
        cls.server.daemon_threads = True
        cls.port = cls.server.server_address[1]
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()
        proxy.CONFIG = cls.saved

    def setUp(self) -> None:
        proxy._CLUSTERS.clear()
        proxy._ROUTES.clear()
        proxy._UNHEALTHY.clear()
        proxy._INFLIGHT.clear()
        proxy._COUNTERS.clear()
        self.view: dict | None = None
        self.routes: dict = {"default": None, "models": []}
        self.rows: list[dict] = []
        self.getter = mock.patch.object(proxy, "control_get", side_effect=self._get)
        self.poster = mock.patch.object(proxy, "control_post", side_effect=self._post)
        self.getter.start()
        self.poster.start()

    def tearDown(self) -> None:
        self.getter.stop()
        self.poster.stop()

    # -- the fake control API ----------------------------------------------

    def _get(self, config: object, path: str) -> dict:
        if path.startswith(proxy.CLUSTERS_PATH):
            if self.view is None:
                raise proxy.ControlError("no such cluster")
            return self.view
        if path.startswith(proxy.MODELS_PATH):
            return self.routes
        raise proxy.ControlError("unexpected path " + path)

    def _post(self, config: object, path: str, payload: dict) -> dict:
        if path == proxy.INSPECT_PATH:
            return {"permitted": True, "action": "allowed"}
        if path == proxy.ACCOUNT_PATH:
            self.rows.append(payload)
            return {}
        if path == proxy.LIVE_PATH:
            return {}
        raise proxy.ControlError("unexpected path " + path)

    # -- helpers -----------------------------------------------------------

    def member(self, name: str, status: int = 200) -> ThreadingHTTPServer:
        server = ThreadingHTTPServer(("127.0.0.1", 0), _Member)
        server.daemon_threads = True
        server.name = name  # type: ignore[attr-defined]
        server.status = status  # type: ignore[attr-defined]
        server.seen = []  # type: ignore[attr-defined]
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(_stop, server)
        return server

    def send(
        self, path: str, payload: object, headers: dict[str, str] | None = None
    ) -> tuple[int, dict[str, str], bytes]:
        sent = {"Content-Type": "application/json"}
        sent.update(headers if headers is not None else AUTH)
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=15)
        connection.request("POST", path, body=json.dumps(payload).encode(), headers=sent)
        response = connection.getresponse()
        data = response.read()
        result = (
            response.status,
            {name.lower(): value for name, value in response.getheaders()},
            data,
        )
        connection.close()
        return result

    def cluster(
        self,
        cluster_id: str,
        members: list[dict],
        strategy: str = "failover",
    ) -> dict:
        self.view = {
            "id": cluster_id,
            "strategy": strategy,
            "model_key": "dgx",
            "members": members,
        }
        return self.view

    def grant(self, cluster_id: str, model: str = "dgx", base: str | None = None) -> None:
        """A grant whose model lives in a cluster, as the control API sends it."""
        self.routes = {
            "default": model,
            "models": [
                {
                    "model_name": model,
                    "upstream_base": base or f"http://accounting-proxy.invalid:18092/c/{cluster_id}",
                    "cluster_id": cluster_id,
                    "upstream_model": None,
                    "authorization": None,
                }
            ],
        }

    def chat(self, model: str = "dgx") -> dict:
        return {"model": model, "messages": [{"role": "user", "content": "hi"}]}

    def wait_rows(self, count: int, settle: float = 0.2) -> list[dict]:
        """Wait until `count` rows have landed, then let a possible extra one land.

        A row is posted after the client has its answer (that is the design), so
        reading the list right after a response proves nothing. The settle after
        the count is what catches a second row, which is the defect this guards.
        """
        deadline = time.monotonic() + 5.0
        while time.monotonic() < deadline and len(self.rows) < count:
            time.sleep(0.01)
        time.sleep(settle)
        return self.rows

    # -- step 1: the member base -------------------------------------------

    def test_a_member_endpoint_with_v1_is_not_doubled(self) -> None:
        bare = self.member("bare")
        with_v1 = self.member("with-v1")
        self.cluster(
            "c-double",
            [
                _member("one", endpoint=_base(bare)),
                _member("two", endpoint=_base(with_v1) + "/v1"),
            ],
            strategy="round_robin",
        )
        for _ in range(4):
            status, _, _ = self.send("/c/c-double/v1/chat/completions", self.chat())
            self.assertEqual(status, 200)
        self.assertEqual(
            [request["path"] for request in bare.seen],  # type: ignore[attr-defined]
            ["/v1/chat/completions"] * 2,
        )
        self.assertEqual(
            [request["path"] for request in with_v1.seen],  # type: ignore[attr-defined]
            ["/v1/chat/completions"] * 2,
            "a stored /v1 is not repeated",
        )

    def test_the_upstream_target_keeps_one_v1(self) -> None:
        for base in ("http://h:8080", "http://h:8080/", "http://h:8080/v1", "http://h:8080/v1/"):
            with self.subTest(base=base):
                self.assertEqual(
                    proxy.upstream_target(base, "/v1/chat/completions"),
                    "/v1/chat/completions",
                )
        self.assertEqual(
            proxy.upstream_target("http://h/c/abc", "/v1/chat/completions"),
            "/c/abc/v1/chat/completions",
        )

    # -- step 2: the sandbox router dispatches in process ------------------

    def test_a_sandbox_route_to_a_cluster_is_served_in_process(self) -> None:
        member = self.member("dgx-1")
        self.cluster("c-proc", [_member("install-a", endpoint=_base(member) + "/v1", node="dgx-1")])
        # The grant's own URL is unresolvable on purpose: using it would be an
        # HTTP hop to this proxy's address, which is exactly what must not happen.
        self.grant("c-proc")
        status, headers, _ = self.send("/s/sbx-0001/r/v1/chat/completions", self.chat())
        self.assertEqual(status, 200)
        self.assertEqual(headers[proxy.CLUSTER_MEMBER_HEADER], "install-a")
        self.assertEqual(headers[proxy.CLUSTER_MEMBER_HEADER_LEGACY], "install-a")
        self.assertEqual(
            [request["path"] for request in member.seen],  # type: ignore[attr-defined]
            ["/v1/chat/completions"],
        )
        self.assertEqual(len(self.wait_rows(1)), 1, "one request, one accounting row")
        row = self.rows[0]
        self.assertEqual(row["sandbox"], "sbx-0001", "the row names the sandbox")
        self.assertEqual(row["detail"]["cluster_id"], "c-proc")
        self.assertEqual(row["detail"]["install_id"], "install-a")
        self.assertEqual(row["detail"]["node"], "dgx-1", "the row names the node")

    def test_a_cluster_grant_is_recognised_by_its_endpoint_path(self) -> None:
        member = self.member("fallback")
        self.cluster("c-path", [_member("install-b", endpoint=_base(member))])
        # A proxy newer than its control API: no marker, only the /c/<id> path.
        base = f"http://127.0.0.1:{self.port}/c/c-path"
        self.grant("c-path", base=base)
        status, headers, _ = self.send("/s/sbx-0001/r/v1/chat/completions", self.chat())
        self.assertEqual(status, 200)
        self.assertEqual(headers[proxy.CLUSTER_MEMBER_HEADER], "install-b")
        self.assertEqual(len(self.wait_rows(1)), 1)

    def test_ten_requests_alternate_and_write_one_row_each(self) -> None:
        first = self.member("first")
        second = self.member("second")
        installs = [
            _member("install-1", endpoint=_base(first) + "/v1", node="dgx-1"),
            _member("install-2", endpoint=_base(second) + "/v1", node="dgx-2"),
        ]
        self.cluster("c-ten", installs, strategy="round_robin")
        self.grant("c-ten")
        answered = []
        for _ in range(10):
            status, headers, _ = self.send("/s/sbx-0001/r/v1/chat/completions", self.chat())
            self.assertEqual(status, 200)
            answered.append(headers[proxy.CLUSTER_MEMBER_HEADER])
        self.assertEqual(set(answered), {"install-1", "install-2"})
        self.assertEqual(answered.count("install-1"), 5)
        self.assertEqual(len(self.wait_rows(10)), 10, "one row per request, no more")

    # -- step 3: failover --------------------------------------------------

    def test_a_member_that_answers_500_is_not_retried(self) -> None:
        first = self.member("first", status=500)
        second = self.member("second")
        self.cluster(
            "c-500",
            [
                _member("install-1", endpoint=_base(first)),
                _member("install-2", endpoint=_base(second)),
            ],
        )
        status, headers, _ = self.send("/c/c-500/v1/chat/completions", self.chat())
        self.assertEqual(status, 500, "500 is the member's answer, not a routing failure")
        self.assertEqual(headers[proxy.CLUSTER_MEMBER_HEADER], "install-1")
        self.assertEqual(second.seen, [])  # type: ignore[attr-defined]
        self.assertEqual(self.wait_rows(1)[-1]["status"], 500)

    def test_a_member_that_is_not_serving_is_replaced(self) -> None:
        for status_code in (502, 503, 504):
            with self.subTest(status=status_code):
                proxy._CLUSTERS.clear()
                proxy._UNHEALTHY.clear()
                self.rows.clear()
                first = self.member(f"first-{status_code}", status=status_code)
                second = self.member(f"second-{status_code}")
                cluster_id = f"c-{status_code}"
                self.cluster(
                    cluster_id,
                    [
                        _member("install-1", endpoint=_base(first)),
                        _member("install-2", endpoint=_base(second)),
                    ],
                )
                status, headers, _ = self.send(
                    f"/c/{cluster_id}/v1/chat/completions", self.chat()
                )
                self.assertEqual(status, 200)
                self.assertEqual(headers[proxy.CLUSTER_MEMBER_HEADER], "install-2")
                self.assertEqual(len(first.seen), 1)  # type: ignore[attr-defined]
                self.assertEqual(
                    self.wait_rows(1)[-1]["detail"]["install_id"], "install-2"
                )

    def test_a_4xx_goes_straight_back(self) -> None:
        first = self.member("limited", status=429)
        second = self.member("spare")
        self.cluster(
            "c-429",
            [
                _member("install-1", endpoint=_base(first)),
                _member("install-2", endpoint=_base(second)),
            ],
        )
        status, headers, _ = self.send("/c/c-429/v1/chat/completions", self.chat())
        self.assertEqual(status, 429)
        self.assertEqual(headers[proxy.CLUSTER_MEMBER_HEADER], "install-1")
        self.assertEqual(second.seen, [])  # type: ignore[attr-defined]

    def test_two_dead_members_do_not_hide_the_third(self) -> None:
        alive = self.member("alive")
        self.cluster(
            "c-three",
            [
                _member("dead-1", endpoint=f"http://127.0.0.1:{_closed_port()}"),
                _member("dead-2", endpoint=f"http://127.0.0.1:{_closed_port()}"),
                _member("alive", endpoint=_base(alive)),
            ],
        )
        status, headers, _ = self.send("/c/c-three/v1/chat/completions", self.chat())
        self.assertEqual(status, 200, "the third member is still tried")
        self.assertEqual(headers[proxy.CLUSTER_MEMBER_HEADER], "alive")
        self.assertGreater(proxy._UNHEALTHY[("c-three", "dead-1")], time.monotonic())
        self.assertGreater(proxy._UNHEALTHY[("c-three", "dead-2")], time.monotonic())

    def test_a_sandbox_route_with_two_dead_members_writes_one_row_each(self) -> None:
        """The sandbox route with three members and two dead: one answer, one row.

        Round robin hands the first two requests one dead member each; both
        must end on the survivor, and each request must write exactly one row
        (a retry is not a second request). Once both dead members have failed
        their one attempt they sit out, so the third request is a single
        attempt. This is the `/s/<sandbox>/r` counterpart of the `/c/<id>` test
        above, and the case the review asked for.
        """
        alive = self.member("alive-route")
        self.cluster(
            "c-three-route",
            [
                _member("install-1", endpoint=f"http://127.0.0.1:{_closed_port()}"),
                _member("install-2", endpoint=f"http://127.0.0.1:{_closed_port()}"),
                _member("install-3", endpoint=_base(alive) + "/v1", node="node-3"),
            ],
            strategy="round_robin",
        )
        self.grant("c-three-route")
        for expected in (1, 2):
            status, headers, _ = self.send("/s/sbx-0001/r/v1/chat/completions", self.chat())
            self.assertEqual(status, 200, "a dead member never reaches the client")
            self.assertEqual(headers[proxy.CLUSTER_MEMBER_HEADER], "install-3")
            rows = self.wait_rows(expected)
            self.assertEqual(len(rows), expected, "one row per request, not one per attempt")
            detail = rows[-1]["detail"]
            self.assertEqual(detail["attempted"][-1], "install-3", "the request ended on the survivor")
            self.assertIn(f"install-{expected}", detail["attempted"], "a dead member was tried")
            self.assertEqual(detail["install_id"], "install-3", "the row names the member that answered")
            self.assertEqual(detail["node"], "node-3", "the row names its node")

        # Both dead members sit out now: the next request never touches them.
        status, headers, _ = self.send("/s/sbx-0001/r/v1/chat/completions", self.chat())
        self.assertEqual(status, 200)
        self.assertEqual(headers[proxy.CLUSTER_MEMBER_HEADER], "install-3")
        rows = self.wait_rows(3)
        self.assertEqual(len(rows), 3)
        self.assertEqual(rows[-1]["detail"]["attempted"], ["install-3"], "the dead members sat out")

    # -- step 4: passive health -------------------------------------------

    def test_a_member_that_sat_out_gets_one_trial_and_recovers(self) -> None:
        member = self.member("back")
        self.cluster("c-trial", [_member("install-a", endpoint=_base(member))])
        proxy._UNHEALTHY[("c-trial", "install-a")] = time.monotonic() + 60
        status, _, body = self.send("/c/c-trial/v1/chat/completions", self.chat())
        self.assertEqual(status, 503, "a member that sits out is not tried")
        self.assertIn("sits out", json.loads(body)["error"]["message"])
        self.assertEqual(member.seen, [])  # type: ignore[attr-defined]

        proxy._UNHEALTHY[("c-trial", "install-a")] = time.monotonic() - 1
        status, headers, _ = self.send("/c/c-trial/v1/chat/completions", self.chat())
        self.assertEqual(status, 200, "the trial recovers the member without a probe")
        self.assertEqual(headers[proxy.CLUSTER_MEMBER_HEADER], "install-a")
        self.assertNotIn(("c-trial", "install-a"), proxy._UNHEALTHY)

    def test_round_robin_skips_a_member_that_sits_out(self) -> None:
        view = {
            "id": "c-rr",
            "strategy": "round_robin",
            "members": [_member("a"), _member("b")],
        }
        proxy._UNHEALTHY[("c-rr", "a")] = time.monotonic() + 60
        usable = proxy._usable_view(view, set())
        picks = {proxy.choose_member(usable, {}, {})["install_id"] for _ in range(4)}
        self.assertEqual(picks, {"b"})

    def test_one_member_takes_only_one_trial(self) -> None:
        proxy._UNHEALTHY[("c-one", "a")] = time.monotonic() - 1
        self.assertTrue(proxy._take_trial("c-one", "a"), "the first request is the trial")
        self.assertFalse(proxy._take_trial("c-one", "a"), "the second waits for the next window")
        proxy._mark_up("c-one", "a")
        self.assertFalse(proxy._take_trial("c-one", "a"), "a recovered member needs no trial")

    def test_all_members_down_is_a_503_that_names_them(self) -> None:
        self.cluster(
            "c-down",
            [
                _member("install-1", endpoint=f"http://127.0.0.1:{_closed_port()}", node="dgx-1"),
                _member("install-2", endpoint=f"http://127.0.0.1:{_closed_port()}", node="dgx-2"),
            ],
        )
        status, _, body = self.send("/c/c-down/v1/chat/completions", self.chat())
        self.assertEqual(status, 503)
        error = json.loads(body)["error"]
        self.assertEqual(error["code"], "cluster.no_healthy_member")
        self.assertIn("dgx-1", error["message"])
        self.assertIn("dgx-2", error["message"])
        self.assertIn("did not answer", error["message"])

    def test_an_unknown_cluster_is_a_503(self) -> None:
        self.view = None
        status, _, body = self.send("/c/c-gone/v1/chat/completions", self.chat())
        self.assertEqual(status, 503)
        error = json.loads(body)["error"]
        self.assertEqual(error["code"], "cluster.unavailable")
        self.assertIn("c-gone", error["message"])

    # -- step 6: the token gate -------------------------------------------

    def test_the_cluster_path_needs_the_accounting_token(self) -> None:
        member = self.member("guarded")
        self.cluster("c-locked", [_member("install-a", endpoint=_base(member))])
        for headers in (
            {"Authorization": ""},
            {"Authorization": "Bearer wrong"},
            {"Authorization": "Bearer sbx-0001-own-token"},
        ):
            with self.subTest(headers=headers):
                status, _, _ = self.send("/c/c-locked/v1/chat/completions", self.chat(), headers)
                self.assertEqual(status, 403)
        self.assertEqual(member.seen, [])  # type: ignore[attr-defined]
        status, _, _ = self.send("/c/c-locked/v1/chat/completions", self.chat())
        self.assertEqual(status, 200)

    def test_an_unset_token_closes_the_cluster_path(self) -> None:
        saved = proxy.CONFIG
        proxy.CONFIG = replace(saved, accounting_token="")
        self.addCleanup(setattr, proxy, "CONFIG", saved)
        self.assertFalse(proxy._accounting_token_ok("Bearer anything"))


class ClusterConfigTest(unittest.TestCase):
    def test_the_connect_timeout_is_five_seconds_by_default(self) -> None:
        self.assertEqual(proxy.Config.from_env({}).cluster_connect_timeout, 5.0)
        self.assertEqual(
            proxy.Config.from_env({"NESTBOX_CLUSTER_CONNECT_TIMEOUT": "2"}).cluster_connect_timeout,
            2.0,
        )
        self.assertEqual(proxy.Config.from_env({}).upstream_timeout, 120.0)


def _stop(server: ThreadingHTTPServer) -> None:
    server.shutdown()
    server.server_close()

class LiveUpstreamHandler(UpstreamHandler):
    """A provider that streams OpenAI-shaped deltas, as the broker sees them."""

    def _stream(self) -> None:
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        for event in (
            b'data: {"choices":[{"index":0,"delta":{"content":"Hel"}}]}\n\n',
            b'data: {"choices":[{"index":0,"delta":{"content":"lo"}}]}\n\n',
            b'data: {"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2}}\n\n',
            b"data: [DONE]\n\n",
        ):
            self.wfile.write(event)
            self.wfile.flush()
        self.close_connection = True


SANDBOX_ID = "11111111-2222-3333-4444-555555555555"


class FakeControl:
    """A mocked control API client: it records every call and answers locally.

    The live reports run on their own threads, so every read of `calls` goes
    through the lock and every assertion waits for the report it needs.
    """

    def __init__(self) -> None:
        self.calls: list[tuple[str, dict]] = []
        self.lock = threading.Lock()
        self.sandbox_id: str | None = SANDBOX_ID
        self.fail_live = False

    def __call__(self, config, path, payload=None):
        payload = payload or {}
        if path == proxy.LIVE_PATH and self.fail_live:
            raise proxy.ControlError("live unreachable: timeout")
        with self.lock:
            self.calls.append((path, payload))
        if path == proxy.INSPECT_PATH:
            content = payload.get("content", "")
            return {
                "permitted": True,
                "action": "allowed",
                "transformed_content": content,
                "findings": [],
            }
        if path == proxy.ACCOUNT_PATH:
            if self.sandbox_id is None:
                return {}
            return {"sandbox_id": self.sandbox_id}
        return {}

    def paths(self) -> list[str]:
        with self.lock:
            return [path for path, _ in self.calls]

    def live(self) -> list[dict]:
        """Every live report so far, in the order the fake received it."""
        with self.lock:
            return [
                payload for path, payload in self.calls if path == proxy.LIVE_PATH
            ]


class LiveEventsTest(unittest.TestCase):
    """What the proxy reports while a request is still running.

    The control API is a mocked client here, because the point under test is
    which reports leave the proxy, in which shape, and how often — not what the
    control API does with them.
    """

    @classmethod
    def setUpClass(cls) -> None:
        cls.upstream = Stub(LiveUpstreamHandler)
        cls.saved_config = proxy.CONFIG
        cls.server = ThreadingHTTPServer(("127.0.0.1", 0), proxy.Handler)
        cls.server.daemon_threads = True
        cls.port = cls.server.server_address[1]
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def config(cls) -> proxy.Config:
        return proxy.Config(
            anthropic_upstream=cls.upstream.base,
            openai_upstream=cls.upstream.base,
            default_upstream=cls.upstream.base,
            control_api="http://127.0.0.1:1",
            accounting_token=ACCOUNTING_TOKEN,
            sandbox=SANDBOX,
            agent_instance=AGENT,
            privacy_fail_closed=False,
            port=0,
            upstream_timeout=10.0,
            control_timeout=5.0,
            live_events=True,
        )

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()
        proxy.CONFIG = cls.saved_config
        cls.upstream.stop()

    def setUp(self) -> None:
        self.upstream.requests.clear()
        proxy._SANDBOX_IDS.clear()
        proxy.CONFIG = self.config()
        self.control = FakeControl()
        patcher = mock.patch.object(proxy, "control_post", self.control)
        patcher.start()
        self.addCleanup(patcher.stop)

    # -- helpers ------------------------------------------------------------

    def post(self, payload: object) -> tuple[int, bytes]:
        body = json.dumps(payload).encode()
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=15)
        connection.request(
            "POST", "/v1/chat/completions", body=body,
            headers={"Content-Type": "application/json"},
        )
        response = connection.getresponse()
        data = response.read()
        connection.close()
        return response.status, data

    def wait_live(self, predicate, timeout: float = 5.0) -> list[dict]:
        """Wait until the live reports satisfy `predicate`, then return them."""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            reports = self.control.live()
            if predicate(reports):
                return reports
            time.sleep(0.01)
        self.fail(f"live reports never satisfied the predicate: {self.control.live()}")

    def wait_path(self, path: str, timeout: float = 5.0) -> None:
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if path in self.control.paths():
                return
            time.sleep(0.01)
        self.fail(f"no call to {path}; calls: {self.control.paths()}")

    def known(self) -> None:
        """Let the proxy know its sandbox id, as an earlier ingest answer would."""
        proxy.remember_sandbox_id(SANDBOX, {"sandbox_id": SANDBOX_ID})

    def ask(self, model: str = "gpt-live", content: str = "say hello") -> None:
        status, _ = self.post(
            {"model": model, "messages": [{"role": "user", "content": content}]}
        )
        self.assertEqual(status, 200)

    def streamed(self, model: str = "gpt-live") -> None:
        status, _ = self.post(
            {
                "model": model,
                "stream": True,
                "messages": [{"role": "user", "content": "say hello"}],
            }
        )
        self.assertEqual(status, 200)

    # -- the stream ---------------------------------------------------------

    def test_a_stream_reports_a_start_deltas_and_exactly_one_done(self) -> None:
        self.known()
        self.streamed()
        reports = self.wait_live(lambda rs: any(r["done"] for r in rs))

        starts = [r for r in reports if "started" in r]
        deltas = [r for r in reports if "started" not in r and not r["done"]]
        dones = [r for r in reports if r["done"]]
        self.assertEqual(len(starts), 1, f"one start expected: {reports}")
        self.assertGreaterEqual(len(deltas), 1, f"a delta is expected: {reports}")
        self.assertEqual(len(dones), 1, f"exactly one done expected: {reports}")

        start = starts[0]
        self.assertEqual(start["sandbox_id"], SANDBOX_ID)
        self.assertEqual(start["started"]["model"], "gpt-live")
        self.assertEqual(start["started"]["host"], "127.0.0.1")
        self.assertEqual(start["started"]["account_kind"], "subscription")
        self.assertEqual(start["started"]["user_text"], "say hello")

        self.assertTrue(all(r["request_ref"] == start["request_ref"] for r in reports))
        self.assertTrue(deltas[0]["text_so_far"])
        done = dones[0]
        self.assertEqual(done["text_so_far"], "Hello")
        self.assertEqual(done["input_tokens"], 3)
        self.assertEqual(done["output_tokens"], 2)

    def test_the_stream_still_reaches_the_client_unchanged(self) -> None:
        self.known()
        status, body = self.post(
            {
                "model": "gpt-live",
                "stream": True,
                "messages": [{"role": "user", "content": "say hello"}],
            }
        )
        self.assertEqual(status, 200)
        self.assertIn(b'"content":"Hel"', body)
        self.assertIn(b"[DONE]", body)

    def test_a_whole_answer_reports_one_done_and_no_delta(self) -> None:
        self.known()
        self.ask(model="gpt-whole")
        reports = self.wait_live(lambda rs: any(r["done"] for r in rs))

        dones = [r for r in reports if r["done"]]
        self.assertEqual(len(dones), 1, f"exactly one done expected: {reports}")
        self.assertEqual(
            len([r for r in reports if "started" not in r and not r["done"]]),
            0,
            f"a whole answer has no delta: {reports}",
        )
        self.assertEqual(len([r for r in reports if "started" in r]), 1)
        self.assertEqual(dones[0]["text_so_far"], "hi")
        self.assertEqual(dones[0]["output_tokens"], 7)

    # -- the switch ---------------------------------------------------------

    def test_nothing_is_reported_when_the_switch_is_off(self) -> None:
        self.known()
        proxy.CONFIG = replace(self.config(), live_events=False)
        self.ask(model="gpt-quiet")
        self.wait_path(proxy.ACCOUNT_PATH)
        time.sleep(0.1)
        self.assertEqual(self.control.live(), [], "the switch is off")

    def test_the_first_request_of_a_sandbox_is_silent_and_the_next_is_live(self) -> None:
        """The id is learned from the ingest answer, so request one has none."""
        self.ask(model="gpt-first")
        self.wait_path(proxy.ACCOUNT_PATH)
        time.sleep(0.1)
        self.assertEqual(self.control.live(), [], "no id was known yet")

        self.streamed(model="gpt-second")
        reports = self.wait_live(lambda rs: any(r["done"] for r in rs))
        self.assertTrue(any("started" in r for r in reports))

    def test_the_id_is_learned_from_the_ingest_answer(self) -> None:
        config = replace(self.config(), sandbox="sbx-learning")
        proxy.record_row(
            config,
            provider="openai",
            model="gpt-learn",
            endpoint="/v1/chat/completions",
            status=200,
            latency_ms=1,
            usage=None,
            content_digest="0" * 64,
            privacy_action="allowed",
            privacy_detector=None,
        )
        self.assertEqual(proxy.known_sandbox_id("sbx-learning"), SANDBOX_ID)

    def test_an_ingest_answer_without_an_id_learns_nothing(self) -> None:
        self.control.sandbox_id = None
        config = replace(self.config(), sandbox="sbx-nothing")
        proxy.record_row(
            config,
            provider="openai",
            model="gpt-none",
            endpoint="/v1/chat/completions",
            status=200,
            latency_ms=1,
            usage=None,
            content_digest="0" * 64,
            privacy_action="allowed",
            privacy_detector=None,
        )
        self.assertIsNone(proxy.known_sandbox_id("sbx-nothing"))

    # -- never in the way ---------------------------------------------------

    def test_a_failing_live_report_does_not_change_the_answer(self) -> None:
        self.known()
        self.control.fail_live = True
        status, body = self.post(
            {
                "model": "gpt-live-fail",
                "messages": [{"role": "user", "content": "say hello"}],
            }
        )
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body)["choices"][0]["message"]["content"], "hi")
        self.wait_path(proxy.ACCOUNT_PATH)
        self.assertEqual(
            [path for path in self.control.paths() if path == proxy.LIVE_PATH],
            [],
            "the failing report is dropped, not recorded",
        )

    # -- what a report says -------------------------------------------------

    def test_the_user_text_is_the_last_user_message(self) -> None:
        body = {
            "messages": [
                {"role": "user", "content": "first"},
                {"role": "assistant", "content": "answer"},
                {"role": "user", "content": [{"type": "text", "text": "last"}]},
            ]
        }
        self.assertEqual(proxy.user_text_of(body), "last")
        self.assertEqual(proxy.user_text_of({"prompt": "legacy"}), "legacy")
        self.assertEqual(proxy.user_text_of(None), "")

    def test_the_user_text_is_capped(self) -> None:
        body = {"messages": [{"role": "user", "content": "x" * 5000}]}
        self.assertEqual(len(proxy.user_text_of(body)), proxy.LIVE_USER_MAX)

    def test_the_answer_text_is_capped(self) -> None:
        answer = {"content": [{"type": "text", "text": "y" * 20000}]}
        self.assertEqual(len(proxy.answer_text_of(answer)), proxy.LIVE_TEXT_MAX)

    def test_the_stream_text_is_read_from_both_dialects(self) -> None:
        anthropic = {
            "type": "content_block_delta",
            "delta": {"type": "text_delta", "text": "abc"},
        }
        openai = {"choices": [{"index": 0, "delta": {"content": "def"}}]}
        self.assertEqual(proxy.stream_event_parts(anthropic)[0], "abc")
        self.assertEqual(proxy.stream_event_parts(openai)[0], "def")

    def test_the_stream_counters_are_read_from_each_shape(self) -> None:
        start = {"type": "message_start", "message": {"usage": {"input_tokens": 11}}}
        later = {"type": "message_delta", "usage": {"output_tokens": 4}}
        self.assertEqual(proxy.stream_event_parts(start)[1:], (11, None))
        self.assertEqual(proxy.stream_event_parts(later)[1:], (None, 4))
        gemini = {
            "candidates": [{"content": {"parts": [{"text": "g"}]}}],
            "usageMetadata": {"promptTokenCount": 2, "candidatesTokenCount": 1},
        }
        self.assertEqual(proxy.stream_event_parts(gemini), ("g", 2, 1))

    def test_the_account_kind_follows_the_path_shape(self) -> None:
        self.assertEqual(proxy.account_kind_of(True, None), "gateway")
        self.assertEqual(proxy.account_kind_of(False, "https://gw"), "gateway")
        self.assertEqual(proxy.account_kind_of(False, None), "subscription")


if __name__ == "__main__":
    unittest.main()
