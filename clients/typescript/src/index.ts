// The HTTP client of `gnomon serve` (ADR-0040). This file is the transport,
// written by hand. The types and the methods are generated from the server's
// OpenAPI document (api.ts and methods.ts).
//
// Make one Client, then a Caller for each token with client.asUser(token) or,
// for the queue, client.asWorker(token). The methods have the names of the
// Node binding's and take the same request bodies.

import type { ErrorCode, Json, Operations } from './api.js'
import { CODES, Methods, type CallOptions } from './methods.js'

export type * from './api.js'
export { OPERATIONS, version, type CallOptions } from './methods.js'

/**
 * The error of a call the server, or a gateway in front of it, refused. A call
 * that got no whole reply fails with what `fetch` threw instead: a TypeError
 * with a `cause`.
 */
export class GnomonError extends Error {
  static readonly CODES = CODES
  override readonly name = 'GnomonError'
  readonly code: ErrorCode
  /** The HTTP status. */
  readonly status: number
  /** The seconds the reply's `Retry-After` asked for, if it had one. */
  readonly retryAfter?: number
  /**
   * The message again. The binding's error has this field for the full text of
   * an error, which the server does not send.
   */
  declare readonly private_detail: string

  constructor(code: ErrorCode, message: string, status: number, retryAfter?: number) {
    super(message)
    this.code = code
    this.status = status
    this.retryAfter = retryAfter
    // Not enumerable, as in the binding.
    Object.defineProperty(this, 'private_detail', { value: message })
  }
}

/** A bearer token, or a function that each call asks for one. */
export type Token = string | (() => string | Promise<string>)

export interface ClientOptions {
  /**
   * The server's http or https URL, such as `http://127.0.0.1:8080`, with any
   * path prefix and no user name or password.
   */
  baseUrl: string
}

// The statuses a gateway answers with when it cannot reach the server.
const GATEWAY = new Set([502, 503, 504])

// The body of an error the server wrote, or null for a reply that something in
// front of it wrote. A gateway's own JSON can have a `code` too, so the media
// type decides. A failure to read the body, an abort among them, is thrown.
async function problemOf(response: Response): Promise<{ code?: unknown; detail?: unknown } | null> {
  if (!response.headers.get('content-type')?.startsWith('application/problem+json')) {
    await response.body?.cancel()
    return null
  }
  const text = await response.text()
  try {
    return JSON.parse(text)
  } catch {
    return null
  }
}

// The error of a reply that is not a success.
async function failure(response: Response): Promise<Error> {
  const { status } = response
  const header = response.headers.get('retry-after')
  const retryAfter = header !== null && /^\d+$/.test(header) ? Number(header) : undefined
  const problem = await problemOf(response)
  // A code from a newer server than this client passes through as it is.
  if (typeof problem?.code === 'string' && typeof problem.detail === 'string') {
    return new GnomonError(problem.code as ErrorCode, problem.detail, status, retryAfter)
  }
  const message = `gnomon answered HTTP ${status} with no problem details`
  if (GATEWAY.has(status)) return new GnomonError('unavailable', message, status, retryAfter)
  if (status === 429) return new GnomonError('rate_limited', message, status, retryAfter)
  return new Error(message)
}

// The header that carries a token. `fetch` refuses a header with a character it
// cannot send and repeats the header in its error, which an application may
// log. So the token is checked here, and this error does not hold it.
function bearer(token: unknown): string {
  const trimmed = typeof token === 'string' ? token.trim() : ''
  if (!/^[\x21-\x7e]+$/.test(trimmed)) {
    throw new TypeError('the token is not a bearer token: it is empty or holds a character a token cannot have')
  }
  return `Bearer ${trimmed}`
}

// The base URL without a slash at its end. `fetch` refuses a wrong URL only on
// the first call, and repeats it, with any password, in its error. So the URL is
// checked here, and these errors do not hold it.
function base(baseUrl: string): string {
  const url = URL.parse(baseUrl)
  if (url?.protocol !== 'http:' && url?.protocol !== 'https:') {
    throw new TypeError('baseUrl is not an http or https URL')
  }
  if (url.username || url.password) {
    throw new TypeError('baseUrl holds a user name or a password, which fetch does not send')
  }
  return url.href.replace(/\/+$/, '')
}

/** Calls the server with one bearer token. */
export class Caller extends Methods {
  readonly #base: string
  readonly #token: Token

  /** Made by Client.asUser and Client.asWorker. */
  constructor(base: string, token: Token) {
    super()
    this.#base = base
    this.#token = token
  }

  /** Runs one operation by name with the request body its route takes. */
  async call(operation: string, request: object = {}, options: CallOptions = {}): Promise<Json> {
    const token = typeof this.#token === 'function' ? await this.#token() : this.#token
    const response = await fetch(`${this.#base}/v1/${encodeURIComponent(operation)}`, {
      method: 'POST',
      headers: { authorization: bearer(token), 'content-type': 'application/json' },
      body: JSON.stringify(request),
      // The server redirects nothing. A redirect followed could send the body
      // to another host, or read as the success of a call that never ran.
      redirect: 'manual',
      signal: options.signal,
    })
    if (!response.ok) throw await failure(response)
    return (await response.json()) as Json
  }

  protected override send<Name extends keyof Operations>(
    operation: Name,
    request: Operations[Name]['request'],
    options?: CallOptions,
  ): Promise<Operations[Name]['response']> {
    return this.call(operation, request, options) as Promise<unknown> as Promise<Operations[Name]['response']>
  }
}

/** One per application, for one server. */
export class Client {
  readonly #base: string

  constructor({ baseUrl }: ClientOptions) {
    this.#base = base(baseUrl)
  }

  /** A caller that runs each call as the user the access token names. */
  asUser(token: Token): Caller {
    return new Caller(this.#base, token)
  }

  /** A caller for the queue routes, runQueue and countDue, with a worker token. */
  asWorker(token: Token): Caller {
    return new Caller(this.#base, token)
  }
}
