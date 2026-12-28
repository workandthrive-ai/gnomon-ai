// The model of a test agent. eve runs it in the agent's server process, so it
// sends each request to the test process and returns the reply chosen there
// (startModel in harness.mjs).

import { mockModel, type MockModelResponse } from 'eve/evals'

export const scriptedModel = mockModel(async (request) => {
  const response = await fetch(process.env.GNOMON_TEST_MODEL_URL!, {
    method: 'POST',
    body: JSON.stringify(request),
  })
  if (!response.ok) throw new Error(`the script failed: ${await response.text()}`)
  return (await response.json()) as MockModelResponse | string
})
