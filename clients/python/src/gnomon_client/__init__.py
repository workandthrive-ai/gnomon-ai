"""The Python HTTP client of `gnomon serve` (ADR-0040).

Make one `Client` for the server, then a `Caller` for each access token with
`client.as_user(token)` or, for the queue, `client.as_worker(token)`. The
methods have the names and arguments of the `gnomon` package's: `add_episode`,
`search`, `context` and the rest, each with a `_sync` twin. `gnomon_client.api`
holds each request and response as a TypedDict.
"""

from . import api
from ._transport import Caller, Client, Token
from .errors import GnomonError
from .methods import (
    BY_CODE,
    OPERATIONS,
    VERSION,
    BackgroundOtherScopeError,
    BackgroundUnreadableError,
    ConflictError,
    DatabaseError,
    EpisodeIdReusedError,
    ForbiddenError,
    InvalidConnectionError,
    InvalidEmbeddingDimensionError,
    InvalidKindError,
    InvalidRequestError,
    InvalidWriteError,
    KindConflictError,
    RateLimitedError,
    RolledBackError,
    SchemaVersionError,
    StageClaimLostError,
    TenantMismatchError,
    TenantRequiredError,
    TooMuchBackgroundError,
    UnauthenticatedError,
    UnavailableError,
)

__version__: str = VERSION
"""The release of gnomon whose API this client speaks."""

__all__ = [
    "BY_CODE",
    "BackgroundOtherScopeError",
    "BackgroundUnreadableError",
    "Caller",
    "Client",
    "ConflictError",
    "DatabaseError",
    "EpisodeIdReusedError",
    "ForbiddenError",
    "GnomonError",
    "InvalidConnectionError",
    "InvalidEmbeddingDimensionError",
    "InvalidKindError",
    "InvalidRequestError",
    "InvalidWriteError",
    "KindConflictError",
    "OPERATIONS",
    "RateLimitedError",
    "RolledBackError",
    "SchemaVersionError",
    "StageClaimLostError",
    "TenantMismatchError",
    "TenantRequiredError",
    "Token",
    "TooMuchBackgroundError",
    "UnauthenticatedError",
    "UnavailableError",
    "api",
]
