"""A TCP proxy in front of the test database that stops passing on the
server's answers when told to, as a database too slow to answer does.

A connection that lost an answer stays silent for good, so a pool that handed
it out again would hang the next call. A silent connection is closed after
GIVE_UP seconds, so a call with no working deadline fails and does not hang
the test run.
"""

from __future__ import annotations

import contextlib
import re
import socket
import threading

#: How long a connection stays silent before the proxy closes it, in seconds.
GIVE_UP = 8


class SlowDatabase:
    def __init__(self, url: str) -> None:
        """`url` is a connection string of `host=... port=...` settings."""
        host = re.search(r"\bhost=(\S+)", url)
        port = re.search(r"\bport=(\d+)", url)
        assert host and port, "the test database's connection string names a host and a port"
        self.upstream = (host[1], int(port[1]))
        self.listener = socket.create_server(("127.0.0.1", 0))
        here = self.listener.getsockname()[1]
        url = url.replace(host[0], "host=127.0.0.1")
        self.url = url.replace(port[0], f"port={here}")
        #: How many connections the proxy has accepted.
        self.connections = 0
        self.stalled = False
        self.commit_stalls = False
        self.sockets: list[socket.socket] = []
        threading.Thread(target=self._accept, daemon=True).start()

    def stall(self) -> None:
        """No answer reaches the client from now on."""
        self.stalled = True

    def stall_at_commit(self) -> None:
        """The next COMMIT reaches the server, and its answer no client."""
        self.commit_stalls = True

    def resume(self) -> None:
        """Connections that lost no answer, and new ones, work again."""
        self.stalled = False

    def close(self) -> None:
        self.listener.close()
        for one in self.sockets:
            one.close()

    def _silence(self, silent: threading.Event, *ends: socket.socket) -> None:
        if silent.is_set():
            return
        silent.set()

        def give_up() -> None:
            for one in ends:
                with contextlib.suppress(OSError):
                    one.shutdown(socket.SHUT_RDWR)

        timer = threading.Timer(GIVE_UP, give_up)
        timer.daemon = True
        timer.start()

    def _accept(self) -> None:
        while True:
            try:
                client, _ = self.listener.accept()
            except OSError:
                return
            server = socket.create_connection(self.upstream)
            self.sockets += [client, server]
            self.connections += 1
            silent = threading.Event()
            for source, sink, answers in [(client, server, False), (server, client, True)]:
                args = (source, sink, answers, silent)
                threading.Thread(target=self._relay, args=args, daemon=True).start()

    def _relay(self, source: socket.socket, sink: socket.socket, answers: bool, silent: threading.Event) -> None:
        try:
            while chunk := source.recv(65536):
                if not answers and self.commit_stalls and b"commit\0" in chunk:
                    self.commit_stalls = False
                    self._silence(silent, source, sink)
                if answers and self.stalled:
                    self._silence(silent, source, sink)
                if answers and silent.is_set():
                    continue
                sink.sendall(chunk)
            sink.shutdown(socket.SHUT_WR)
        except OSError:
            pass
