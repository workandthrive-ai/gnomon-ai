// What the client sends and how it reads a reply, against a local HTTP stub,
// for the replies a test cannot make a real server give. No database.

import assert from 'node:assert/strict'
import fs from 'node:fs'
import http from 'node:http'
import { test } from 'node:test'
import { Caller, Client, GnomonError, OPERATIONS, version } from 'gnomon-ai-client'

// Runs `body` with a server that records each request and answers with
// `reply(request)`: { status, headers, body, open, cut }. With `open` the reply
// never ends, and with `cut` the connection closes before it does.
async function withStub(reply, body) {
  const requests = []
  const server = http.createServer((req, res) => {
    let data = ''
    req.on('data', (chunk) => (data += chunk))
    req.on('end', () => {
      const request = { method: req.method, url: req.url, headers: req.headers, body: data }
      requests.push(request)
      const answer = reply(request)
      if (!answer) return
      res.writeHead(answer.status ?? 200, answer.headers)
      res.write(answer.body ?? '{}', () => answer.cut && res.destroy())
      if (!answer.open && !answer.cut) res.end()
    })
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  try {
    await body(`http://127.0.0.1:${server.address().port}`, requests)
  } finally {
    server.closeAllConnections()
    await new Promise((resolve) => server.close(resolve))
  }
}

test("the method names are the Node binding's", () => {
  const source = fs.readFileSync(new URL('../../../crates/gnomon-node/index.js', import.meta.url), 'utf8')
  const table = source.match(/const OPERATIONS = Object\.freeze\(\{([\s\S]*?)\}\)/)[1]
  const binding = Object.fromEntries([...table.matchAll(/(\w+): '(\w+)'/g)].map((m) => [m[1], m[2]]))
  assert.deepEqual({ ...OPERATIONS }, binding)
  for (const method of Object.keys(binding)) {
    assert.equal(typeof Caller.prototype[method], 'function', method)
  }
})

test('the package states its release', () => {
  const manifest = JSON.parse(fs.readFileSync(new URL('../package.json', import.meta.url), 'utf8'))
  assert.equal(version, manifest.version)
})

test('the mise task runs on the oldest Node the package supports', () => {
  const read = (file) => fs.readFileSync(new URL(file, import.meta.url), 'utf8')
  const floor = JSON.parse(read('../package.json')).engines.node.replace('>=', '')
  const task = read('../../../mise.toml').split('[tasks."test:client-typescript"]')[1].split('\n[')[0]
  assert.ok(task.includes(`tools = { node = "${floor}" }`), task)
})

test('a method posts its request to the route under the base URL', async () => {
  await withStub(
    () => ({ body: '{"results":[]}' }),
    async (url, requests) => {
      let calls = 0
      const caller = new Client({ baseUrl: `${url}/memory/` }).asUser(async () => `token-${++calls}`)
      assert.deepEqual(await caller.search({ text: 'Jo' }), { results: [] })
      await caller.listNodeEpisodes({ node_id: 'n' })

      const [first, second] = requests
      assert.equal(first.method, 'POST')
      assert.equal(first.url, '/memory/v1/search')
      assert.equal(first.headers.authorization, 'Bearer token-1')
      assert.equal(first.headers['content-type'], 'application/json')
      assert.deepEqual(JSON.parse(first.body), { text: 'Jo' })
      // A token function is asked on each call, so it can refresh.
      assert.equal(second.url, '/memory/v1/list_node_episodes')
      assert.equal(second.headers.authorization, 'Bearer token-2')
    },
  )
})

// `fetch` refuses such a URL only when it is called, and its error repeats the
// URL. An adapter retries a network error, which a wrong URL would look like.
test('a base URL that cannot be called is refused without repeating it', () => {
  const credentials = 'baseUrl holds a user name or a password, which fetch does not send'
  const invalid = 'baseUrl is not an http or https URL'
  for (const [baseUrl, message] of [
    ['http://user:pa55@gnomon.test', credentials],
    ['https://user@gnomon.test', credentials],
    ['https://:pa55@gnomon.test', credentials],
    ['https://user:pa55@gnomon.test:99999', invalid],
    ['https://user:pa#55@gnomon.test', invalid],
    ['user:pa55@gnomon.test', invalid],
    ['localhost:8080', invalid],
    ['127.0.0.1:8080', invalid],
    ['ftp://gnomon.test', invalid],
    ['', invalid],
    [undefined, invalid],
  ]) {
    assert.throws(
      () => new Client({ baseUrl }),
      (error) => {
        assert.equal(error.name, 'TypeError')
        assert.equal(error.message, message)
        // The error of `new URL` holds its input, and a log prints a cause.
        assert.equal(error.cause, undefined)
        return true
      },
      String(baseUrl),
    )
  }
})

// The error of a bad header repeats the header, and applications log errors.
test('a token that cannot be sent is refused without repeating it', async () => {
  await withStub(
    () => ({}),
    async (url, requests) => {
      for (const token of ['sec\nret', 'secr\u20act', 'sec ret', '', undefined]) {
        for (const given of [token, () => token]) {
          await assert.rejects(new Client({ baseUrl: url }).asUser(given).search({}), {
            name: 'TypeError',
            message: 'the token is not a bearer token: it is empty or holds a character a token cannot have',
          })
        }
      }
      assert.equal(requests.length, 0)
      // A token read from a file can end in a newline.
      await new Client({ baseUrl: url }).asUser('token\n').search({})
      assert.equal(requests[0].headers.authorization, 'Bearer token')
    },
  )
})

// The server redirects nothing. Following a proxy's redirect would send the
// request body to another host, or turn an Erasure into a GET whose reply
// reads as success.
test('a redirect is an error and is not followed', async () => {
  for (const status of [301, 302, 307, 308]) {
    await withStub(
      () => ({ status, headers: { location: '/elsewhere' } }),
      async (url, requests) => {
        await assert.rejects(new Client({ baseUrl: url }).asUser('t').eraseScope({ scope: 'support' }), {
          name: 'Error',
          message: `gnomon answered HTTP ${status} with no problem details`,
        })
        assert.deepEqual(
          requests.map((request) => request.url),
          ['/v1/erase_scope'],
        )
      },
    )
  }
})

test('a problem carries its Retry-After', async () => {
  const problem = JSON.stringify({ code: 'rate_limited', detail: 'too many calls', status: 429 })
  await withStub(
    () => ({ status: 429, headers: { 'content-type': 'application/problem+json', 'retry-after': '1' }, body: problem }),
    async (url) => {
      await assert.rejects(new Client({ baseUrl: url }).asUser('t').search({}), (error) => {
        assert.ok(error instanceof GnomonError)
        assert.equal(error.code, 'rate_limited')
        assert.equal(error.message, 'too many calls')
        assert.equal(error.private_detail, 'too many calls')
        assert.equal(error.retryAfter, 1)
        return true
      })
    },
  )
})

// A proxy in front of the server answers in its own words.
test('a gateway error with no problem details is unavailable', async () => {
  for (const status of [502, 503, 504]) {
    await withStub(
      () => ({ status, body: '<html>Bad gateway</html>' }),
      async (url) => {
        await assert.rejects(new Client({ baseUrl: url }).asUser('t').search({}), {
          name: 'GnomonError',
          code: 'unavailable',
          status,
        })
      },
    )
  }
})

test("a gateway's own JSON error is not read as problem details", async () => {
  await withStub(
    () => ({
      status: 502,
      headers: { 'content-type': 'application/json' },
      body: '{"code":"ECONNREFUSED","message":"no upstream"}',
    }),
    async (url) => {
      await assert.rejects(new Client({ baseUrl: url }).asUser('t').search({}), {
        name: 'GnomonError',
        code: 'unavailable',
        message: 'gnomon answered HTTP 502 with no problem details',
      })
    },
  )
})

test('any other error with no problem details states its status', async () => {
  await withStub(
    () => ({ status: 404, body: 'not found' }),
    async (url) => {
      await assert.rejects(new Client({ baseUrl: url }).asUser('t').search({}), {
        name: 'Error',
        message: 'gnomon answered HTTP 404 with no problem details',
      })
    },
  )
})

test('a signal ends the wait for a reply', async () => {
  await withStub(
    () => null,
    async (url) => {
      const caller = new Client({ baseUrl: url }).asUser('t')
      await assert.rejects(caller.context({ query: 'Jo' }, { signal: AbortSignal.timeout(50) }), {
        name: 'TimeoutError',
      })
    },
  )
})

test('a signal ends the wait for the body of an error', async () => {
  await withStub(
    () => ({ status: 503, headers: { 'content-type': 'application/problem+json' }, body: '{', open: true }),
    async (url) => {
      const caller = new Client({ baseUrl: url }).asUser('t')
      await assert.rejects(caller.search({}, { signal: AbortSignal.timeout(200) }), { name: 'TimeoutError' })
    },
  )
})

// The README tells an adapter to recognise a network error, which it may retry,
// by its cause. The errors of a wrong token or base URL have none.
test('a network error is a TypeError with a cause', async () => {
  let closed
  await withStub(
    () => ({}),
    async (url) => (closed = url),
  )
  await assert.rejects(new Client({ baseUrl: closed }).asUser('t').search({}), (error) => {
    assert.equal(error.name, 'TypeError')
    assert.equal(error.cause?.code, 'ECONNREFUSED')
    return true
  })
  for (const answer of [{}, { status: 503, headers: { 'content-type': 'application/problem+json' } }]) {
    await withStub(
      () => ({ ...answer, body: '{', cut: true }),
      async (url) => {
        await assert.rejects(new Client({ baseUrl: url }).asUser('t').search({}), (error) => {
          assert.equal(error.name, 'TypeError')
          assert.equal(error.cause?.code, 'UND_ERR_SOCKET')
          return true
        })
      },
    )
  }
  await assert.rejects(new Client({ baseUrl: closed }).asUser('').search({}), (error) => {
    assert.equal(error.name, 'TypeError')
    assert.equal(error.cause, undefined)
    return true
  })
})
