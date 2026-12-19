import assert from 'node:assert/strict'
import { test } from 'node:test'
import { createClient } from '../../packages/sdk/index.js'

const origin = 'http://127.0.0.1:12345'
const token = 'isolated-test'
const input = { op: 'input', session_id: 's1', epoch: 1, data: 'hello', request_id: 'r1' }

test('requires explicit credentials and a trustworthy origin', () => {
  const withUser = new URL('https://example.invalid')
  withUser.username = 'fixture'
  for (const unsafe of ['http://example.invalid', 'https://example.invalid/api',
    withUser.href, origin + '?query', origin + '#x', 'file:///']) {
    assert.throws(() => createClient({ origin: unsafe, token }))
  }
  assert.throws(() => createClient({ origin }))
  assert.throws(() => createClient({ origin, token: 'bad\nvalue' }))
  assert.doesNotThrow(() => createClient({ origin: 'https://example.invalid', token }))
})

test('invalid field, missing request ID and management ops never reach transport', async t => {
  const fetch = t.mock.method(globalThis, 'fetch', () => { throw Error() })
  const { rpc } = createClient({ origin, token })
  for (const request of [{ op: 'grant' }, { ...input, token }, { ...input, epoch: -1 },
    { ...input, request_id: undefined }, { ...input, request_id: ' ' }, { ...input, epoch: 0.1 },
    { ...input, op: 'takeover' }, { ...input, epoch: Number.MAX_SAFE_INTEGER + 1 }]) {
    await assert.rejects(rpc(request))
  }
  assert.equal(fetch.mock.callCount(), 0)
})

test('lost response never repeats input and transport does not follow redirects', async t => {
  const fetch = t.mock.method(globalThis, 'fetch', () => { throw Error('lost') })
  const { rpc } = createClient({ origin, token })
  assert.equal((await rpc(input)).code, 'RESULT_UNKNOWN')
  assert.equal(fetch.mock.callCount(), 1)
  const [url, options] = fetch.mock.calls[0].arguments
  assert.equal(url, origin + '/v1/rpc')
  assert.equal(options.redirect, 'error')
  assert.equal(options.credentials, 'omit')
  assert.equal(options.headers.Authorization, 'Bearer ' + token)
  assert.deepEqual(JSON.parse(options.body), input)
})

test('keeps business errors and refuses malformed success replies', async t => {
  const error = { ok: false, code: 'FORBIDDEN', message: 'denied' }
  const fetch = t.mock.method(globalThis, 'fetch', () => Response.json(error, { status: 403 }))
  const { rpc } = createClient({ origin, token })
  assert.deepEqual(await rpc(input), error)
  fetch.mock.mockImplementation(() => Response.json({ ok: true }))
  assert.equal((await rpc(input)).code, 'RESULT_UNKNOWN')
  assert.equal(fetch.mock.callCount(), 2)
})
