"""The SSH door into a sandbox.

Sandbox images carry no `sshd`, and giving every image one would mean a daemon,
host keys, capabilities and a user database inside each sandbox. Instead the
runner *is* the SSH server for the port a sandbox was given: a key-authenticated
`ssh -p <port> nestbox@<node>` lands in `docker exec` of the same sandbox, with a
real PTY when the client asks for one. That covers an interactive shell,
`ssh host <command>` (so `ssh host claude` works), and agent CLIs that only need a
terminal.

What it is **not**: a port-forwarding server. `-L`, `-R` and `-D` are refused,
so this door cannot be used to tunnel traffic around the egress policy. It does
serve the `sftp` subsystem (`WinSCP`, `FileZilla`, `sftp`), scoped to the sandbox
user: every SFTP operation is one short command run as the container's own user,
so a copy can reach exactly what a shell in the sandbox can reach and nothing on
the runner's own filesystem. VS Code Remote-SSH still needs a tunnelled server
and is therefore not supported. Legacy `scp -O` works when the image has `scp`,
because it is only a command run inside the sandbox (`scp -t`), the same as
typing it in a shell.

Authentication is public-key only. The authorised keys are the sandbox's own
public key (the pair the control plane generated), delivered with the forward
set; the private half never reaches the runner.

Where a login *lands* is tmux, so that SSH and the browser terminal are two
windows on the same work: a plain login joins the shared session `nestbox-ssh`,
`ssh -p <port> nestbox@<node> attach <tab>` joins the browser tab `<tab>`, and a
dropped connection only detaches from tmux instead of ending the shell.
"""
from __future__ import annotations
from app.workload import get_container, list_workloads, sandbox_name

import asyncio
import errno
import hashlib
import hmac
import logging
import os
import re
import socket as socketlib
import struct
import subprocess
import time
from pathlib import Path
from typing import Any

logger = logging.getLogger("nestbox.runner.ssh")

CONTAINER_PREFIX = "nestbox-sandbox-"
READ_CHUNK = 65_536
SSH_USER = "nestbox"
TERM_ENV = {"LANG": "C.UTF-8"}
# A tab name is also a tmux session name, so it is the same shape the browser
# terminal is held to: short, ASCII, no path and no shell metacharacter.
TAB_RE = re.compile(r"^[A-Za-z0-9_-]{1,64}$")


def demux(buffer: bytes) -> tuple[list[tuple[int, bytes]], bytes]:
    """Split Docker's multiplexed exec stream into `(stream, payload)` frames.

    Without a TTY, Docker prefixes every chunk with an 8-byte header: one byte
    for the stream (1 stdout, 2 stderr), three zero bytes, and a big-endian
    length. A chunk can arrive split anywhere, so what is left over is returned
    and joined to the next read.
    """
    frames: list[tuple[int, bytes]] = []
    offset = 0
    while len(buffer) - offset >= 8:
        stream = buffer[offset]
        (length,) = struct.unpack(">I", buffer[offset + 4 : offset + 8])
        end = offset + 8 + length
        if len(buffer) < end:
            break
        frames.append((stream, buffer[offset + 8 : end]))
        offset = end
    return frames, buffer[offset:]


def password_matches(credentials: list[dict[str, Any]], username: str, password: str, now: float | None = None) -> bool:
    """Whether `username`/`password` is a temporary login that is still good.

    The control plane stores `sha256(salt || password)` and sends only that; the
    password is never here. The expiry is checked on every attempt against this
    machine's clock, so a login ends on time even if the control plane is gone.
    Every entry is compared, so the time taken does not say which user names exist.
    """
    moment = time.time() if now is None else now
    ok = False
    for entry in credentials:
        digest = hashlib.sha256(f"{entry.get('salt', '')}{password}".encode()).hexdigest()
        same = hmac.compare_digest(digest, str(entry.get("hash", "")))
        if same and entry.get("username") == username and float(entry.get("expires_at", 0)) > moment:
            ok = True
    return ok


def tmux_tab(command: str | None) -> str | None:
    """The tmux tab an SSH login asks for: none = the shared 'ssh' tab; 'attach X' / 'tab X' = X."""
    if not command or not command.strip():
        return "ssh"
    parts = command.split()
    if len(parts) == 2 and parts[0] in ("attach", "tab") and TAB_RE.match(parts[1]):
        return parts[1]
    return None


def shell_command(command: str | None, has_tmux: bool = False) -> list[str]:
    """The argument vector for one SSH session; never a spliced shell string.

    With tmux in the image a login is a *tab* rather than a shell: `-A` attaches
    to the tab when it exists and creates it otherwise, so the browser terminal
    and a second SSH client share one session. Without tmux (an older image)
    the login is an ordinary shell, and a requested command always stays a
    command: only the bare login and `attach`/`tab` are turned into a tab.
    """
    tab = tmux_tab(command) if has_tmux else None
    if tab:
        return ["tmux", "new-session", "-A", "-s", f"nestbox-{tab}"]
    if command:
        return ["bash", "-lc", command]
    return ["bash", "-l"]


def host_key_path(state_dir: str) -> Path:
    return Path(state_dir) / "ssh_host_ed25519_key"


def ensure_host_key(state_dir: str) -> Path:
    """Create the runner's SSH host key once and keep it across restarts.

    A new key at every start would make every client warn about a changed host
    key, which teaches people to ignore that warning.
    """
    import asyncssh

    path = host_key_path(state_dir)
    if path.exists():
        return path
    path.parent.mkdir(parents=True, exist_ok=True)
    key = asyncssh.generate_private_key("ssh-ed25519", comment="nestbox-runner")
    key.write_private_key(str(path))
    os.chmod(path, 0o600)
    return path


_FINGERPRINTS: dict[str, tuple[float, str]] = {}


def host_key_fingerprint(state_dir: str) -> str:
    """The fingerprint of the key the door presents, as clients print it.

    `SHA256:…`, the same string `ssh` shows on its first-connect prompt, so the
    Access tab can show what to expect before anyone connects. The key itself
    never leaves the runner. Cached per file mtime, because the forward report
    that carries it is read on every console poll.
    """
    import asyncssh

    path = ensure_host_key(state_dir)
    stamp = path.stat().st_mtime
    cached = _FINGERPRINTS.get(str(path))
    if cached and cached[0] == stamp:
        return cached[1]
    key = asyncssh.read_private_key(str(path))
    fingerprint = key.get_fingerprint("sha256")
    _FINGERPRINTS[str(path)] = (stamp, fingerprint)
    return fingerprint


class _Exec:
    """One shell of a sandbox, as a byte stream.

    A Docker sandbox is a `docker exec`. A gateway (OpenShell) sandbox goes
    through `openshell sandbox exec --tty`, so the shell has the proxy, the CA
    and the boundary the agent has (see `gateway_exec.py`); a `docker exec`
    there would run outside that boundary and be a different machine.
    """

    def __init__(self, client: Any, sandbox: str, command: str | None, tty: bool, size: tuple[int, int]):
        from app.terminal import PtySocket
        from app.workload import openshell_name

        container = get_container(client, sandbox)
        if container.status != "running":
            raise RuntimeError(f"sandbox '{sandbox}' is {container.status}, not running")
        self._client = client
        self.bytes_in = 0
        self.bytes_out = 0
        self.tty = tty
        # tmux is what makes an SSH login land in a tab the browser terminal
        # shares, so it is only worth a container round-trip for a terminal.
        has_tmux = False
        if tty:
            code, _ = container.exec_run(["sh", "-c", "command -v tmux >/dev/null"], stdout=False, stderr=False)
            has_tmux = code == 0
        self.tab = tmux_tab(command) if has_tmux else None
        argv = shell_command(command, has_tmux)
        self.gateway = openshell_name(container.name) or ""
        if self.gateway:
            from app.gateway_exec import GatewayPty

            self._gateway: Any = GatewayPty.open_command(self.gateway, argv)
            self.exec_id = ""
            self.sock: Any = self._gateway
        else:
            self._gateway = None
            created = client.api.exec_create(
                container.id,
                argv,
                tty=tty,
                stdin=True,
                stdout=True,
                stderr=True,
                environment={**TERM_ENV, "TERM": "xterm-256color"} if tty else TERM_ENV,
            )
            self.exec_id = created["Id"]
            self.sock = PtySocket(client.api.exec_start(self.exec_id, tty=tty, socket=True))
        if tty:
            self.resize(*size)

    def resize(self, cols: int, rows: int) -> None:
        if self.gateway:
            self._gateway.resize(cols, rows)
            return
        self._client.api.exec_resize(self.exec_id, height=max(rows, 1), width=max(cols, 1))

    def end_input(self) -> None:
        """Tell the command that the client sent its last byte.

        A pipe ends with a half-close. A PTY has no half-close, so the byte a
        terminal means by "end of input" is Ctrl-D (a gateway sandbox pipes a
        non-terminal command through a PTY, so it needs that form too).
        """
        if self.tty:
            return  # a terminal session is ended by `_pump`, not by an end-of-file
        if self.gateway:
            self.sock.write(b"\x04")
            return
        try:
            self.sock._socket.shutdown(1)  # SHUT_WR
        except OSError:
            pass

    def exit_code(self) -> int:
        # The gateway CLI is a local process talking to a PTY and reports no exit
        # status for what ran inside; a detached terminal ends cleanly.
        if self.gateway:
            return 0
        info = self._client.api.exec_inspect(self.exec_id)
        code = info.get("ExitCode")
        return int(code) if code is not None else 0

    def close(self) -> None:
        self.sock.close()


async def _pump(process: Any, run: _Exec) -> None:
    """Move bytes both ways until the command or the client ends."""
    import asyncssh

    async def to_client() -> None:
        pending = b""
        while True:
            chunk = await asyncio.to_thread(run.sock.read, READ_CHUNK)
            if not chunk:
                return
            run.bytes_out += len(chunk)
            # A PTY carries one bare stream, and so does the gateway CLI (stdout
            # and stderr arrive together); only a plain `docker exec` without a
            # TTY frames its two streams with Docker's 8-byte headers.
            if run.tty or run.gateway:
                process.stdout.write(chunk)
                continue
            pending += chunk
            frames, pending = demux(pending)
            for stream, payload in frames:
                (process.stderr if stream == 2 else process.stdout).write(payload)

    async def to_sandbox() -> None:
        while True:
            try:
                data = await process.stdin.read(READ_CHUNK)
            except asyncssh.TerminalSizeChanged as change:
                await asyncio.to_thread(run.resize, change.width, change.height)
                continue
            except (asyncssh.BreakReceived, asyncssh.SignalReceived):
                continue
            if not data:
                # The client closed its input: end the command's stdin so it can
                # finish. A terminal session is ended by the wait below.
                await asyncio.to_thread(run.end_input)
                return
            run.bytes_in += len(data)
            await asyncio.to_thread(run.sock.write, data)

    reader = asyncio.create_task(to_client())
    writer = asyncio.create_task(to_sandbox())
    try:
        if run.tty:
            # A terminal ends when either side does. If the client vanished first (a dropped
            # network, a closed PuTTY window) nothing would ever end the shell, `reader` would
            # wait on it for ever, and the session and its `bash` would leak. Ctrl-D twice ends
            # an idle shell; closing the socket releases the reader either way.
            await asyncio.wait({reader, writer}, return_when=asyncio.FIRST_COMPLETED)
            if not reader.done():
                if run.tab is None:
                    # No tmux, so the shell is the session: a dropped client must not
                    # leave an orphan `bash` behind. With a tab, closing the door is
                    # the whole point — the session keeps running for the next login.
                    try:
                        await asyncio.to_thread(run.sock.write, b"\x04\x04")
                    except Exception:  # noqa: BLE001 - the shell may already be gone
                        pass
                run.close()
                reader.cancel()
        else:
            await reader
    finally:
        writer.cancel()
        reader.cancel()


def make_process_handler(client: Any, sandbox: str):
    async def handle(process: Any) -> None:
        peer = process.get_extra_info("peername")
        tty = process.get_terminal_type() is not None
        command = process.command
        logger.info("ssh session for %s from %s (tty=%s, command=%s)", sandbox, peer, tty, bool(command))
        cols, rows, _, _ = process.get_terminal_size() if tty else (80, 24, 0, 0)
        try:
            run = await asyncio.to_thread(_Exec, client, sandbox, command, tty, (cols or 80, rows or 24))
        except Exception as failure:  # noqa: BLE001 - every cause ends the session with a sentence
            process.stderr.write(f"nestbox: {failure}\r\n".encode())
            process.exit(1)
            return
        # Who, when, how long and how many bytes go to the control plane's audit
        # table; what was typed or printed never does. The tab says which window
        # of the sandbox the login joined.
        from app.telemetry_shipper import post_json

        opened = await asyncio.to_thread(
            post_json, "/api/v1/internal/ssh-sessions", {"event": "open", "sandbox": sandbox, "tab": run.tab}
        )
        session_id = (opened or {}).get("session_id")
        reason = "user"
        try:
            await _pump(process, run)
            process.exit(await asyncio.to_thread(run.exit_code))
        except Exception:  # noqa: BLE001
            logger.exception("ssh session for %s ended with an error", sandbox)
            reason = "error"
            process.exit(1)
        finally:
            run.close()
            logger.info("ssh session for %s closed", sandbox)
            if session_id:
                await asyncio.to_thread(
                    post_json,
                    "/api/v1/internal/ssh-sessions",
                    {"event": "close", "sandbox": sandbox, "session_id": session_id, "reason": reason,
                     "bytes_in": run.bytes_in, "bytes_out": run.bytes_out},
                )

    return handle


async def serve(
    *,
    client: Any,
    sandbox: str,
    bind: str,
    port: int,
    keys_for: Any,
    host_key: Path,
    credentials_for: Any = lambda _sandbox: [],
) -> Any:
    """Start an SSH listener on `port` that opens `sandbox`.

    `keys_for(sandbox)` returns the current authorised-keys text each time a
    client connects, so a rotated key applies to the next login without
    restarting the listener.
    """
    import asyncssh

    class Door(asyncssh.SSHServer):
        def connection_made(self, conn: Any) -> None:
            self._conn = conn

        def begin_auth(self, username: str) -> bool:
            # `True` means "authentication is required". Returning `False` would
            # accept the connection without it, so every path returns `True`
            # and a wrong user simply gets an empty key list.
            text = keys_for(sandbox) if username == SSH_USER else ""
            self._conn.set_authorized_keys(asyncssh.import_authorized_keys(text))
            return True

        def public_key_auth_supported(self) -> bool:
            return True

        def password_auth_supported(self) -> bool:
            # Only a still-valid temporary login passes `validate_password`; with
            # none issued every attempt fails, so offering it costs nothing.
            return True

        async def validate_password(self, username: str, password: str) -> bool:
            good = password_matches(credentials_for(sandbox), username, password)
            if not good:
                # Slows a guesser without making a typo painful.
                await asyncio.sleep(1.0)
            logger.info("password login for %s as %s: %s", sandbox, username, "accepted" if good else "refused")
            return good

        def kbdint_auth_supported(self) -> bool:
            return False

    return await asyncssh.listen(
        bind,
        port,
        server_factory=Door,
        server_host_keys=[str(host_key)],
        process_factory=make_process_handler(client, sandbox),
        encoding=None,
        agent_forwarding=False,
        x11_forwarding=False,
        allow_pty=True,
        # A dead client is noticed within a minute instead of never.
        keepalive_interval=20,
        keepalive_count_max=3,
        line_editor=False,
        # The subsystem, not a tunnel: files of this one sandbox, as its own user.
        sftp_factory=sftp_factory(client, sandbox),
        # `-L`/`-R`/`-D` are refused because `Door` does not override
        # `connection_requested` or `server_requested`, whose default is to say
        # no. This door opens a shell and a file transfer, not a tunnel around
        # the egress policy.
    )


# ---------------------------------------------------------------------------
# SFTP: copying files, as the sandbox user
# ---------------------------------------------------------------------------
#
# The sandbox images carry no sshd and no sftp-server, so there is nothing to
# hand the subsystem to. Instead every SFTP call becomes one short command in
# the container — `stat`, `ls`, `dd`, `mkdir`, … — run through the same exec path
# the shell uses. That keeps the scope exactly the shell's scope: the container's
# own user, its own view of the filesystem, and never the runner's files.

SFTP_BLOCK = 65_536
# A client may jump forward inside one handle — a sparse file, or a client that
# retries with the wrong offset. A small hole is a position for `dd` and costs
# nothing; a jump of many gigabytes is a broken transfer, not a file to fill, so
# it is refused instead of written or buffered. Stated here because a caller has
# to be able to predict the refusal.
MAX_WRITE_GAP = 16 * SFTP_BLOCK


class _ExecStream:
    """The raw stdio of one `docker exec`, without its 8-byte frame headers."""

    def __init__(self, client: Any, exec_id: str, socketio: Any) -> None:
        from app.terminal import PtySocket

        self._client = client
        self._id = exec_id
        self._stream = PtySocket(socketio)
        self._raw = getattr(self._stream, "_socket", None)
        self._rest = b""
        self.output = bytearray()
        self.errors = bytearray()

    def write(self, data: bytes) -> None:
        self._stream.write(data)

    def close_stdin(self) -> None:
        closer = getattr(self._raw, "shutdown", None)
        if closer is not None:
            try:
                closer(socketlib.SHUT_WR)
            except OSError:
                pass

    def _read_to_end(self) -> None:
        while True:
            chunk = self._stream.read()
            if not chunk:
                return
            frames, self._rest = demux(self._rest + chunk)
            for kind, payload in frames:
                if kind == 1:
                    self.output += payload
                elif kind == 2:
                    self.errors += payload

    def wait(self) -> tuple[int, bytes, bytes]:
        self.close_stdin()
        try:
            self._read_to_end()
        finally:
            self._stream.close()
        code = self._client.api.exec_inspect(self._id).get("ExitCode")
        return (code if isinstance(code, int) else 1), bytes(self.output), bytes(self.errors)

    def communicate(self, stdin: bytes | None = None) -> tuple[int, bytes, bytes]:
        if stdin:
            self.write(stdin)
        return self.wait()


class _ProcessStream:
    """The raw stdio of one `openshell sandbox exec --no-tty` process."""

    def __init__(self, process: subprocess.Popen) -> None:
        self._process = process

    def write(self, data: bytes) -> None:
        self._process.stdin.write(data)
        self._process.stdin.flush()

    def close_stdin(self) -> None:
        # The EOF is sent by `communicate` below: closing the buffer here and
        # then flushing it again inside `communicate` raises on some Pythons.
        return None

    def wait(self) -> tuple[int, bytes, bytes]:
        out, err = self._process.communicate()
        return self._process.returncode, out, err

    def communicate(self, stdin: bytes | None = None) -> tuple[int, bytes, bytes]:
        out, err = self._process.communicate(input=stdin)
        return self._process.returncode, out, err


class _DockerShell:
    """Runs commands inside a Docker sandbox, binary-safe in both directions."""

    def __init__(self, client: Any, container: Any) -> None:
        self._client = client
        self._container = container

    def __call__(self, argv: list[str], stdin: bytes | None = None) -> tuple[int, bytes, bytes]:
        """The shell is itself the transport, so `SandboxFiles(shell)` works."""
        return self.run(argv, stdin)

    def spawn(self, argv: list[str]) -> _ExecStream:
        created = self._client.api.exec_create(
            self._container.id, argv, stdin=True, stdout=True, stderr=True
        )
        socketio = self._client.api.exec_start(created["Id"], socket=True)
        return _ExecStream(self._client, created["Id"], socketio)

    def run(self, argv: list[str], stdin: bytes | None = None) -> tuple[int, bytes, bytes]:
        return self.spawn(argv).communicate(stdin)


class _GatewayShell:
    """Runs commands inside a gateway sandbox through the OpenShell CLI."""

    def __init__(self, name: str) -> None:
        self._name = name

    def __call__(self, argv: list[str], stdin: bytes | None = None) -> tuple[int, bytes, bytes]:
        """The shell is itself the transport, so `SandboxFiles(shell)` works."""
        return self.run(argv, stdin)

    def _args(self, argv: list[str], timeout: int) -> list[str]:
        from app import openshell_backend as osh

        return [
            osh.CLI, "sandbox", "exec", "-n", self._name, "--no-tty",
            "--timeout", str(timeout), "--", *argv,
        ]

    def spawn(self, argv: list[str], timeout: int = 60) -> _ProcessStream:
        process = subprocess.Popen(  # noqa: S603 - fixed argv, nothing is spliced
            self._args(argv, timeout),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        return _ProcessStream(process)

    def run(self, argv: list[str], stdin: bytes | None = None, timeout: int = 60) -> tuple[int, bytes, bytes]:
        return self.spawn(argv, timeout).communicate(stdin)


def shell_for(client: Any, container: Any) -> Any:
    """The transport for file operations: the gateway's CLI, or Docker."""
    from app.workload import openshell_name

    gateway = openshell_name(container.name)
    return _GatewayShell(gateway) if gateway else _DockerShell(client, container)

def run_in_sandbox(
    client: Any,
    container: Any,
    argv: list[str],
    stdin: bytes | None = None,
    timeout: int = 60,
) -> tuple[int, bytes, bytes]:
    """Run one argv in a sandbox and return `(exit code, stdout, stderr)`.

    The exec endpoint uses this when a value must not appear in the argument
    vector — the proxy credential of ADR 0075 — because both transports here
    can feed stdin. The ordinary case stays on `container.exec_run`, which is
    one call less.
    """
    from app.workload import openshell_name

    gateway = openshell_name(container.name)
    if gateway:
        return _GatewayShell(gateway).run(argv, stdin, timeout=timeout)
    return _DockerShell(client, container).run(argv, stdin)


def _oserror(err: bytes, path: str) -> OSError:
    """Turn the shell's one-line complaint into the error SFTP has a status for."""
    text = err.decode("utf-8", "replace").strip().lower()
    if "no such file" in text or "not found" in text:
        return FileNotFoundError(2, "No such file or directory", path)
    if "permission denied" in text:
        return PermissionError(13, "Permission denied", path)
    if "not a directory" in text:
        return NotADirectoryError(20, "Not a directory", path)
    if "is a directory" in text:
        return IsADirectoryError(21, "Is a directory", path)
    if "file exists" in text or "already exists" in text:
        return FileExistsError(17, "File exists", path)
    if "directory not empty" in text:
        return OSError(39, "Directory not empty", path)
    return OSError(5, text[:200] or "the file operation failed", path)


def _stat_result(raw: bytes, path: str) -> os.stat_result:
    """Parse one `stat -c '%f|%s|%u|%g|%Y|%X|%Z|%h'` line."""
    fields = raw.decode("utf-8", "replace").strip().split("|")
    if len(fields) != 8:
        raise OSError(5, "the sandbox could not stat the path", path)
    mode, size, uid, gid, mtime, atime, ctime, nlink = fields
    return os.stat_result(
        (
            int(mode, 16),
            0,
            0,
            int(nlink or 1),
            int(uid),
            int(gid),
            int(size),
            int(atime),
            int(mtime),
            int(ctime),
        )
    )


class SandboxFiles:
    """File operations of one sandbox, as the sandbox user.

    `run(argv, stdin=None) -> (exit_code, stdout, stderr)` is the transport, so
    this class has no Docker in it and its tests record the commands instead of
    running them. Paths travel as argv words and are referenced as `"$1"` in the
    script, which is what makes a name with a space, a quote or a `$` harmless.

    `spawn(argv)` is the second half of the same transport: the long-running
    writer an upload streams into. It is passed next to `run` by
    `sftp_factory` (`SandboxFiles(shell.run, shell.spawn)`) and defaults to a
    `spawn` attribute on `run`, so a test transport can be one callable object.
    """

    def __init__(self, run: Any, spawn: Any = None) -> None:
        self._run = run
        self._spawn = spawn if spawn is not None else getattr(run, "spawn", None)

    def _shell(self, script: str, *args: str, stdin: bytes | None = None) -> tuple[int, bytes, bytes]:
        return self._run(["sh", "-c", script, "sh", *args], stdin=stdin)

    def _must(self, script: str, *args: str, stdin: bytes | None = None) -> bytes:
        code, out, err = self._shell(script, *args, stdin=stdin)
        if code != 0:
            raise _oserror(err, args[0] if args else "")
        return out

    # -- reading ------------------------------------------------------------------------
    def realpath(self, path: str) -> str:
        out = self._must('readlink -f -- "$1"', path)
        return out.decode("utf-8", "surrogateescape").strip() or path

    def stat(self, path: str, follow: bool = True) -> os.stat_result:
        flag = "-L " if follow else ""
        raw = self._must(f'stat {flag}-c "%f|%s|%u|%g|%Y|%X|%Z|%h" -- "$1"', path)
        return _stat_result(raw, path)

    def listdir(self, path: str) -> list[str]:
        out = self._must('ls -1A -- "$1"', path)
        text = out.decode("utf-8", "surrogateescape")
        return [name for name in text.split("\n") if name]

    def readlink(self, path: str) -> str:
        out = self._must('readlink -- "$1"', path)
        return out.decode("utf-8", "surrogateescape").strip()

    def read(self, path: str, offset: int, size: int) -> bytes:
        """Read `size` bytes at `offset`, with one `dd` over whole blocks."""
        if size <= 0:
            return b""
        first = offset // SFTP_BLOCK
        inside = offset % SFTP_BLOCK
        blocks = max(1, -(-(inside + size) // SFTP_BLOCK))
        raw = self._must(
            f'dd if="$1" bs={SFTP_BLOCK} skip={first} count={blocks} 2>/dev/null', path
        )
        return raw[inside : inside + size]

    # -- writing ------------------------------------------------------------------------
    def create(self, path: str) -> None:
        """Create an empty file when it is missing, without truncating one."""
        self._must(': >> "$1"', path)

    def truncate(self, path: str, size: int = 0) -> None:
        if size == 0:
            self._must(': > "$1"', path)
        else:
            self._must(f'truncate -s {int(size)} -- "$1"', path)

    def write(self, path: str, offset: int, data: bytes) -> int:
        """Write at an arbitrary offset; the fallback for a seek backwards."""
        self._must(f'dd of="$1" bs=1 seek={int(offset)} conv=notrunc 2>/dev/null', path, stdin=data)
        return len(data)

    def open_stream(self, path: str, offset: int = 0) -> Any:
        """A long-running writer that starts at `offset` and never truncates.

        The command is a positioned `dd` with `conv=notrunc`, so an existing
        file keeps every byte the upload does not overwrite: truncation happens
        only for `FXF_TRUNC`, in `truncate`. `dd` seeks by whole blocks, so the
        partial block at `offset` is read back and replayed through the stream;
        everything before `offset` stays as it is, whether it is data or a hole.
        """
        spawn = self._spawn
        if spawn is None:  # a test transport that only records commands
            raise OSError(5, "this transport cannot stream")
        first = offset // SFTP_BLOCK
        inside = offset % SFTP_BLOCK
        prefix = b""
        if inside:
            try:
                prefix = self.read(path, first * SFTP_BLOCK, inside)
            except OSError:
                # A new file, or one this user cannot read back: the block
                # prefix is a hole. `dd` itself still reports a real refusal.
                prefix = b""
            prefix += b"\x00" * (inside - len(prefix))
        stream = spawn(["sh", "-c", f'dd of="$1" bs={SFTP_BLOCK} seek={first} conv=notrunc 2>/dev/null', "sh", path])
        if prefix:
            stream.write(prefix)
        return stream

    # -- changing the tree --------------------------------------------------------------
    def mkdir(self, path: str, mode: int | None = None) -> None:
        self._must('mkdir -- "$1"', path)
        if mode:
            self._must(f'chmod {int(mode) & 0o7777:o} -- "$1"', path)

    def rmdir(self, path: str) -> None:
        self._must('rmdir -- "$1"', path)

    def remove(self, path: str) -> None:
        self._must('rm -f -- "$1"', path)

    def rename(self, old: str, new: str) -> None:
        self._must('mv -f -- "$1" "$2"', old, new)

    def symlink(self, target: str, link: str) -> None:
        self._must('ln -s -- "$1" "$2"', target, link)

    def link(self, old: str, new: str) -> None:
        self._must('ln -- "$1" "$2"', old, new)

    def setstat(self, path: str, attrs: Any) -> None:
        """Apply the attributes a client sent, one short command each."""
        if attrs.size is not None:
            self.truncate(path, int(attrs.size))
        if attrs.permissions is not None:
            self._must(f'chmod {int(attrs.permissions) & 0o7777:o} -- "$1"', path)
        if attrs.uid is not None or attrs.gid is not None:
            uid = -1 if attrs.uid is None else int(attrs.uid)
            gid = -1 if attrs.gid is None else int(attrs.gid)
            # Best effort: the sandbox user may not own the file, and a client's
            # uid/gid is not a reason to fail an upload that otherwise worked.
            self._shell(f'chown {uid}:{gid} -- "$1"', path)
        if attrs.mtime is not None:
            self._must(f'touch -a -m -d @{int(attrs.mtime)} -- "$1"', path)


class _OpenFile:
    """An open file on the far side: a handle, not a local descriptor.

    A write that follows the previous one goes into one long-running `dd`, so a
    normal upload costs one process instead of one per chunk. The stream is
    opened with `conv=notrunc` at the byte it writes at, so opening an existing
    file never destroys what is already there: only `FXF_TRUNC` truncates, and
    `open()` does that once. A resumed upload (`WinSCP`, `sftp reput`) therefore
    keeps its prefix byte for byte.

    A write behind the stream (a retried chunk) is a positioned `dd`: slower,
    correct. A jump forward starts a new stream at the new offset, which leaves
    a hole instead of a zero buffer in memory; a jump larger than
    `MAX_WRITE_GAP` is refused, because a client that skips gigabytes at once is
    a broken transfer and this handle runs in the shared runner.
    """

    def __init__(self, files: SandboxFiles, path: str, readable: bool, writable: bool, append: bool) -> None:
        self.files = files
        self.path = path
        self._readable = readable
        self._writable = writable
        self._append = append
        self._offset = 0
        self._stream: Any = None
        # The byte the open stream writes next; only meaningful while one is open.
        self._position = 0

    def seek(self, offset: int, whence: int = 0) -> int:
        self._offset = offset if whence == 0 else self._offset
        return self._offset

    def tell(self) -> int:
        return self._offset

    def read(self, size: int = -1) -> bytes:
        if not self._readable:
            raise PermissionError(13, "the file was opened for writing", self.path)
        wanted = 16 * SFTP_BLOCK if size is None or size < 0 else size
        data = self.files.read(self.path, self._offset, wanted)
        self._offset += len(data)
        return data

    def write(self, data: bytes) -> int:
        """Write at the current position, without ever truncating the file."""
        if not self._writable:
            raise PermissionError(13, "the file was opened for reading", self.path)
        if self._append:
            # FXF_APPEND means "at the end", whatever offset the client sent.
            if self._stream is None:
                self._position = self.files.stat(self.path, True).st_size
                self._stream = self.files.open_stream(self.path, self._position)
            self._stream.write(data)
            self._offset = self._position = self._position + len(data)
            return len(data)
        if self._stream is not None and self._offset < self._position:
            # A retried chunk: put it where it belongs and leave the stream
            # where it is, so the next in-order write continues behind it.
            self.files.write(self.path, self._offset, data)
        else:
            if self._stream is not None and self._offset > self._position:
                gap = self._offset - self._position
                if gap > MAX_WRITE_GAP:
                    raise OSError(
                        errno.EFBIG,
                        f"a jump of {gap} bytes is more than this door writes in one hole "
                        f"({MAX_WRITE_GAP} bytes); send the bytes before the gap first",
                        self.path,
                    )
                # A jump: end this stream; the next one starts exactly here and
                # the bytes in between become a hole on disk, not a buffer.
                self._finish_stream()
            if self._stream is None:
                self._stream = self.files.open_stream(self.path, self._offset)
                self._position = self._offset
            self._stream.write(data)
            self._position = self._offset + len(data)
        self._offset += len(data)
        return len(data)

    def flush(self) -> None:
        return None

    def _finish_stream(self) -> None:
        """End the open writer and let `dd` report; a non-zero exit is logged."""
        stream, self._stream = self._stream, None
        if stream is None:
            return
        stream.close_stdin()
        code, _out, err = stream.wait()
        if code != 0:
            logger.warning("sftp write to %s ended with %s: %s", self.path, code, err[:200])

    def close(self) -> None:
        self._finish_stream()


def sftp_factory(client: Any, sandbox: str) -> Any:
    """The `sftp` subsystem of the door for one sandbox.

    A new transport per channel, because the container can be recreated between
    two connections. Both halves of that transport come from the one
    `shell_for` object — `run` for a command, `spawn` for an open upload — so
    there is a single seam between the file operations and the runtime.
    `asyncssh` is imported lazily: the pure helpers above stay importable in a
    test container that never had it.
    """
    from app.workload import get_container

    def factory(chan: Any) -> Any:
        container = get_container(client, sandbox)
        shell = shell_for(client, container)
        return sftp_server_class(SandboxFiles(shell.run, shell.spawn))(chan)

    return factory


def sftp_server_class(files: SandboxFiles) -> Any:
    """The SFTPServer subclass that serves one `SandboxFiles`.

    Every method a client can reach is overridden on purpose: asyncssh's defaults
    touch the *local* filesystem, which here would be the runner's own. Taking the
    file operations as an argument also lets a test speak real SFTP to a local
    directory without Docker.
    """
    import asyncssh

    class SandboxSftp(asyncssh.SFTPServer):
        def __init__(self, chan: Any) -> None:
            super().__init__(chan)
            self.files = files

        @staticmethod
        def _text(path: bytes) -> str:
            return path.decode("utf-8", "surrogateescape")

        @staticmethod
        def _bytes(path: str) -> bytes:
            return path.encode("utf-8", "surrogateescape")

        @staticmethod
        def _attrs(info: os.stat_result) -> Any:
            """The one conversion from a stat result to what SFTP sends."""
            kind = info.st_mode & 0o170000
            file_type = {
                0o100000: asyncssh.FILEXFER_TYPE_REGULAR,
                0o040000: asyncssh.FILEXFER_TYPE_DIRECTORY,
                0o120000: asyncssh.FILEXFER_TYPE_SYMLINK,
            }.get(kind, asyncssh.FILEXFER_TYPE_SPECIAL)
            return asyncssh.SFTPAttrs(
                type=file_type,
                size=info.st_size,
                uid=info.st_uid,
                gid=info.st_gid,
                permissions=info.st_mode,
                atime=int(info.st_atime),
                mtime=int(info.st_mtime),
                nlink=info.st_nlink,
            )

        # Reading attributes -----------------------------------------------------------
        async def realpath(self, path: bytes) -> bytes:
            return self._bytes(await asyncio.to_thread(self.files.realpath, self._text(path)))

        async def stat(self, path: bytes) -> Any:
            info = await asyncio.to_thread(self.files.stat, self._text(path), True)
            return self._attrs(info)

        async def lstat(self, path: bytes) -> Any:
            info = await asyncio.to_thread(self.files.stat, self._text(path), False)
            return self._attrs(info)

        async def fstat(self, file_obj: Any) -> Any:
            info = await asyncio.to_thread(self.files.stat, file_obj.path, True)
            return self._attrs(info)

        async def setstat(self, path: bytes, attrs: Any) -> None:
            await asyncio.to_thread(self.files.setstat, self._text(path), attrs)

        async def fsetstat(self, file_obj: Any, attrs: Any) -> None:
            await asyncio.to_thread(self.files.setstat, file_obj.path, attrs)

        async def lsetstat(self, path: bytes, attrs: Any) -> None:
            await asyncio.to_thread(self.files.setstat, self._text(path), attrs)

        async def statvfs(self, path: bytes) -> Any:
            raise asyncssh.SFTPError(asyncssh.FX_OP_UNSUPPORTED, "disk usage is not read through this door")

        async def fstatvfs(self, file_obj: Any) -> Any:
            raise asyncssh.SFTPError(asyncssh.FX_OP_UNSUPPORTED, "disk usage is not read through this door")

        async def listdir(self, path: bytes) -> list[bytes]:
            names = await asyncio.to_thread(self.files.listdir, self._text(path))
            return [self._bytes(name) for name in names]

        async def readlink(self, path: bytes) -> bytes:
            return self._bytes(await asyncio.to_thread(self.files.readlink, self._text(path)))

        # Opening and transferring -----------------------------------------------------
        async def open(self, path: bytes, pflags: int, attrs: Any) -> Any:
            files = self.files
            local = self._text(path)
            try:
                await asyncio.to_thread(files.stat, local, True)
                exists = True
            except FileNotFoundError:
                exists = False
            if not exists:
                if not pflags & asyncssh.FXF_CREAT:
                    raise asyncssh.SFTPError(asyncssh.FX_NO_SUCH_FILE, "no such file")
                await asyncio.to_thread(files.create, local)
            elif pflags & asyncssh.FXF_EXCL:
                raise asyncssh.SFTPError(asyncssh.FX_FAILURE, "file already exists")
            if pflags & asyncssh.FXF_TRUNC:
                await asyncio.to_thread(files.truncate, local, 0)
            writable = bool(pflags & asyncssh.FXF_WRITE)
            readable = bool(pflags & asyncssh.FXF_READ) or not writable
            handle = _OpenFile(files, local, readable, writable, bool(pflags & asyncssh.FXF_APPEND))
            if writable and attrs.permissions is not None:
                await asyncio.to_thread(files.setstat, local, attrs)
            return handle

        async def open56(self, path: bytes, desired_access: int, flags: int, attrs: Any) -> Any:
            """SFTPv5+ open: the same file, translated to the v3 flags."""
            pflags = 0
            if desired_access & asyncssh.ACE4_READ_DATA:
                pflags |= asyncssh.FXF_READ
            if desired_access & asyncssh.ACE4_WRITE_DATA:
                pflags |= asyncssh.FXF_WRITE
            if desired_access & asyncssh.ACE4_APPEND_DATA or flags & asyncssh.FXF_APPEND_DATA:
                pflags |= asyncssh.FXF_APPEND
            disposition = flags & asyncssh.FXF_ACCESS_DISPOSITION
            if disposition in (asyncssh.FXF_CREATE_NEW, asyncssh.FXF_CREATE_TRUNCATE, asyncssh.FXF_OPEN_OR_CREATE):
                pflags |= asyncssh.FXF_CREAT
            if disposition == asyncssh.FXF_CREATE_NEW:
                pflags |= asyncssh.FXF_EXCL
            if disposition in (asyncssh.FXF_CREATE_TRUNCATE, asyncssh.FXF_TRUNCATE_EXISTING):
                pflags |= asyncssh.FXF_TRUNC
            return await self.open(path, pflags, attrs)

        # One request, one thread: the read and the write are a `dd` or a `cat`
        # inside the sandbox, and the loop they would block also carries every
        # terminal and every desktop of this runner. asyncssh awaits these three
        # when a subclass defines them, so leaving them to its defaults would put
        # the whole transfer on that loop.
        async def read(self, file_obj: Any, offset: int, size: int) -> bytes:
            """Read at `offset` off the event loop."""
            def deliver() -> bytes:
                file_obj.seek(offset)
                return file_obj.read(size)

            return await asyncio.to_thread(deliver)

        async def write(self, file_obj: Any, offset: int, data: bytes) -> int:
            """Write at `offset` off the event loop."""
            def store() -> int:
                file_obj.seek(offset)
                return file_obj.write(data)

            return await asyncio.to_thread(store)

        async def close(self, file_obj: Any) -> None:
            """Close off the event loop, because that is where the last write waits."""
            await asyncio.to_thread(file_obj.close)

        async def remove(self, path: bytes) -> None:
            await asyncio.to_thread(self.files.remove, self._text(path))

        async def rename(self, oldpath: bytes, newpath: bytes) -> None:
            await asyncio.to_thread(self.files.rename, self._text(oldpath), self._text(newpath))

        async def posix_rename(self, oldpath: bytes, newpath: bytes) -> None:
            await self.rename(oldpath, newpath)

        async def mkdir(self, path: bytes, attrs: Any) -> None:
            await asyncio.to_thread(self.files.mkdir, self._text(path), attrs.permissions)

        async def rmdir(self, path: bytes) -> None:
            await asyncio.to_thread(self.files.rmdir, self._text(path))

        async def symlink(self, oldpath: bytes, newpath: bytes) -> None:
            await asyncio.to_thread(self.files.symlink, self._text(oldpath), self._text(newpath))

        async def link(self, oldpath: bytes, newpath: bytes) -> None:
            await asyncio.to_thread(self.files.link, self._text(oldpath), self._text(newpath))

    return SandboxSftp
