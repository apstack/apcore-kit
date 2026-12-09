"""APCore Kit `app` host composition layer (`APCoreApp`, `create_app`)."""

from __future__ import annotations

from apcore_kit.app.app import APCoreApp, create_app, register_builtin_middleware_factories

__all__ = [
    "APCoreApp",
    "create_app",
    "register_builtin_middleware_factories",
]
