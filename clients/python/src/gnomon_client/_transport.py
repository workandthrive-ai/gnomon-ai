"""The transport, written by hand. The types and the methods it carries are
generated from the server's OpenAPI document (api.py and methods.py)."""

from __future__ import annotations

import asyncio
import inspect
import ipaddress
import json
import re
from collections.abc import Awaitable, Callable, Mapping
from http.cookiejar import CookieJar, DefaultCookiePolicy
from typing import TypeAlias, TypedDict, cast
from urllib.parse import quote

import httpx

from .api import Json
from .errors import GnomonError
from .methods import BY_CODE, Methods, RateLimitedError, UnavailableError

# A bearer token, or a function that each call asks for one. An async call can
# await what the function returns.
Token: TypeAlias = str | Callable[[], str | Awaitable[str]]

# The statuses a gateway answers with when it cannot reach the server.
_GATEWAY = {502, 503, 504}


def _bearer(token: object) -> str:
    """The header that carries a token. A library that refuses a header can
    repeat it in its error, which an application may log. So the token is
    checked here, and this error does not hold it."""
    trimmed = token.strip() if isinstance(token, str) else ""
    if not re.fullmatch(r"[\x21-\x7e]+", trimmed):
        raise TypeError("the token is not a bearer token: it is empty or holds a character a token cannot have")
    return f"Bearer {trimmed}"


class _Options(TypedDict):
    timeout: float | None
    limits: httpx.Limits
    cookies: CookieJar
    trust_env: bool


def _plain_loopback(url: httpx.URL) -> bool:
    if url.scheme != "http":
        return False
    if url.host == "localhost":
        return True
    try:
        return ipaddress.ip_address(url.host).is_loopback
    except ValueError:
        return False


def _parsed(base_url: str) -> httpx.URL:
    """The base URL, refused if no call could reach a server with it. httpx
    refuses some of these only on the first call, with the class of a network
    error, and can repeat a part of a password in its error. So the URL is
    checked here, and this error does not hold it."""
    url: httpx.URL | None
    try:
        url = httpx.URL(base_url)
    except httpx.InvalidURL:
        url = None
    # Raised outside the `except`, so that httpx's error is not its context.
    if url is None or url.scheme not in ("http", "https") or not url.raw_host or (url.port or 0) > 65535:
        raise ValueError("base_url is not an http or https URL")
    return url


def _options(base_url: str, timeout: float | None) -> _Options:
    """What both of httpx's clients are made with."""
    url = _parsed(base_url)
    # httpx would send them as the authorization header, in place of the token,
    # and log them with the URL.
    if url.userinfo:
        raise ValueError("base_url holds a user name or a password, which would replace the token")
    return {
        "timeout": timeout,
        # By default httpx opens 100 connections at most, and a call over that
        # waits unseen for one of the others to end. 20 stay open when idle, as
        # by default.
        "limits": httpx.Limits(max_connections=None, max_keepalive_connections=20),
        # One client serves every user, so it keeps no cookie: one that a proxy
        # set in a reply to one user would go with the next user's call.
        "cookies": CookieJar(DefaultCookiePolicy(allowed_domains=[])),
        # Over plain http a proxy reads the token, so a call to this host goes
        # to none (ADR-0053). Any other call follows the environment.
        "trust_env": not _plain_loopback(url),
    }


def _reads_body(response: httpx.Response) -> bool:
    """Whether the client reads the reply's body: a result, or an error the
    server wrote. A gateway's own JSON error can have a `code` too, so the media
    type decides. No other body is read, as it may be cut short."""
    return response.is_success or response.headers.get("content-type", "").startswith("application/problem+json")


def _problem(response: httpx.Response) -> tuple[str, str] | None:
    """The code and detail of an error the server wrote, or None for a reply
    that something in front of it wrote."""
    if not _reads_body(response):
        return None
    try:
        problem = json.loads(response.content)
    except ValueError:
        return None
    if not isinstance(problem, dict):
        return None
    code, detail = problem.get("code"), problem.get("detail")
    return (code, detail) if isinstance(code, str) and isinstance(detail, str) else None


def _failure(response: httpx.Response) -> Exception:
    """The error of a reply that is not a success."""
    status = response.status_code
    header = response.headers.get("retry-after", "")
    retry_after = int(header) if re.fullmatch(r"[0-9]+", header) else None
    problem = _problem(response)
    if problem:
        code, detail = problem
        error = BY_CODE.get(code, GnomonError)(detail, status=status, retry_after=retry_after)
        # A code from a newer server than this client passes through as it is.
        error.code = code
        return error
    message = f"gnomon answered HTTP {status} with no problem details"
    if status in _GATEWAY:
        return UnavailableError(message, status=status, retry_after=retry_after)
    if status == 429:
        return RateLimitedError(message, status=status, retry_after=retry_after)
    return RuntimeError(message)


def _result(response: httpx.Response) -> Json:
    # A redirect is not a success. The client follows none, which httpx does
    # not do unless asked: a redirect followed could send the body to another
    # host, or read as the success of a call that never ran.
    if not response.is_success:
        raise _failure(response)
    return cast(Json, response.json())


class Caller(Methods):
    """Calls the server with one bearer token. Each method has an async form
    and a sync form with the suffix `_sync`."""

    def __init__(self, client: Client, token: Token) -> None:
        """Made by Client.as_user and Client.as_worker."""
        self._client = client
        self._token = token

    async def call(self, operation: str, request: Mapping[str, object] | None = None) -> Json:
        """Runs one operation by name with the request body its route takes."""
        token = self._token() if callable(self._token) else self._token
        if inspect.isawaitable(token):
            token = await token
        headers = {"authorization": _bearer(token)}
        client = self._client._async()
        async with client.stream(
            "POST", self._client._url(operation), headers=headers, json=dict(request or {})
        ) as response:
            if _reads_body(response):
                await response.aread()
        return _result(response)

    def call_sync(self, operation: str, request: Mapping[str, object] | None = None) -> Json:
        """The sync form of `call`."""
        token = self._token() if callable(self._token) else self._token
        if inspect.isawaitable(token):
            if inspect.iscoroutine(token):
                token.close()
            raise TypeError("only an async call can await the token")
        headers = {"authorization": _bearer(token)}
        client = self._client._sync()
        with client.stream(
            "POST", self._client._url(operation), headers=headers, json=dict(request or {})
        ) as response:
            if _reads_body(response):
                response.read()
        return _result(response)


class Client:
    """One per application, for one server."""

    def __init__(self, base_url: str, *, timeout: float | None = None) -> None:
        """`base_url` is the server's http or https URL, such as
        `http://127.0.0.1:8080`, with any path prefix and no user name or
        password. `timeout` is in seconds, for each wait on the network:
        connecting, writing and reading. None, the default, waits without
        limit, as a call that runs a model can take minutes."""
        self._base = base_url.rstrip("/")
        self._options = _options(self._base, timeout)
        self._blocking: httpx.Client | None = None
        # An httpx.AsyncClient's connections belong to the event loop that
        # opened them, so each loop has its own.
        self._loops: dict[asyncio.AbstractEventLoop, httpx.AsyncClient] = {}

    def as_user(self, token: Token) -> Caller:
        """A caller that runs each call as the user the access token names."""
        return Caller(self, token)

    def as_worker(self, token: Token) -> Caller:
        """A caller for the queue routes, run_queue and count_due, with a
        worker token."""
        return Caller(self, token)

    def close(self) -> None:
        """Closes the connections of the sync calls."""
        if self._blocking is not None:
            self._blocking.close()
            self._blocking = None

    async def aclose(self) -> None:
        """Closes the connections of the async calls of the running loop."""
        client = self._loops.pop(asyncio.get_running_loop(), None)
        if client is not None:
            await client.aclose()

    def _url(self, operation: str) -> str:
        return f"{self._base}/v1/{quote(operation, safe='')}"

    def _sync(self) -> httpx.Client:
        if self._blocking is None:
            self._blocking = httpx.Client(**self._options)
        return self._blocking

    def _async(self) -> httpx.AsyncClient:
        loop = asyncio.get_running_loop()
        client = self._loops.get(loop)
        if client is None:
            # A pooled connection refers to its loop, so the client of a loop
            # that has closed is dropped here.
            for closed in [other for other in list(self._loops) if other.is_closed()]:
                self._loops.pop(closed, None)
            client = self._loops[loop] = httpx.AsyncClient(**self._options)
        return client
