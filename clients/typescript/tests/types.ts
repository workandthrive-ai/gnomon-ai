// What the client's types allow and refuse. `tsc` compiles it and nothing
// runs it.

import { Client, type SearchResponse } from 'gnomon-ai-client'

export async function uses(): Promise<SearchResponse> {
  const caller = new Client({ baseUrl: 'http://127.0.0.1:8080' }).asUser('token')
  // A request with nothing required may be left out.
  await caller.runQueue()
  await caller.kindSchemas()
  // @ts-expect-error: add_episode needs a scope, content and a reference time.
  await caller.addEpisode()
  // @ts-expect-error: a method takes only its operation's fields.
  await caller.context({ query: 'Jo', nope: 1 })
  return caller.search({ text: 'Jo' }, { signal: AbortSignal.timeout(3000) })
}
