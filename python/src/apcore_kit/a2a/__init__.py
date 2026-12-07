"""apcore-a2a: Automatic A2A Protocol Adapter for apcore Module Registry."""


from apcore_kit import __version__ as __version__
from apcore_kit.a2a._serve import async_serve, serve
from apcore_kit.a2a.adapters import AgentCardBuilder, ErrorMapper, PartConverter, SchemaConverter, SkillMapper
from apcore_kit.a2a.artifacts import ArtifactLinkPolicy, ArtifactResolver, HostedArtifact
from apcore_kit.a2a.auth import (
    Authenticator,
    AuthMiddleware,
    ClaimMapping,
    DelegatedClaims,
    JWTAuthenticator,
    auth_identity_var,
)
from apcore_kit.a2a.client import A2AClient
from apcore_kit.a2a.event_subscriber import A2AEventSubscriber, register_a2a_subscriber
from apcore_kit.a2a.openapi_backend import openapi_backend
from apcore_kit.a2a.server import A2AServerFactory, ApCoreAgentExecutor

__all__ = [
    "serve",
    "async_serve",
    "A2AClient",
    "A2AEventSubscriber",
    "register_a2a_subscriber",
    "__version__",
    # Auth
    "Authenticator",
    "JWTAuthenticator",
    "ClaimMapping",
    "DelegatedClaims",
    "AuthMiddleware",
    "auth_identity_var",
    # Adapters
    "AgentCardBuilder",
    "SkillMapper",
    "SchemaConverter",
    "ErrorMapper",
    "PartConverter",
    "ArtifactLinkPolicy",
    "ArtifactResolver",
    "HostedArtifact",
    # Server
    "A2AServerFactory",
    "ApCoreAgentExecutor",
    # Backend sources
    "openapi_backend",
]
