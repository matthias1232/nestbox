"""Tests for the pure parts of the SSH door: stream framing and the command line.

`app.ssh_gateway` imports asyncssh lazily, so these run with the standard
library alone, in a container that never had a Docker socket.
"""
from __future__ import annotations

import asyncio
import errno
import io
import os
import shutil
import struct
import subprocess
import tempfile
import time
import unittest

from app import ssh_gateway


def frame(stream: int, payload: bytes) -> bytes:
    return bytes([stream, 0, 0, 0]) + struct.pack(">I", len(payload)) + payload


class DemuxTest(unittest.TestCase):
    def test_splits_stdout_and_stderr(self) -> None:
        data = frame(1, b"hello\n") + frame(2, b"oops\n")
        frames, rest = ssh_gateway.demux(data)
        self.assertEqual(frames, [(1, b"hello\n"), (2, b"oops\n")])
        self.assertEqual(rest, b"")

    def test_keeps_a_frame_that_arrived_in_two_reads(self) -> None:
        data = frame(1, b"abcdef")
        first, rest = ssh_gateway.demux(data[:10])
        self.assertEqual(first, [])
        again, rest = ssh_gateway.demux(rest + data[10:])
        self.assertEqual(again, [(1, b"abcdef")])
        self.assertEqual(rest, b"")

    def test_a_partial_header_is_kept_not_dropped(self) -> None:
        frames, rest = ssh_gateway.demux(b"\x01\x00\x00")
        self.assertEqual(frames, [])
        self.assertEqual(rest, b"\x01\x00\x00")

    def test_an_empty_frame_is_a_frame(self) -> None:
        frames, rest = ssh_gateway.demux(frame(1, b""))
        self.assertEqual(frames, [(1, b"")])
        self.assertEqual(rest, b"")


class ShellCommandTest(unittest.TestCase):
    def test_no_command_is_a_login_shell(self) -> None:
        self.assertEqual(ssh_gateway.shell_command(None), ["bash", "-l"])
        self.assertEqual(ssh_gateway.shell_command(""), ["bash", "-l"])

    def test_a_command_is_one_argument_never_spliced(self) -> None:
        command = 'claude --model "x"; echo $HOME'
        self.assertEqual(ssh_gateway.shell_command(command), ["bash", "-lc", command])


class TmuxTabTest(unittest.TestCase):
    def test_a_plain_login_means_the_shared_ssh_tab(self) -> None:
        self.assertEqual(ssh_gateway.tmux_tab(None), "ssh")
        self.assertEqual(ssh_gateway.tmux_tab(""), "ssh")
        self.assertEqual(ssh_gateway.tmux_tab("   "), "ssh")

    def test_attach_and_tab_name_the_tab_to_join(self) -> None:
        self.assertEqual(ssh_gateway.tmux_tab("attach t-1"), "t-1")
        self.assertEqual(ssh_gateway.tmux_tab("tab t_1"), "t_1")

    def test_anything_else_is_a_command_not_a_tab(self) -> None:
        for command in ("tab x y", "ls -la", "attach ../x", "attach " + "x" * 65, "attach x; rm -rf /"):
            with self.subTest(command=command):
                self.assertIsNone(ssh_gateway.tmux_tab(command))


class ShellCommandWithTmuxTest(unittest.TestCase):
    def test_a_login_lands_in_the_shared_ssh_tab(self) -> None:
        self.assertEqual(
            ssh_gateway.shell_command(None, has_tmux=True),
            ["tmux", "new-session", "-A", "-s", "nestbox-ssh"],
        )

    def test_attach_joins_the_named_tab(self) -> None:
        self.assertEqual(
            ssh_gateway.shell_command("attach t-9", has_tmux=True),
            ["tmux", "new-session", "-A", "-s", "nestbox-t-9"],
        )

    def test_a_command_stays_a_command_even_with_tmux(self) -> None:
        self.assertEqual(ssh_gateway.shell_command("ls -la", has_tmux=True), ["bash", "-lc", "ls -la"])


class HostKeyPathTest(unittest.TestCase):
    def test_the_key_lives_in_the_state_directory(self) -> None:
        self.assertEqual(str(ssh_gateway.host_key_path("/var/lib/x")), "/var/lib/x/ssh_host_ed25519_key")


if __name__ == "__main__":
    unittest.main()


class PasswordTest(unittest.TestCase):
    def entry(self, user="tmp-1", salt="s", password="pw", expires=2_000_000_000):
        import hashlib

        return {"username": user, "salt": salt, "hash": hashlib.sha256(f"{salt}{password}".encode()).hexdigest(), "expires_at": expires}

    def test_the_right_user_and_password_within_the_time(self) -> None:
        self.assertTrue(ssh_gateway.password_matches([self.entry()], "tmp-1", "pw", now=1.0))

    def test_a_wrong_password_a_wrong_user_and_an_expired_login_are_refused(self) -> None:
        entries = [self.entry()]
        self.assertFalse(ssh_gateway.password_matches(entries, "tmp-1", "nope", now=1.0))
        self.assertFalse(ssh_gateway.password_matches(entries, "root", "pw", now=1.0))
        self.assertFalse(ssh_gateway.password_matches(entries, "tmp-1", "pw", now=2_000_000_001))

    def test_no_logins_means_no_password_works(self) -> None:
        self.assertFalse(ssh_gateway.password_matches([], "tmp-1", "pw", now=1.0))


class ClientVanishesTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_terminal_session_ends_when_the_client_disappears(self) -> None:
        import asyncio
        import threading

        from app import ssh_gateway

        release = threading.Event()

        class Sock:
            written: list[bytes] = []

            def read(self, _n: int) -> bytes:
                release.wait(5)  # the shell is idle: nothing arrives until it ends
                return b""

            def write(self, data: bytes) -> None:
                self.written.append(data)
                release.set()  # Ctrl-D ends the shell

        class Run:
            tty = True
            tab = None
            gateway = ""
            bytes_in = bytes_out = 0
            sock = Sock()

            def end_input(self) -> None:
                pass  # a terminal session has no end-of-file

            def close(self) -> None:
                release.set()

        class Stdin:
            async def read(self, _n: int) -> bytes:
                return b""  # the client is gone

        class Process:
            stdin = Stdin()

        await asyncio.wait_for(ssh_gateway._pump(Process(), Run()), 3)
        self.assertIn(b"\x04\x04", Sock.written, "the idle shell is told to end instead of leaking")

    async def test_a_tmux_session_is_only_detached(self) -> None:
        import asyncio
        import threading

        from app import ssh_gateway

        release = threading.Event()

        class Sock:
            written: list[bytes] = []

            def read(self, _n: int) -> bytes:
                release.wait(5)
                return b""

            def write(self, data: bytes) -> None:
                self.written.append(data)

        class Run:
            tty = True
            tab = "ssh"
            gateway = ""
            bytes_in = bytes_out = 0
            sock = Sock()

            def end_input(self) -> None:
                pass

            def close(self) -> None:
                release.set()  # closing the door releases the reader

        class Stdin:
            async def read(self, _n: int) -> bytes:
                return b""

        class Process:
            stdin = Stdin()

        await asyncio.wait_for(ssh_gateway._pump(Process(), Run()), 3)
        self.assertEqual(Sock.written, [], "a tab outlives the connection; nothing is typed into it")


class RecordingRun:
    """A transport that answers from a table and records what it was asked.

    `SandboxFiles` talks to a `run(argv, stdin=None) -> (code, stdout, stderr)`
    callable, so the SFTP rules can be checked without Docker: the recorded argv
    is the statement about what would run inside the sandbox.
    """

    def __init__(self, responses: dict[str, tuple[int, bytes, bytes]] | None = None) -> None:
        self.calls: list[tuple[list[str], bytes | None]] = []
        self.responses = responses or {}
        self.streams: list["RecordingStream"] = []

    def __call__(self, argv: list[str], stdin: bytes | None = None) -> tuple[int, bytes, bytes]:
        self.calls.append((argv, stdin))
        script = argv[2]
        for marker, answer in self.responses.items():
            if marker in script:
                return answer
        return (0, b"", b"")

    def spawn(self, argv: list[str]) -> "RecordingStream":
        self.calls.append((argv, None))
        stream = RecordingStream()
        self.streams.append(stream)
        return stream


class RecordingStream:
    """Stands in for the `cat` that receives an upload."""

    def __init__(self) -> None:
        self.written: list[bytes] = []
        self.closed = False

    def write(self, data: bytes) -> None:
        self.written.append(data)

    def close_stdin(self) -> None:
        self.closed = True

    def wait(self) -> tuple[int, bytes, bytes]:
        return 0, b"", b""


STAT = (0, b"81a4|10|1000|1000|1700000000|1700000000|1700000000|1\n", b"")


class FakeExecIO(io.BytesIO):
    """The hijacked socket of one `docker exec`, with canned framed output."""

    def settimeout(self, _timeout: float | None) -> None:
        return None  # `PtySocket` clears the timeout docker-py copies in

    def shutdown(self, _how: int) -> None:
        return None

    def sendall(self, data: bytes) -> None:
        self.write(data)

    def recv(self, size: int) -> bytes:
        return self.read(size)


class FakeSandboxContainer:
    """The three facts the door asks of a container."""

    name = "nestbox-sandbox-demo"
    id = "c0ffee"
    status = "running"


class FakeDockerClient:
    """The Docker client as `get_container`, `_DockerShell` and `_ExecStream` use it.

    It answers one exec with the framed stdout it was given, so a test can walk
    the whole way from `sftp_factory` to "a command ran inside the sandbox"
    without a Docker socket. Everything else the real client offers is absent on
    purpose: a new call in the door fails here instead of passing silently.
    """

    def __init__(self, stdout: bytes = b"", code: int = 0) -> None:
        self.api = self
        self.containers = self
        self.stdout = stdout
        self.code = code
        self.argv: list[tuple[str, list[str]]] = []

    def get(self, _name: str) -> FakeSandboxContainer:
        return FakeSandboxContainer()

    def list(self, **_filters: object) -> list[FakeSandboxContainer]:
        return []

    def exec_create(self, container_id: str, argv: list[str], **_options: object) -> dict[str, str]:
        self.argv.append((container_id, argv))
        return {"Id": f"exec-{len(self.argv)}"}

    def exec_start(self, _exec_id: str, socket: bool = True) -> FakeExecIO:
        return FakeExecIO(frame(1, self.stdout))

    def exec_inspect(self, _exec_id: str) -> dict[str, int]:
        return {"ExitCode": self.code}


class SftpTransportSeamTest(unittest.TestCase):
    """The door's own transport, not a stand-in: `shell_for` and a fake client."""

    def test_a_docker_sandbox_has_one_callable_transport(self) -> None:
        client = FakeDockerClient(STAT[1])
        shell = ssh_gateway.shell_for(client, FakeSandboxContainer())
        info = ssh_gateway.SandboxFiles(shell).stat("/etc/hosts")

        self.assertEqual(info.st_size, 10, "a file operation reached the sandbox")
        container_id, argv = client.argv[0]
        self.assertEqual(container_id, "c0ffee", "the command runs in the sandbox container")
        self.assertEqual(argv[:4], ["sh", "-c", argv[2], "sh"])
        self.assertIn("stat", argv[2])

    def test_the_streaming_half_of_the_transport_is_reachable_next_to_run(self) -> None:
        client = FakeDockerClient(STAT[1])
        shell = ssh_gateway.shell_for(client, FakeSandboxContainer())
        files = ssh_gateway.SandboxFiles(shell.run, shell.spawn)

        self.assertEqual(files.stat("/etc/hosts").st_size, 10)
        stream = files.open_stream("/etc/hosts", 0)
        stream.close_stdin()
        self.assertEqual(stream.wait()[0], 0)


class SftpPathsTest(unittest.TestCase):
    def test_a_path_is_an_argument_and_never_part_of_the_script(self) -> None:
        run = RecordingRun({"stat": STAT})
        files = ssh_gateway.SandboxFiles(run)
        files.stat("a b; rm -rf /tmp/x")

        argv, _ = run.calls[0]
        self.assertEqual(argv[:4], ["sh", "-c", argv[2], "sh"])
        self.assertEqual(argv[4], "a b; rm -rf /tmp/x")
        self.assertEqual(argv[2].count("$1"), 1)
        self.assertNotIn("rm -rf", argv[2], "the name must not become part of the script")

    def test_a_stat_line_becomes_mode_size_and_times(self) -> None:
        run = RecordingRun({"stat": STAT})
        info = ssh_gateway.SandboxFiles(run).stat("x")
        self.assertEqual(info.st_size, 10)
        self.assertEqual(info.st_uid, 1000)
        self.assertEqual(info.st_mtime, 1700000000)
        self.assertTrue(info.st_mode & 0o100000, "a regular file keeps its type bits")

    def test_lstat_asks_stat_not_to_follow_the_link(self) -> None:
        run = RecordingRun({"stat": STAT})
        ssh_gateway.SandboxFiles(run).stat("x", follow=False)
        self.assertIn("stat -c", run.calls[0][0][2])
        self.assertNotIn("-L", run.calls[0][0][2])

    def test_a_missing_file_is_a_missing_file(self) -> None:
        run = RecordingRun({"stat": (1, b"", b"stat: cannot statx 'x': No such file or directory")})
        with self.assertRaises(FileNotFoundError):
            ssh_gateway.SandboxFiles(run).stat("x")

    def test_a_refusal_is_a_permission_error(self) -> None:
        run = RecordingRun({"ls": (1, b"", b"ls: cannot open directory 'x': Permission denied")})
        with self.assertRaises(PermissionError):
            ssh_gateway.SandboxFiles(run).listdir("x")

    def test_listdir_drops_the_empty_tail(self) -> None:
        run = RecordingRun({"ls": (0, b"a\nb c\n\n", b"")})
        self.assertEqual(ssh_gateway.SandboxFiles(run).listdir("."), ["a", "b c"])


class SftpReadTest(unittest.TestCase):
    def test_a_read_is_whole_blocks_and_an_asked_for_slice(self) -> None:
        block = ssh_gateway.SFTP_BLOCK
        payload = b"x" * block * 2
        run = RecordingRun({"dd": (0, payload, b"")})
        data = ssh_gateway.SandboxFiles(run).read("f", block + 10, 100)

        script = run.calls[0][0][2]
        self.assertIn(f"bs={block}", script)
        self.assertIn("skip=1", script)
        self.assertIn("count=1", script)
        self.assertEqual(data, payload[10:110])

    def test_a_zero_length_read_touches_nothing(self) -> None:
        run = RecordingRun()
        self.assertEqual(ssh_gateway.SandboxFiles(run).read("f", 5, 0), b"")
        self.assertEqual(run.calls, [])


class SftpWriteTest(unittest.TestCase):
    def test_an_upload_streams_through_one_positioned_dd(self) -> None:
        run = RecordingRun()
        handle = ssh_gateway._OpenFile(ssh_gateway.SandboxFiles(run), "/w", False, True, False)
        handle.write(b"abc")
        handle.write(b"def")
        handle.close()

        scripts = [argv[2] for argv, _ in run.calls]
        self.assertEqual(len(scripts), 1, "both chunks go into one process")
        self.assertTrue(scripts[0].startswith('dd of="$1"'), scripts[0])
        self.assertIn("conv=notrunc", scripts[0], "an open without FXF_TRUNC must not truncate")
        stream = run.streams[0]
        self.assertEqual(stream.written, [b"abc", b"def"])
        self.assertTrue(stream.closed)

    def test_a_seek_backwards_is_a_positioned_write(self) -> None:
        run = RecordingRun()
        handle = ssh_gateway._OpenFile(ssh_gateway.SandboxFiles(run), "/w", False, True, False)
        handle.write(b"abcdef")
        handle.seek(1)
        handle.write(b"XY")
        handle.close()

        scripts = [argv[2] for argv, _ in run.calls]
        self.assertTrue(any("dd of=" in script for script in scripts), scripts)
        written = [stdin for argv, stdin in run.calls if stdin is not None]
        self.assertEqual(written, [b"XY"])

    def test_a_jump_forward_is_refused_above_the_stated_limit(self) -> None:
        run = RecordingRun()
        handle = ssh_gateway._OpenFile(ssh_gateway.SandboxFiles(run), "/w", False, True, False)
        handle.write(b"start")
        handle.seek(2 * ssh_gateway.MAX_WRITE_GAP)
        with self.assertRaises(OSError) as raised:
            handle.write(b"far away")
        handle.close()

        self.assertEqual(raised.exception.errno, errno.EFBIG)
        self.assertIn("gap", str(raised.exception))
        self.assertEqual(run.streams[0].written, [b"start"], "the gap was not padded in memory")

    def test_a_jump_forward_within_the_limit_starts_a_stream_at_that_byte(self) -> None:
        run = RecordingRun()
        handle = ssh_gateway._OpenFile(ssh_gateway.SandboxFiles(run), "/w", False, True, False)
        handle.write(b"ab")
        handle.seek(5)
        handle.write(b"z")
        handle.close()

        self.assertEqual(len(run.streams), 2, "the writer moved instead of buffering the hole")
        self.assertEqual(run.streams[1].written, [b"\x00" * 5, b"z"])

    def test_a_reader_refuses_to_write_and_a_writer_refuses_to_read(self) -> None:
        files = ssh_gateway.SandboxFiles(RecordingRun())
        with self.assertRaises(PermissionError):
            ssh_gateway._OpenFile(files, "/r", True, False, False).write(b"x")
        with self.assertRaises(PermissionError):
            ssh_gateway._OpenFile(files, "/w", False, True, False).read(10)


class SftpTreeTest(unittest.TestCase):
    def test_mkdir_applies_the_mode_the_client_asked_for(self) -> None:
        run = RecordingRun()
        ssh_gateway.SandboxFiles(run).mkdir("d", 0o750)
        self.assertEqual([argv[2] for argv, _ in run.calls], ['mkdir -- "$1"', 'chmod 750 -- "$1"'])

    def test_a_chown_the_user_cannot_do_does_not_fail_the_setstat(self) -> None:
        class Attrs:
            size = None
            permissions = 0o644
            uid = 0
            gid = 0
            mtime = 1700000000

        run = RecordingRun(
            {
                "chmod": (0, b"", b""),
                "chown": (1, b"", b"chown: Operation not permitted"),
                "touch": (0, b"", b""),
            }
        )
        ssh_gateway.SandboxFiles(run).setstat("f", Attrs())
        self.assertEqual(len(run.calls), 3)


try:  # the SFTP protocol test needs the SSH library; the rest runs without it
    import asyncssh
except ImportError:  # pragma: no cover - the runner image always has it
    asyncssh = None


class LocalShell:
    """The same `run`/`spawn` contract as the real transports, on this machine.

    It exists so the SFTP server can be spoken to by a real `sftp` client in a
    test: the protocol, the path handling and the file operations are the ones
    the door uses, only the "inside the sandbox" part is this host.
    """

    def __call__(self, argv: list[str], stdin: bytes | None = None) -> tuple[int, bytes, bytes]:
        return self.run(argv, stdin)

    def run(self, argv: list[str], stdin: bytes | None = None) -> tuple[int, bytes, bytes]:
        done = subprocess.run(argv, input=stdin or b"", capture_output=True, check=False)
        return done.returncode, done.stdout, done.stderr

    def spawn(self, argv: list[str]) -> "LocalStream":
        process = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        return LocalStream(process)


class LocalStream:
    def __init__(self, process: subprocess.Popen) -> None:
        self._process = process

    def write(self, data: bytes) -> None:
        self._process.stdin.write(data)
        self._process.stdin.flush()

    def close_stdin(self) -> None:
        pass  # `communicate` below closes the pipe after flushing it

    def wait(self) -> tuple[int, bytes, bytes]:
        out, err = self._process.communicate()
        return self._process.returncode, out, err


class SftpFileBytesTest(unittest.TestCase):
    """What the file itself holds, with the same transport on a local directory.

    The commands are the ones the door runs, only the "inside the sandbox" part
    is this host, so a byte-for-byte answer here is a byte-for-byte answer there.
    """

    def setUp(self) -> None:
        self.root = tempfile.mkdtemp(prefix="nestbox-sftp-")
        self.addCleanup(shutil.rmtree, self.root, True)
        self.files = ssh_gateway.SandboxFiles(LocalShell())
        self.path = os.path.join(self.root, "upload.bin")

    def bytes_on_disk(self) -> bytes:
        with open(self.path, "rb") as stream:
            return stream.read()

    def test_a_resumed_upload_keeps_the_prefix_byte_for_byte(self) -> None:
        prefix = bytes(range(256)) * 400  # 102 400 bytes, the part that arrived
        with open(self.path, "wb") as stream:
            stream.write(prefix)

        resumed = ssh_gateway._OpenFile(self.files, self.path, False, True, False)
        resumed.seek(len(prefix) - 10)
        resumed.write(b"RESUMED")
        resumed.close()

        got = self.bytes_on_disk()
        self.assertEqual(len(got), len(prefix), "a resumed upload does not cut the file")
        self.assertEqual(
            got[: len(prefix) - 10], prefix[: len(prefix) - 10], "the prefix is unchanged, byte for byte"
        )
        self.assertEqual(got[len(prefix) - 10 :], b"RESUMED" + prefix[len(prefix) - 3 :])

    def test_an_open_without_truncation_keeps_the_tail(self) -> None:
        with open(self.path, "wb") as stream:
            stream.write(b"AAAAAAAAAA")

        handle = ssh_gateway._OpenFile(self.files, self.path, False, True, False)
        handle.write(b"BB")
        handle.close()

        self.assertEqual(self.bytes_on_disk(), b"BBAAAAAAAA", "only FXF_TRUNC truncates")

    def test_an_append_write_goes_to_the_end_whatever_offset_the_client_sent(self) -> None:
        with open(self.path, "wb") as stream:
            stream.write(b"HEAD")

        handle = ssh_gateway._OpenFile(self.files, self.path, False, True, True)
        handle.write(b"TAIL")  # FXF_APPEND, so the client's offset 0 means the end
        handle.close()

        self.assertEqual(self.bytes_on_disk(), b"HEADTAIL")

    def test_a_write_behind_the_end_leaves_a_hole_of_the_right_size(self) -> None:
        handle = ssh_gateway._OpenFile(self.files, self.path, False, True, False)
        handle.seek(1000)
        handle.write(b"END")
        handle.close()

        got = self.bytes_on_disk()
        self.assertEqual(len(got), 1003)
        self.assertEqual(got[:1000], b"\x00" * 1000, "the gap is a hole, and reads as zeros")
        self.assertEqual(got[1000:], b"END")


@unittest.skipUnless(asyncssh, "asyncssh is not installed here")
class SftpFactoryTest(unittest.IsolatedAsyncioTestCase):
    async def test_the_factory_of_the_door_reaches_the_sandbox_with_its_command(self) -> None:
        client = FakeDockerClient(STAT[1])
        factory = ssh_gateway.sftp_factory(client, "demo")

        server = factory(object())  # the channel is not read on this path
        attrs = await server.stat(b"/etc/hosts")

        self.assertEqual(attrs.size, 10, "the SFTP server answered from the sandbox")
        container_id, argv = client.argv[0]
        self.assertEqual(container_id, "c0ffee")
        self.assertIn("stat", argv[2], "one short command inside the sandbox")


@unittest.skipUnless(asyncssh, "asyncssh is not installed here")
class SftpLoopTest(unittest.IsolatedAsyncioTestCase):
    async def test_a_slow_read_does_not_hold_the_event_loop(self) -> None:
        class SlowFile:
            """A read that blocks its thread, as `dd` does on a large file."""

            def seek(self, _offset: int) -> None:
                return None

            def read(self, _size: int) -> bytes:
                time.sleep(0.2)
                return b"x"

        server = ssh_gateway.sftp_server_class(ssh_gateway.SandboxFiles(RecordingRun()))(object())
        order: list[str] = []

        async def transfer() -> bytes:
            data = await server.read(SlowFile(), 0, 1)
            order.append("read")
            return data

        async def other_work() -> None:
            for _ in range(4):
                await asyncio.sleep(0.02)
            order.append("ticks")

        data, _ = await asyncio.gather(transfer(), other_work())
        self.assertEqual(data, b"x")
        self.assertEqual(
            order, ["ticks", "read"], "the loop served another coroutine while the read was in a thread"
        )


@unittest.skipUnless(asyncssh, "asyncssh is not installed here")
class SftpProtocolTest(unittest.IsolatedAsyncioTestCase):
    def test_the_door_builds_a_usable_sftp_factory(self) -> None:
        factory = ssh_gateway.sftp_factory(None, "demo")
        self.assertTrue(callable(factory), "asyncssh needs a callable that takes the channel")

    async def test_a_real_sftp_client_puts_gets_lists_and_renames(self) -> None:
        root = tempfile.mkdtemp(prefix="nestbox-sftp-")
        self.addCleanup(shutil.rmtree, root, True)
        files = ssh_gateway.SandboxFiles(LocalShell())

        class Door(asyncssh.SSHServer):
            def begin_auth(self, _username: str) -> bool:
                return False

        listener = await asyncssh.listen(
            "127.0.0.1",
            0,
            server_factory=Door,
            server_host_keys=[asyncssh.generate_private_key("ssh-ed25519")],
            sftp_factory=ssh_gateway.sftp_server_class(files),
            encoding=None,
        )
        self.addAsyncCleanup(listener.close)

        async with asyncssh.connect(
            "127.0.0.1", listener.get_port(), known_hosts=None, username="nestbox"
        ) as connection:
            async with connection.start_sftp_client() as sftp:
                target = os.path.join(root, "drop", "note.txt")
                await sftp.makedirs(os.path.dirname(target))
                payload = b"line one\n" + bytes(range(256)) * 400
                async with sftp.open(target, "wb") as handle:
                    await handle.write(payload)

                async with sftp.open(target, "rb") as handle:
                    got = await handle.read()
                self.assertEqual(got, payload, "a write followed by a read is the same bytes")

                names = [entry if isinstance(entry, str) else entry.filename
                         for entry in await sftp.listdir(os.path.dirname(target))]
                self.assertEqual(names, ["note.txt"])

                info = await sftp.stat(target)
                self.assertEqual(info.size, len(payload))

                renamed = os.path.join(root, "drop", "renamed.txt")
                await sftp.rename(target, renamed)
                self.assertTrue(os.path.exists(renamed))

                await sftp.remove(renamed)
                self.assertFalse(os.path.exists(renamed))
