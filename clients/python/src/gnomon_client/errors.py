"""The base of the errors. methods.py, which is generated, has a subclass for
each stable code."""

from __future__ import annotations


class GnomonError(Exception):
    """A call the server, or a gateway in front of it, refused. `code` is the
    stable string and `message` the server's detail. A call that got no reply
    raises what `httpx` raised instead.

    `status` is the HTTP status and `retry_after` the seconds the reply's
    `Retry-After` asked for, if it had one. The binding's error has
    `private_detail` for the full text of an error, which the server does not
    send, so here it is the message again.
    """

    # A subclass sets its code. A code from a newer server than this client is
    # set on an instance of this class.
    code: str = ""

    def __init__(
        self,
        message: str = "",
        private_detail: str | None = None,
        *,
        status: int | None = None,
        retry_after: int | None = None,
    ) -> None:
        super().__init__(message)
        self.message = message
        self.private_detail = message if private_detail is None else private_detail
        self.status = status
        self.retry_after = retry_after
