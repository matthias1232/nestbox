"""Helpers for the Unfold admin theme configuration."""

from __future__ import annotations

from django.templatetags.static import static


def admin_styles(request=None):  # noqa: ANN001, ARG001
    """Return the absolute static URL for the custom admin stylesheet.

    Unfold renders every entry of ``UNFOLD["STYLES"]`` verbatim into
    ``<link href="...">`` and does not join a list. A bare path such as
    ``css/admin.css`` is therefore resolved relative to the current URL
    (``/admin/css/admin.css``) and returns 404. Resolving through Django's static
    helper keeps the manifest hash and produces an absolute URL.
    """
    return static("css/admin.css")
