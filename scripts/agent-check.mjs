// Read-only preflight for an authorized, synthetic task. Never log the task body.
import { createClient } from '../packages/sdk/index.js'

async function check() {
  const { NYORU_ORIGIN: origin, NYORU_TOKEN: token, NYORU_TEST_TASK: task } = process.env
  if (!origin || !token || !task) throw Error()
  const { rpc } = createClient({ origin, token })
  const who = await rpc({ op: 'whoami' })
  if (!who.ok) return { ok: false, code: who.code }
  const { instance_id, owner, version } = who.data
  if (owner !== false || typeof instance_id !== 'string' || instance_id === 'owner' ||
      !/^[a-zA-Z0-9._-]{1,96}$/.test(instance_id) || typeof version !== 'string' ||
      !/^[0-9]+\.[0-9]+\.[0-9]+([+-][A-Za-z0-9.+-]+)?$/.test(version)) throw Error()
  const tasks = await rpc({ op: 'tasks' })
  if (!tasks.ok) return { ok: false, code: tasks.code }
  if (!tasks.data.some(t => t.session_id === task)) return { ok: false, code: 'NOT_FOUND' }
  return { ok: true, instance_id, version, visible: true }
}

try {
  const result = await check()
  if (!result.ok && !/^[A-Z_]{1,64}$/.test(result.code)) throw Error()
  console.log(JSON.stringify(result))
  if (!result.ok) process.exitCode = 1
} catch {
  console.error('Check NYORU_ORIGIN, NYORU_TOKEN and NYORU_TEST_TASK. Use an isolated Agent grant.')
  process.exitCode = 1
}
