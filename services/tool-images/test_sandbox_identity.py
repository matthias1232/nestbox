"""The sandbox user of a tool image is the identity a gateway sandbox runs as.

A gateway (OpenShell) sandbox runs the workload as uid 10001 and refuses an image
whose working directory belongs to another user ("OCI WorkingDir is not usable by
the sandbox identity"). The symptom is not a clear error at build time: the
sandbox boundary starts, applies its Landlock ruleset, is rejected, restarts, and
the create ends with "sandbox boundary received SIGTERM before supervisor
confirmation" after about 90 seconds. The image is the cause, so the image is
what is checked.

The trap this test exists for: an image that creates the account early (because
its installs run as that user) and again later behind an
`id -u <user> >/dev/null || useradd -u 10001` guard. The guard skips the second
creation, the account keeps the uid `useradd` picked by itself (1001 on
node:22-bookworm-slim), and every sandbox of that image fails to start.

Run with:

    python3 -m unittest discover -s services/tool-images -p 'test_*.py'
"""

from __future__ import annotations

import re
import unittest
from pathlib import Path

# The uid a gateway sandbox runs the workload as, and the gid it uses with it.
SANDBOX_UID = "10001"

IMAGES = Path(__file__).resolve().parent


def instructions(text: str) -> list[str]:
    """A Dockerfile as one string per instruction, continuations joined."""
    joined: list[str] = []
    pending = ""
    for raw in text.splitlines():
        line = raw.strip()
        if not pending and (not line or line.startswith("#")):
            continue
        if line.endswith("\\"):
            pending += line[:-1].strip() + " "
            continue
        joined.append((pending + line).strip())
        pending = ""
    if pending:
        joined.append(pending.strip())
    return joined


def sandbox_identity_problems(text: str) -> list[str]:
    """Every way a Dockerfile breaks the sandbox identity contract.

    An image whose final `USER` is not `nestbox` is not a sandbox image (the hub
    and the media server run as their own accounts and never become a workload),
    so it is not checked.
    """
    problems: list[str] = []
    parsed = instructions(text)
    users = [line.split(None, 1)[1].strip() for line in parsed if line.upper().startswith("USER ")]
    if not users or users[-1] != "nestbox":
        return problems
    for line in parsed:
        if not line.upper().startswith("RUN "):
            continue
        body = line.split(None, 1)[1]
        for command in re.split(r"&&|;|\|\|", body):
            words = command.split()
            if not words or not words[0].endswith("useradd"):
                continue
            if "nestbox" not in words:
                continue
            pinned = any(
                word in ("-u", "--uid") and index + 1 < len(words) and words[index + 1] == SANDBOX_UID
                for index, word in enumerate(words)
            ) or any(word in (f"-u{SANDBOX_UID}", f"--uid={SANDBOX_UID}") for word in words)
            if not pinned:
                problems.append(f"a useradd creates nestbox without uid {SANDBOX_UID}: {command.strip()}")
    workdirs = [line.split(None, 1)[1].strip() for line in parsed if line.upper().startswith("WORKDIR ")]
    if not workdirs:
        problems.append("the image has no WORKDIR, so the sandbox has nothing to start in")
    elif not any(workdirs[-1] in line for line in parsed if line.upper().startswith("RUN ")):
        problems.append(f"nothing prepares the working directory {workdirs[-1]} for the sandbox user")
    return problems


class SandboxIdentityTest(unittest.TestCase):
    """Every image Nestbox runs as a gateway sandbox keeps uid 10001."""

    def dockerfiles(self) -> list[Path]:
        return sorted(IMAGES.glob("*/Dockerfile"))

    def test_the_images_under_test_are_the_sandbox_images(self):
        names = {path.parent.name for path in self.dockerfiles()}
        self.assertIn("claude-code", names)
        self.assertIn("hermes", names)
        self.assertIn("openchamber", names)
        self.assertIn("ubuntu-dev", names)

    def test_every_sandbox_image_keeps_the_sandbox_identity(self):
        for path in self.dockerfiles():
            with self.subTest(image=path.parent.name):
                problems = sandbox_identity_problems(path.read_text(encoding="utf-8"))
                self.assertEqual(problems, [], f"{path}: {problems}")

    def test_an_account_created_without_a_uid_is_a_problem(self):
        # The claude-code image as it shipped: nestbox created early, then a
        # guarded `useradd -u 10001` that never ran, so the image had uid 1001.
        text = (
            "FROM node:22-bookworm-slim\n"
            "RUN useradd --create-home --shell /bin/bash nestbox\n"
            "USER nestbox\n"
            "WORKDIR /home/nestbox\n"
            "USER root\n"
            "RUN id -u nestbox >/dev/null 2>&1 || useradd -m -d /home/nestbox -u 10001 -s /bin/bash nestbox \\\n"
            " && install -d -o nestbox -g nestbox /workspace /home/nestbox\n"
            "USER nestbox\n"
            "WORKDIR /workspace\n"
        )
        problems = sandbox_identity_problems(text)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("without uid 10001", problems[0])

    def test_a_pinned_account_is_accepted(self):
        text = (
            "FROM ubuntu:24.04\n"
            "RUN groupadd --gid 10001 nestbox \\\n"
            "    && useradd --create-home --uid 10001 --gid 10001 --shell /bin/bash nestbox\n"
            "USER nestbox\n"
            "WORKDIR /home/nestbox\n"
            "USER root\n"
            'RUN test "$(id -u nestbox)" = "10001"\n'
            "RUN install -d -o nestbox -g nestbox /workspace\n"
            "USER nestbox\n"
            "WORKDIR /workspace\n"
        )
        self.assertEqual(sandbox_identity_problems(text), [])

    def test_an_image_that_is_not_a_sandbox_is_not_checked(self):
        text = "FROM python:3.12\nWORKDIR /app\nUSER mcp\nWORKDIR /app\n"
        self.assertEqual(sandbox_identity_problems(text), [])


if __name__ == "__main__":
    unittest.main()
