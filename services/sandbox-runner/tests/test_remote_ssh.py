"""Tests for the remote SSH adapter, without a machine to reach.

`app.remote_ssh` imports FastAPI, asyncssh and pydantic at module scope, and only
pydantic is guaranteed on a machine that just wants to run this test. The two
stand-ins below are install only if the real packages are missing, so the module
under test is always the real file.

What is worth testing here is the part that can corrupt a command: how an
environment value is quoted for the shell it is pasted into, and which keys are
refused. The SSH call itself is one library call and is not re-implemented.

The jump host (ADR 0072) is the one exception: which host is dialled first, which
key each hop gets and that the jump is handed to asyncssh as the tunnel are facts
this side decides, so the library call is replaced and inspected.
"""
from __future__ import annotations

import asyncio
import sys
import types
import unittest
from unittest import mock

# --- framework stand-ins, only when the real ones are absent --------------


try:
    import asyncssh  # noqa: F401
except ModuleNotFoundError:  # pragma: no cover - the runner image has it
    _asyncssh = types.ModuleType("asyncssh")

    class _Error(Exception):
        """Stand-in for the library's base error."""

    _asyncssh.Error = _Error
    _asyncssh.import_private_key = lambda _text: object()
    _asyncssh.connect = None
    sys.modules["asyncssh"] = _asyncssh

try:
    import fastapi  # noqa: F401
except ModuleNotFoundError:  # pragma: no cover - the runner image has it
    _fastapi = types.ModuleType("fastapi")

    class _HTTPException(Exception):
        """Stand-in carrying the status the real exception would answer with."""

        def __init__(self, status_code: int, detail: str = "") -> None:
            super().__init__(detail)
            self.status_code = status_code
            self.detail = detail

    class _APIRouter:
        def post(self, _path: str):
            return lambda handler: handler

    _fastapi.APIRouter = _APIRouter
    _fastapi.HTTPException = _HTTPException
    sys.modules["fastapi"] = _fastapi

try:
    import pydantic  # noqa: F401
except ModuleNotFoundError:  # pragma: no cover - the runner image has it
    _pydantic = types.ModuleType("pydantic")

    class _Field:
        """Stand-in for a field declaration with a default."""

        def __init__(self, default=None, **_bounds) -> None:
            self.default = default

    class _BaseModel:
        """Stand-in that takes the fields as keywords and keeps them."""

        def __init__(self, **values) -> None:
            for name in dir(type(self)):
                if not name.startswith("_") and hasattr(getattr(type(self), name), "default"):
                    setattr(self, name, values.get(name, getattr(type(self), name).default))
            for name, value in values.items():
                setattr(self, name, value)

    _pydantic.BaseModel = _BaseModel
    _pydantic.Field = _Field
    sys.modules["pydantic"] = _pydantic

from app import remote_ssh  # noqa: E402  (after the stand-ins, on purpose)


class EnvPrefixTests(unittest.TestCase):
    def test_a_quote_in_a_value_is_escaped_for_the_shell(self):
        self.assertEqual(remote_ssh.env_prefix({"NB_X": "a'b"}), "export NB_X='a'\\''b'\n")

    def test_a_value_with_a_dollar_and_a_newline_stays_literal(self):
        text = remote_ssh.env_prefix({"NB_X": "$HOME\nline two"})
        self.assertEqual(text, "export NB_X='$HOME\nline two'\n")

    def test_several_keys_keep_their_order(self):
        text = remote_ssh.env_prefix({"NB_A": "1", "NB_B": "2"})
        self.assertEqual(text.splitlines(), ["export NB_A='1'", "export NB_B='2'"])

    def test_an_empty_env_is_empty_text(self):
        self.assertEqual(remote_ssh.env_prefix({}), "")

    def test_a_key_that_is_not_a_shell_name_is_refused(self):
        for bad in ("nb_x", "1X", "A;B", "A-B", "", "A B", "A\nB"):
            with self.assertRaises(ValueError, msg=bad):
                remote_ssh.env_prefix({bad: "v"})


class SshRunRequestTests(unittest.TestCase):
    def test_a_password_or_a_key_is_required(self):
        body = remote_ssh.SshRun(host="192.0.2.10", script="true")
        with self.assertRaises(remote_ssh.HTTPException) as raised:
            asyncio.run(remote_ssh.ssh_run(body))
        self.assertEqual(raised.exception.status_code, 422)

    def test_a_bad_environment_key_is_a_422_and_not_a_500(self):
        body = remote_ssh.SshRun(host="192.0.2.10", password="x", script="true", env={"A;B": "v"})
        with self.assertRaises(remote_ssh.HTTPException) as raised:
            asyncio.run(remote_ssh.ssh_run(body))
        self.assertEqual(raised.exception.status_code, 422)


class _FakeConnect:
    """What `asyncssh.connect(...)` answers with: awaitable and a context manager.

    The route awaits the jump host (`jump = await connect(...)`) and enters the
    target (`async with connect(...)`), so the stand-in supports both the way the
    library does.
    """

    def __init__(self, connection: "_FakeConnection") -> None:
        self.connection = connection

    def __await__(self):
        async def resolve() -> "_FakeConnection":
            return self.connection

        return resolve().__await__()

    async def __aenter__(self) -> "_FakeConnection":
        return self.connection

    async def __aexit__(self, *_exc: object) -> None:
        self.connection.close()


class _FakeConnection:
    """The part of an asyncssh connection the route uses."""

    def __init__(self, host: str) -> None:
        self.host = host
        self.closed = False
        self.script = ""

    async def run(self, _command: str, input: str = "", check: bool = False) -> types.SimpleNamespace:
        self.script = input
        return types.SimpleNamespace(stdout="ok\n", stderr="", exit_status=0)

    def close(self) -> None:
        self.closed = True

    async def wait_closed(self) -> None:
        pass


class JumpHostTests(unittest.IsolatedAsyncioTestCase):
    """A node behind its gateway is reached through the gateway, not around it."""

    def setUp(self) -> None:
        self.connections: list[_FakeConnection] = []
        self.calls: list[dict] = []
        self.imported: list[str] = []

        def connect(host: str, **kwargs: object) -> _FakeConnect:
            self.calls.append({"host": host, **kwargs})
            connection = _FakeConnection(host)
            self.connections.append(connection)
            return _FakeConnect(connection)

        def import_private_key(text: str) -> str:
            self.imported.append(text)
            return f"parsed:{text}"

        self.patches = [
            mock.patch.object(remote_ssh.asyncssh, "connect", connect),
            mock.patch.object(remote_ssh.asyncssh, "import_private_key", import_private_key),
        ]
        for patch in self.patches:
            patch.start()

    def tearDown(self) -> None:
        for patch in self.patches:
            patch.stop()

    def body(self, **overrides: object) -> "remote_ssh.SshRun":
        values: dict = {
            "host": "10.77.9.2",
            "user": "nestbox-admin",
            "private_key": "TARGET-KEY",
            "script": "id\n",
        }
        values.update(overrides)
        return remote_ssh.SshRun(**values)

    async def test_a_jump_host_is_the_tunnel_and_the_target_is_dialled_from_it(self) -> None:
        answer = await remote_ssh.ssh_run(
            self.body(jump=remote_ssh.JumpHost(host="gw.example.net"))
        )

        self.assertEqual(answer["exit_code"], 0)
        self.assertEqual([call["host"] for call in self.calls], ["gw.example.net", "10.77.9.2"])
        jump, target = self.connections
        self.assertEqual(target.script, "id\n")
        self.assertIs(self.calls[1]["tunnel"], jump, "the jump is the tunnel, not a copied command")
        self.assertTrue(jump.closed, "the jump host is closed after the run")

    async def test_the_jump_and_the_target_each_get_their_own_key(self) -> None:
        await remote_ssh.ssh_run(
            self.body(jump=remote_ssh.JumpHost(host="gw", private_key="JUMP-KEY"))
        )

        jump_call, target_call = self.calls
        self.assertEqual(jump_call["client_keys"], ["parsed:JUMP-KEY"])
        self.assertEqual(target_call["client_keys"], ["parsed:TARGET-KEY"])

    async def test_a_bad_key_is_refused_without_echoing_it(self) -> None:
        def refuse(_text: str) -> str:
            raise ValueError("not a key")

        with mock.patch.object(remote_ssh.asyncssh, "import_private_key", refuse):
            with self.assertRaises(remote_ssh.HTTPException) as raised:
                await remote_ssh.ssh_run(self.body(private_key="SECRET-MATERIAL"))
        self.assertEqual(raised.exception.status_code, 422)
        self.assertNotIn("SECRET-MATERIAL", str(raised.exception.detail))

    async def test_a_failed_connection_answers_the_type_only(self) -> None:
        def connect(host: str, **_kwargs: object) -> _FakeConnect:
            if host == "10.77.9.2":
                raise OSError("no route to 10.77.9.2 as user nestbox-admin")
            return _FakeConnect(_FakeConnection(host))

        with mock.patch.object(remote_ssh.asyncssh, "connect", connect):
            with self.assertRaises(remote_ssh.HTTPException) as raised:
                await remote_ssh.ssh_run(self.body(jump=remote_ssh.JumpHost(host="gw")))
        self.assertEqual(raised.exception.status_code, 502)
        self.assertNotIn("10.77.9.2", str(raised.exception.detail))
        self.assertNotIn("nestbox-admin", str(raised.exception.detail))


if __name__ == "__main__":
    unittest.main()
