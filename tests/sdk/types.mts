import type { AgentClient } from '../../packages/sdk/index.js'

declare const client: AgentClient
const result = await client.rpc({ op: 'tasks' })
if (result.ok) {
  const { session_id, epoch } = result.data[0]
  await client.rpc({ op: 'claim', session_id, epoch, request_id: 'claim-1' })
  // @ts-expect-error a write must carry a request ID
  await client.rpc({ op: 'claim', session_id, epoch })
}
// @ts-expect-error the public SDK has no owner-only operations
await client.rpc({ op: 'takeover', session_id: 's1', epoch: 2, request_id: 'r1' })
