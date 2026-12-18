"""ServerCallContext construction — binds the authenticated principal to task scoping.

a2a-sdk scopes every task-addressed operation by an *owner* resolved from the
``ServerCallContext``: ``InMemoryTaskStore`` and
``InMemoryPushNotificationConfigStore`` both bucket by
``OwnerResolver(context)``, whose default ``resolve_user_scope`` returns
``context.user.user_name``, and ``DefaultRequestHandler`` loads the task from
that context-scoped store before ``tasks/get``, ``tasks/cancel``,
``ListTasks`` and all four ``tasks/pushNotificationConfig/*`` methods.

That machinery was inert here because nothing supplied a ``context_builder``:
every request built a ``ServerCallContext`` with the default
``UnauthenticatedUser`` (``user_name == ""``), so every caller shared one owner
bucket. ``ListTasks`` returned every caller's tasks including their full
stdout, any principal could read or cancel another's task by id, and any
principal could point another's terminal ``statusUpdate`` at a webhook of its
choosing or delete the owner's push config. Only the unguessability of a UUIDv4
task id stood in the way.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from a2a.auth.user import UnauthenticatedUser, User
from a2a.server.context import ServerCallContext
from a2a.server.routes import DefaultServerCallContextBuilder
from apcore import Identity
from starlette.requests import Request

from apcore_kit.a2a.auth.middleware import auth_identity_var

TASK_OWNER_KEY = "apcoreOwner"
TASK_SKILL_KEY = "apcoreSkill"
_OWNER_PREFIX = "apcore:"
_RPC_AUDIT_KEY = "apcore.rpc_audit"


@dataclass
class _RpcAudit:
    recovery: dict[str, Any] | None = None


def scoped_owner(identity: Any) -> str | None:
    if not isinstance(identity, Identity):
        return None
    owner = identity.owner_key()
    return owner if isinstance(owner, str) else None


class IdentityUser(User):
    """Adapts an apcore ``Identity`` to a2a-sdk's ``User`` interface.

    ``user_name`` exposes the task owner key resolved by the SDK. Scoped
    identities use the Core owner binding. Ordinary identities use their
    identity ID outside the reserved owner namespace.
    """

    def __init__(self, identity: Any) -> None:
        self._identity = identity

    @property
    def is_authenticated(self) -> bool:
        return True

    @property
    def user_name(self) -> str:
        owner = scoped_owner(self._identity)
        if owner is not None:
            return f"{_OWNER_PREFIX}scoped:{owner}"
        legacy = str(self._identity.id)
        return f"{_OWNER_PREFIX}legacy:{legacy}" if legacy.startswith(_OWNER_PREFIX) else legacy

    @property
    def identity(self) -> Any:
        """The wrapped apcore ``Identity``.

        The extended Agent Card filters skills against the caller's own identity
        (srs FR-AGC-004), and an ACL rule's ``conditions`` block reads
        ``identity_type`` and ``roles`` — none of which survive the reduction to
        ``user_name``.
        """
        return self._identity


class AuthIdentityServerCallContextBuilder(DefaultServerCallContextBuilder):
    """Builds a ``ServerCallContext`` carrying the authenticated principal.

    ``AuthMiddleware`` publishes the authenticated apcore ``Identity`` on
    ``auth_identity_var`` before the route runs, so the identity is available
    here on the same task context.

    Callers with no ``Identity`` fall back to ``UnauthenticatedUser``, whose
    ``user_name`` is ``""`` — a single shared owner bucket. That covers both
    "no authenticator configured" and "an authenticator configured with
    ``require_auth=False`` that did not authenticate this request".
    Single-tenant deployments are therefore unaffected; a permissive-mode
    deployment gets scoping only between authenticated callers, with every
    unauthenticated caller sharing one bucket.
    """

    def build(self, request: Request) -> ServerCallContext:
        context = super().build(request)
        audit = request.scope.get(_RPC_AUDIT_KEY)
        if isinstance(audit, _RpcAudit):
            context.state[_RPC_AUDIT_KEY] = audit
        return context

    def build_user(self, request: Request) -> User:
        identity = auth_identity_var.get()
        if identity is None:
            return super().build_user(request)
        return IdentityUser(identity)


def anonymous_context() -> ServerCallContext:
    """A ``ServerCallContext`` for the shared unauthenticated owner bucket.

    Used by in-process call sites that have no HTTP request to build from (the
    ``/health`` store probe). Explicit so those sites cannot accidentally read
    an authenticated principal's tasks.
    """
    return ServerCallContext(user=UnauthenticatedUser())


def identity_of(context: Any) -> Any | None:
    """The apcore ``Identity`` behind a ``ServerCallContext``, if authenticated.

    Returns ``None`` for ``UnauthenticatedUser`` — the same value
    :func:`~apcore_kit.a2a.adapters.card_visibility.allowed_skill_ids` treats as the
    anonymous principal.
    """
    user = getattr(context, "user", None)
    return getattr(user, "identity", None)
