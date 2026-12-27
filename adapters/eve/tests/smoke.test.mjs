// A bare eve agent, with no adapter, runs a turn through the harness: eve's
// real loop with a scripted model, beside `gnomon serve` and Postgres.

import assert from 'node:assert/strict'
import { after, before, test } from 'node:test'

import { startAgent, startGnomon, startModel } from './harness.mjs'

let gnomon, model, agent

before(async () => {
  gnomon = await startGnomon()
  model = await startModel(() => 'Hello from the script.')
  agent = await startAgent('bare', { model })
})

after(async () => {
  await agent?.stop()
  await model?.stop()
  await gnomon?.stop()
})

test("a bare agent's turn reaches the scripted model and records nothing in gnomon", async () => {
  const turn = await agent.send('My name is [Jo].')

  assert.equal(turn.status, 'completed')
  assert.equal(turn.reply, 'Hello from the script.')
  assert.equal(model.requests.length, 1)
  const [request] = model.requests
  assert.equal(request.lastUserMessage, 'My name is [Jo].')
  assert.match(request.messages.find((m) => m.role === 'system').text, /You are a test agent\./)

  const found = await gnomon.asUser({ scopes: ['support'] }).search({ text: 'Jo' })
  assert.deepEqual(found.results, [])
})

test('a test reads what gnomon holds through the TypeScript client', async () => {
  const caller = gnomon.asUser({ scopes: ['support'] })
  const added = await caller.addEpisode({
    scope: 'support',
    reference_time: '2026-03-01T09:00:00Z',
    content: '[Ada] reported a billing problem.',
  })
  // gnomon's own model calls went to the stub, which made the one Node.
  assert.equal(added.complete, true)

  const found = await caller.search({ text: 'Ada' })
  assert.equal(found.results.length, 1, JSON.stringify(found))
})
