import schema from './request.schema.json' with { type: 'json' }

const variants = new Map(schema.oneOf.map(s => [s.properties.op.const, s]))

// Validate the exact wire representation before handing it to fetch. The Worker
// still checks identity, target, limits and policy on every call.
function encode(request) {
  const body = JSON.stringify(request)
  const value = JSON.parse(body)
  const variant = variants.get(value?.op)
  if (!variant || variant.required.some(k => !Object.hasOwn(value, k))) {
    throw new TypeError('Unknown Agent operation or missing field')
  }
  for (const [k, v] of Object.entries(value)) {
    if (!Object.hasOwn(variant.properties, k)) throw new TypeError('Unexpected Agent field')
    const field = variant.properties[k]
    const valid = field.type === 'integer'
      ? Number.isSafeInteger(v) && v >= field.minimum && (field.maximum == null || v <= field.maximum)
      : typeof v === field.type && (!field.pattern || new RegExp(field.pattern).test(v))
    if (!valid) throw new TypeError('Invalid Agent field')
  }
  return body
}

export function createClient({ origin, token, timeoutMs = 30000 }) {
  const url = new URL(origin)
  const loopback = ['127.0.0.1', '[::1]'].includes(url.hostname)
  if ((url.protocol !== 'https:' && !(url.protocol === 'http:' && loopback)) ||
      url.href !== url.origin + '/') {
    throw new TypeError('Use an HTTPS origin or a numeric loopback HTTP origin')
  }
  if (typeof token !== 'string' || !/^[!-~]{1,512}$/.test(token)) {
    throw new TypeError('Explicit Agent token required')
  }
  if (!Number.isSafeInteger(timeoutMs) || timeoutMs < 1 || timeoutMs > 2147483647) {
    throw new TypeError('Invalid timeout')
  }
  const endpoint = new URL('/v1/rpc', url).href
  async function rpc(request) {
    const body = encode(request)
    try {
      const res = await fetch(endpoint, {
        method: 'POST', redirect: 'error', credentials: 'omit', cache: 'no-store',
        headers: { Authorization: 'Bearer ' + token, 'Content-Type': 'application/json' },
        body, signal: AbortSignal.timeout(timeoutMs),
      })
      const reply = await res.json()
      if (res.ok && reply?.ok === true && Object.hasOwn(reply, 'data')) return reply
      if (reply?.ok === false && typeof reply.code === 'string' && typeof reply.message === 'string') {
        return reply
      }
    } catch {
      // A broken connection can mean a committed write with a missing reply.
    }
    return { ok: false, code: 'RESULT_UNKNOWN', message: 'No confirmed response. Check the original operation before continuing.' }
  }
  return { rpc }
}
