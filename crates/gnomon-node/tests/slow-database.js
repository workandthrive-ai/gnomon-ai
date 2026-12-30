'use strict'

// A TCP proxy in front of the test database that stops passing on the
// server's answers when told to, as a database too slow to answer does. A
// connection that lost an answer stays silent for good, so a pool that handed
// it out again would hang the next call. A silent connection is closed after
// GIVE_UP_MS, so a call with no working deadline fails and does not hang the
// test run.

const assert = require('node:assert/strict')
const net = require('node:net')

const GIVE_UP_MS = 8000

class SlowDatabase {
  // `url` is a connection string of `host=... port=...` settings.
  constructor(url) {
    const host = /\bhost=(\S+)/.exec(url)
    const port = /\bport=(\d+)/.exec(url)
    assert.ok(host && port, "the test database's connection string names a host and a port")
    this._upstream = { host: host[1], port: Number(port[1]) }
    this._url = url.replace(host[0], 'host=127.0.0.1')
    this._port = port[0]
    this._sockets = []
    // How many connections the proxy has accepted.
    this.connections = 0
    this._stalled = false
    this._commitStalls = false
    this._server = net.createServer((client) => this._accept(client))
  }

  async start() {
    await new Promise((resolve) => this._server.listen(0, '127.0.0.1', resolve))
    this.url = this._url.replace(this._port, `port=${this._server.address().port}`)
    return this
  }

  // No answer reaches the client from now on.
  stall() {
    this._stalled = true
  }

  // The next COMMIT reaches the server, and its answer no client.
  stallAtCommit() {
    this._commitStalls = true
  }

  // Connections that lost no answer, and new ones, work again.
  resume() {
    this._stalled = false
  }

  close() {
    this._server.close()
    for (const socket of this._sockets) socket.destroy()
  }

  _accept(client) {
    this.connections += 1
    const server = net.connect(this._upstream)
    this._sockets.push(client, server)
    let silent = false
    const silence = () => {
      if (silent) return
      silent = true
      setTimeout(() => {
        client.destroy()
        server.destroy()
      }, GIVE_UP_MS).unref()
    }
    client.on('data', (chunk) => {
      if (this._commitStalls && chunk.includes('commit\0')) {
        this._commitStalls = false
        silence()
      }
      server.write(chunk)
    })
    server.on('data', (chunk) => {
      if (this._stalled) silence()
      if (!silent) client.write(chunk)
    })
    client.on('end', () => server.end())
    server.on('end', () => client.end())
    client.on('error', () => server.destroy())
    server.on('error', () => client.destroy())
  }
}

module.exports = { SlowDatabase }
