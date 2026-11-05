"""The images this node may start, and whether a running one is still current.

One module, because two callers need the same answer: the sandbox adapter and
the package catalogue, which starts a baseline image to ask its package index a
question. A second copy of this rule would be a second allowlist to keep in
step, and the one that drifted would be the hole.
"""
from __future__ import annotations

import os

ALLOWED_IMAGES = set(
    os.getenv(
        "NESTBOX_ALLOWED_IMAGES",
        "ubuntu:24.04,debian:12-slim,rockylinux:9,fedora:41,alpine:3.21,"
        "nestbox-ubuntu-dev:local,nestbox-hermes:local,nestbox-openclaw:local",
    ).split(",")
)

# Registries whose images this node may start without naming each one. A joined node pulls what
# the control plane assigns it from the control plane's registry, and the registry's address is
# the one thing the node knows up front (ADR 0048). Empty on the appliance, where the list above
# is the whole rule.
ALLOWED_PREFIXES = tuple(
    prefix for prefix in os.getenv("NESTBOX_ALLOWED_PREFIXES", "").split(",") if prefix.strip()
)

# Images the runner built itself from a recipe are always allowed: they carry
# this prefix and a content hash, and the Dockerfile came from the control plane.
RECIPE_IMAGE_PREFIX = "nestbox-recipe/"


def image_allowed(image: str) -> bool:
    """Whether `image` may be started on this node."""
    return (
        image in ALLOWED_IMAGES
        or image.startswith(RECIPE_IMAGE_PREFIX)
        or (bool(ALLOWED_PREFIXES) and image.startswith(ALLOWED_PREFIXES))
    )


def image_update_available(running_id: str, current_id: str) -> bool:
    """Whether a running container predates what its image reference points at now.

    Docker pins the image id into the container when it is created. Rebuilding
    the same tag (a new pack build, a repulled `:local`) changes the id the
    reference resolves to but leaves the running container on the old one, so
    only a restart picks it up.

    Both arguments are Docker ids such as `sha256:abc`. A missing id on either
    side means "unknown", not "outdated": when the image is gone from the node
    the console must not claim an update exists.
    """
    return bool(running_id) and bool(current_id) and running_id != current_id
