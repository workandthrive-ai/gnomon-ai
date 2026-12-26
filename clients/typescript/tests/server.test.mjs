// The client against a real `gnomon serve` and a migrated database. The
// models are the Node binding's fake chat endpoint, so no model key is
// needed. scripts/test-ts-client.sh sets the two variables below.

import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import crypto from 'node:crypto'
import fs from 'node:fs'
import { createRequire } from 'node:module'
import os from 'node:os'
import path from 'node:path'
import { after, before, test } from 'node:test'
import { Client, GnomonError } from 'gnomon-ai-client'

const { FakeModel } = createRequire(import.meta.url)('../../../crates/gnomon-node/tests/fake-model.js')

const DATABASE_URL = process.env.GNOMON_TEST_CLIENT_DATABASE_URL
const BINARY = process.env.GNOMON_TEST_SERVER_BIN

const secret = crypto.randomBytes(32).toString('hex')
const worker = crypto.generateKeyPairSync('ed25519', {
  publicKeyEncoding: { type: 'spki', format: 'pem' },
  privateKeyEncoding: { type: 'pkcs8', format: 'pem' },
})
const tenant = crypto.randomUUID()
const episode = { scope: 'support', reference_time: '2026-03-01T09:00:00Z' }

let model, server, work, config, client

// A user's access token, as an issuer with a shared secret signs one.
function userToken() {
  const now = Math.floor(Date.now() / 1000)
  const part = (value) => Buffer.from(JSON.stringify(value)).toString('base64url')
  const body = `${part({ alg: 'HS256', typ: 'JWT' })}.${part({
    iss: 'https://gnomon.test/user',
    aud: 'gnomon-api',
    sub: crypto.randomUUID(),
    role: 'authenticated',
    iat: now,
    exp: now + 600,
    app_metadata: { tenant_id: tenant, scopes: ['support'] },
  })}`
  return `${body}.${crypto.createHmac('sha256', secret).update(body).digest('base64url')}`
}

// The server's base URL, from the line it logs once it listens.
function listening(child) {
  return new Promise((resolve, reject) => {
    let log = ''
    child.stderr.on('data', (chunk) => {
      log += chunk
      const match = log.match(/listening on (http:\/\/[^ "]+)/)
      if (match) resolve(match[1])
    })
    child.on('error', reject)
    child.on('exit', (code) => reject(new Error(`the server exited with ${code}:\n${log}`)))
  })
}

before(async () => {
  assert.ok(DATABASE_URL && BINARY, 'run these tests through scripts/test-ts-client.sh')
  model = await new FakeModel().start()
  work = fs.mkdtempSync(path.join(os.tmpdir(), 'gnomon-client-'))
  config = path.join(work, 'gnomon.toml')
  const chat = `{ adapter = "openai", base_url = "${model.baseUrl}", model = "fake" }`
  fs.writeFileSync(
    config,
    `[models]
main = ${chat}
small = ${chat}

[server]
listen = "127.0.0.1:0"
# The test database has no TLS.
database_tls = "plaintext"

[[issuers]]
iss = "https://gnomon.test/user"
audiences = ["gnomon-api"]
mcp_audience = "gnomon-mcp"
algorithms = ["HS256"]
hs256_secret_env = "GNOMON_TEST_USER_SECRET"

[[issuers]]
iss = "https://gnomon.test/worker"
worker = true
audiences = ["gnomon-queue"]
algorithms = ["EdDSA"]
typ = "gnomon-worker+jwt"

[[issuers.public_keys]]
kid = "test"
pem = """
${worker.publicKey}"""
`,
  )
  server = spawn(BINARY, ['serve', '--config', config, '--no-mcp', '--no-worker'], {
    env: { ...process.env, GNOMON_DATABASE_URL: DATABASE_URL, GNOMON_TEST_USER_SECRET: secret },
    stdio: ['ignore', 'ignore', 'pipe'],
  })
  client = new Client({ baseUrl: await listening(server) })
})

after(async () => {
  server?.kill()
  await model?.close()
  if (work) fs.rmSync(work, { recursive: true, force: true })
})

test('an Episode that was added is found by search and context', async () => {
  const caller = client.asUser(userToken())

  const added = await caller.addEpisode({ ...episode, content: '[Jo] reported a billing problem.' })
  assert.equal(added.complete, true)

  const found = await caller.search({ text: 'Jo' })
  // The one Node the Episode mentions, read back to see that it is Jo.
  assert.equal(found.results.length, 1, JSON.stringify(found))
  const node = await caller.getAsOf({ target: { type: 'node', id: found.results[0].hit.id } })
  assert.match(JSON.stringify(node), /"Jo"/)

  const context = await caller.context({ query: 'Jo', max_tokens: 500 })
  assert.match(context.text, /Jo/)
})

test('a refused call throws the server’s stable code and detail', async () => {
  const caller = client.asUser(userToken())
  const first = { ...episode, content: 'First.', episode_id: crypto.randomUUID() }
  await caller.addEpisode(first)

  await assert.rejects(caller.addEpisode({ ...first, content: 'Second.' }), (error) => {
    assert.ok(error instanceof GnomonError)
    assert.equal(error.code, 'episode_id_reused')
    assert.equal(error.status, 409)
    assert.notEqual(error.message, '')
    return true
  })
  await assert.rejects(client.asUser('not.a.token').search({ text: 'Jo' }), {
    name: 'GnomonError',
    code: 'unauthenticated',
    status: 401,
  })
})

// Why the server is upgraded before the client (ADR-0041).
test('the server refuses a request field it does not know', async () => {
  await assert.rejects(client.asUser(userToken()).call('search', { text: 'Jo', added_later: true }), {
    name: 'GnomonError',
    code: 'invalid_request',
  })
})

test('the queue runs with a worker token', async () => {
  const caller = client.asUser(userToken())
  const queued = await caller.addEpisode({ ...episode, content: 'Later.', wait: false })
  assert.equal(queued.complete, false)

  const token = execFileSync(
    BINARY,
    ['token', 'mint-worker', '--config', config, '--tenant', tenant, '--scope', 'support'],
    {
      env: { ...process.env, GNOMON_WORKER_SIGNING_KEY: worker.privateKey, GNOMON_TEST_USER_SECRET: secret },
      encoding: 'utf8',
    },
  ).trim()
  const queue = client.asWorker(token)
  assert.ok((await queue.countDue()).stages >= 1)
  const ran = await queue.runQueue({ deadline_ms: 20000 })
  assert.equal(ran.left_due.stages, 0)
})
