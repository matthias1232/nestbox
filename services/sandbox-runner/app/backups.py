"""Backups of persistent roots: a gzip tar per backup, checked before it is trusted.

A root is a directory under the persistent base; a backup is one `<id>.tar.gz` under the
backup base. Two rules carry the safety:

* **Paths are validated against their base, twice.** The control plane derives them, and
  this module checks again that a root path is under the persistent base and an archive
  path is under the backup base, because a path that came over HTTP is a path to refuse
  when it points elsewhere.
* **A restore verifies, then extracts safely.** The SHA-256 recorded at backup time must
  match before anything is written, and the extraction refuses absolute names, `..`,
  links that leave the root and device files. With `replace`, what is there now is moved
  aside (never deleted) so a wrong restore can be undone by hand.
"""
from __future__ import annotations

import hashlib
import os
import shutil
import subprocess
import tarfile
import time
import uuid
from datetime import datetime, timezone
from pathlib import Path

from fastapi import APIRouter, HTTPException
from pydantic import BaseModel, Field

router = APIRouter()

PERSISTENT_BASE = os.path.realpath(os.getenv("NESTBOX_PERSISTENT_BASE", "/var/lib/nestbox/persistent"))
BACKUP_BASE = os.path.realpath(os.getenv("NESTBOX_BACKUP_BASE", "/var/lib/nestbox/backups"))


def _inside(path: str, base: str) -> bool:
    real = os.path.realpath(path)
    return real == base or real.startswith(base + os.sep)


def _root(path: str) -> str:
    real = os.path.realpath(path)
    if real == PERSISTENT_BASE or not _inside(real, PERSISTENT_BASE):
        raise HTTPException(422, "the root is outside the persistent base")
    return real


def _archive(backup_id: str) -> str:
    try:
        uuid.UUID(backup_id)
    except ValueError as exc:
        raise HTTPException(422, "a backup id is a uuid") from exc
    return os.path.join(BACKUP_BASE, f"{backup_id}.tar.gz")


def sha256_of(path: str) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def create_archive(root: str, archive: str) -> int:
    """Write `root` into `archive`; returns the archive size."""
    os.makedirs(os.path.dirname(archive), exist_ok=True)
    partial = archive + ".partial"
    with tarfile.open(partial, "w:gz") as tar:
        for entry in sorted(os.listdir(root)):
            tar.add(os.path.join(root, entry), arcname=entry, recursive=True)
    os.replace(partial, archive)
    return os.path.getsize(archive)


def _safe(member: tarfile.TarInfo, root: str) -> bool:
    name = member.name
    if name.startswith("/") or ".." in Path(name).parts:
        return False
    if member.isdev() or member.isfifo():
        return False
    target = os.path.realpath(os.path.join(root, name))
    if not (target == root or target.startswith(root + os.sep)):
        return False
    if member.issym() or member.islnk():
        link = member.linkname
        resolved = os.path.realpath(os.path.join(os.path.dirname(target), link)) if not link.startswith("/") else os.path.realpath(link)
        if not (resolved == root or resolved.startswith(root + os.sep)):
            return False
    return True


def extract_archive(archive: str, root: str) -> int:
    """Extract into `root`, refusing anything that would leave it. Returns file count."""
    count = 0
    with tarfile.open(archive, "r:gz") as tar:
        members = tar.getmembers()
        for member in members:
            if not _safe(member, root):
                raise HTTPException(422, f"the archive holds an unsafe entry: {member.name}")
        for member in members:
            tar.extract(member, root, filter="data")
            count += 1
    return count


class BackupRequest(BaseModel):
    root_path: str
    backup_id: str

def root_usage_bytes(path: str) -> int:
    """Bytes in a directory tree, counted by `du` on this node.

    The control plane measures a folder by asking the node that holds it; it never walks a
    path itself. A missing folder is zero bytes, which is a fact about existence, not a leak.
    """
    if not os.path.isdir(path):
        return 0
    result = subprocess.run(
        ["du", "-sb", "--", path], capture_output=True, text=True, timeout=300, check=False
    )
    if result.returncode != 0:
        raise HTTPException(500, f"du failed on that root: {result.stderr.strip()}")
    try:
        return int(result.stdout.split()[0])
    except (IndexError, ValueError) as exc:
        raise HTTPException(500, "du returned no size") from exc

def root_changed_since(path: str, since: datetime) -> bool:
    """Whether any entry under a folder was written after `since`.

    `find -newermt` stops at the first hit, so this is cheap on a folder that changed and
    linear only when nothing did. A folder that is gone has nothing to lose.
    """
    if not os.path.isdir(path):
        return False
    stamp = since.astimezone(timezone.utc).strftime("%Y-%m-%d %H:%M:%S.%f UTC")
    result = subprocess.run(
        ["find", path, "-newermt", stamp, "-print", "-quit"],
        capture_output=True,
        text=True,
        timeout=300,
        check=False,
    )
    if result.returncode != 0:
        raise HTTPException(500, f"find failed on that root: {result.stderr.strip()}")
    return bool(result.stdout.strip())


def purge_root(path: str) -> bool:
    """Delete one root directory on this node; a folder that is gone is not an error.

    The caller passes a path that `_root` already checked against the persistent base,
    exactly like the measuring and change checks, so a stored path cannot reach outside
    it. Idempotent on purpose: a delete that is retried after a partial failure must not
    fail on the work the previous attempt finished. Returns whether the folder existed.
    """
    if not os.path.exists(path):
        return False
    if not os.path.isdir(path):
        raise HTTPException(422, "the root path is not a directory")
    try:
        shutil.rmtree(path)
    except OSError as exc:
        raise HTTPException(500, f"the root could not be removed: {exc}") from exc
    return True


@router.post("/v1/backups")
def create_backup(body: BackupRequest) -> dict[str, object]:
    root = _root(body.root_path)
    if not os.path.isdir(root):
        raise HTTPException(404, "the root directory does not exist")
    archive = _archive(body.backup_id)
    try:
        size = create_archive(root, archive)
    except OSError as exc:
        raise HTTPException(500, f"the backup could not be written: {exc}") from exc
    return {"backup_id": body.backup_id, "bytes": size, "sha256": sha256_of(archive)}


class RestoreRequest(BaseModel):
    root_path: str
    sha256: str = Field(pattern=r"^[0-9a-f]{64}$")
    replace: bool = False


@router.post("/v1/backups/{backup_id}/restore")
def restore_backup(backup_id: str, body: RestoreRequest) -> dict[str, object]:
    archive = _archive(backup_id)
    if not os.path.isfile(archive):
        raise HTTPException(404, "the archive is not on this node")
    if sha256_of(archive) != body.sha256:
        raise HTTPException(409, "the archive does not match its recorded checksum; nothing was restored")
    root = _root(body.root_path)
    os.makedirs(root, exist_ok=True)
    moved_to = None
    if body.replace and os.listdir(root):
        moved_to = os.path.join(BACKUP_BASE, f"replaced-{int(time.time())}-{backup_id[:8]}")
        os.makedirs(moved_to, exist_ok=True)
        for entry in os.listdir(root):
            shutil.move(os.path.join(root, entry), os.path.join(moved_to, entry))
    try:
        files = extract_archive(archive, root)
    except HTTPException:
        raise
    except (tarfile.TarError, OSError) as exc:
        raise HTTPException(500, f"the restore failed: {exc}") from exc
    return {"restored": files, "previous_content_kept_at": moved_to}


@router.delete("/v1/backups/{backup_id}")
def delete_backup(backup_id: str) -> dict[str, object]:
    archive = _archive(backup_id)
    existed = os.path.isfile(archive)
    if existed:
        os.unlink(archive)
    return {"deleted": existed}

class RootPathRequest(BaseModel):
    root_path: str = Field(min_length=1, max_length=400)

@router.post("/v1/roots/usage")
def root_usage(body: RootPathRequest) -> dict[str, object]:
    """Measure one persistent root for the control plane's usage column (A14)."""
    path = _root(body.root_path)
    return {"root_path": path, "bytes": root_usage_bytes(path)}

class ChangedRequest(BaseModel):
    root_path: str = Field(min_length=1, max_length=400)
    since: datetime

@router.post("/v1/roots/changed")
def root_changed(body: ChangedRequest) -> dict[str, object]:
    """Say whether a root's data moved after a point in time, before a node is deleted (A14)."""
    path = _root(body.root_path)
    return {"root_path": path, "changed": root_changed_since(path, body.since)}


@router.post("/v1/roots/purge")
def root_purge(body: RootPathRequest) -> dict[str, object]:
    """Remove one persistent root from this node when a sandbox delete asked for the files (R2-F5)."""
    path = _root(body.root_path)
    return {"root_path": path, "removed": purge_root(path)}
