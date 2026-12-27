// The test harness of the eve adapter (ADR-0041): an eve agent served by
// eve's own `build` and `start`, with a scripted model, beside `gnomon serve`
// on a migrated database whose model calls go to a stub. No model key is
// needed. scripts/test-eve-adapter.sh sets the two variables below.

import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import crypto from 'node:crypto'
import fs from 'node:fs'
import http from 'node:http'
import { createRequire } from 'node:module'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { promisify } from 'node:util'
import { Client as EveClient } from 'eve/client'
import { Client as GnomonClient } from 'gnomon-ai-client'

// gnomon's stubbed chat endpoint is the one the bindings and clients test with.
const { FakeModel } = createRequire(import.meta.url)('../../../crates/gnomon-node/tests/fake-model.js')

const tests = path.dirname(fileURLToPath(import.meta.url))
const eveBin = path.join(tests, '../node_modules/eve/bin/eve.js')

const BUILD_TIMEOUT_MS = 120_000
const START_TIMEOUT_MS = 60_000
const TURN_TIMEOUT_MS = 60_000
// `npm test` gives each hook and test longer than these limits add up to. When
// node ends a `before` first, `after` runs at once, and nothing stops a server
// that `before` starts later.

// The environment of each child process. Nothing else of this process's
// environment reaches it, so no model key can.
const environment = (extra) => ({ PATH: process.env.PATH, HOME: process.env.HOME, ...extra })

// Resolves with the first group of `pattern` in what the child prints.
function printed(child, pattern) {
  return new Promise((resolve, reject) => {
    let log = ''
    const fail = (why) => {
      clearTimeout(timer)
      reject(new Error(`${why}:\n${log}`))
    }
    const timer = setTimeout(() => fail(`nothing printed matched ${pattern}`), START_TIMEOUT_MS)
    for (const stream of [child.stdout, child.stderr]) {
      stream?.on('data', (chunk) => {
        log += chunk
        const match = log.match(pattern)
        if (!match) return
        clearTimeout(timer)
        resolve(match[1])
      })
    }
    child.on('error', (error) => fail(error.message))
    child.on('exit', (code, signal) => fail(`the process exited with ${code ?? signal}`))
  })
}

async function stopProcess(child) {
  if (child.exitCode !== null || child.signalCode !== null) return
  const exited = new Promise((resolve) => child.once('exit', resolve))
  child.kill()
  await exited
}

/**
 * Runs `gnomon serve` with its queue worker, for a Tenant of its own.
 * `asUser({ scopes })` is a TypeScript client that reads and writes gnomon as
 * a user who holds those Scopes.
 */
export async function startGnomon() {
  const { GNOMON_TEST_EVE_DATABASE_URL: databaseUrl, GNOMON_TEST_SERVER_BIN: binary } = process.env
  assert.ok(databaseUrl && binary, 'run these tests through scripts/test-eve-adapter.sh')
  const model = await new FakeModel().start()
  const secret = crypto.randomBytes(32).toString('hex')
  const tenant = crypto.randomUUID()
  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'gnomon-eve-'))
  const config = path.join(work, 'gnomon.toml')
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
`,
  )
  const server = spawn(binary, ['serve', '--config', config, '--no-mcp'], {
    env: environment({ GNOMON_DATABASE_URL: databaseUrl, GNOMON_TEST_USER_SECRET: secret }),
    stdio: ['ignore', 'ignore', 'pipe'],
  })
  const stop = async () => {
    await stopProcess(server)
    await model.close()
    fs.rmSync(work, { recursive: true, force: true })
  }
  let client
  try {
    client = new GnomonClient({ baseUrl: await printed(server, /listening on (http:\/\/[^ "]+)/) })
  } catch (error) {
    await stop()
    throw error
  }

  // A user's access token, as an issuer with a shared secret signs one.
  function userToken({ scopes, sub = crypto.randomUUID() }) {
    const now = Math.floor(Date.now() / 1000)
    const part = (value) => Buffer.from(JSON.stringify(value)).toString('base64url')
    const body = `${part({ alg: 'HS256', typ: 'JWT' })}.${part({
      iss: 'https://gnomon.test/user',
      aud: 'gnomon-api',
      sub,
      role: 'authenticated',
      iat: now,
      exp: now + 600,
      app_metadata: { tenant_id: tenant, scopes },
    })}`
    return `${body}.${crypto.createHmac('sha256', secret).update(body).digest('base64url')}`
  }

  return { asUser: (user) => client.asUser(userToken(user)), stop }
}

/**
 * The scripted model of a test agent. `respond` gets each request eve sends
 * the model and returns a reply: a string, or `{ text, toolCalls }`. The
 * request is eve's MockModelRequest, with every message in order and the tools
 * offered. `requests` holds them all.
 */
export async function startModel(respond) {
  const requests = []
  const server = http.createServer((req, res) => {
    let data = ''
    req.setEncoding('utf8')
    req.on('data', (chunk) => (data += chunk))
    req.on('end', async () => {
      try {
        const request = JSON.parse(data)
        requests.push(request)
        const reply = JSON.stringify(await respond(request))
        res.writeHead(200, { 'content-type': 'application/json' })
        res.end(reply)
      } catch (error) {
        res.writeHead(500)
        res.end(String(error))
      }
    })
  })
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  return {
    requests,
    url: `http://127.0.0.1:${server.address().port}`,
    stop() {
      server.closeAllConnections()
      return new Promise((resolve) => server.close(resolve))
    },
  }
}

/**
 * Builds the eve agent in tests/agents/<name> and serves it with `eve start`.
 * The build is of a copy in tests/.run, so each caller has its own sessions
 * and test files can run at the same time. The copy is as deep as the
 * original, so a relative import means the same in both.
 */
export async function startAgent(name, { model }) {
  const runs = path.join(tests, '.run')
  fs.mkdirSync(runs, { recursive: true })
  const app = fs.mkdtempSync(path.join(runs, `${name}-`))
  const env = environment({ EVE_TELEMETRY_DISABLED: '1', GNOMON_TEST_MODEL_URL: model.url })
  let server
  const stop = async () => {
    if (server) await stopProcess(server)
    fs.rmSync(app, { recursive: true, force: true })
  }
  try {
    fs.cpSync(path.join(tests, 'agents', name), app, { recursive: true })
    await promisify(execFile)(process.execPath, [eveBin, 'build', '--skip-sandbox-prewarm'], {
      cwd: app,
      env,
      timeout: BUILD_TIMEOUT_MS,
      maxBuffer: 16 * 1024 * 1024,
    })
    server = spawn(process.execPath, [eveBin, 'start', '--host', '127.0.0.1', '--port', '0', '--no-schedules'], {
      cwd: app,
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    const baseUrl = await printed(server, /server listening at (http:\/\/[^ \n]+?)\/?\n/)
    const client = new EveClient({ baseUrl })

    return {
      /** Opens a session with `message` and returns its first turn's result. */
      async send(message) {
        const signal = AbortSignal.timeout(TURN_TIMEOUT_MS)
        const { delivery } = await client.sessions.create({ message, signal })
        return delivery.result({ signal })
      },
      stop,
    }
  } catch (error) {
    await stop()
    throw error
  }
}
