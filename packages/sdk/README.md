# Nyoru Agent SDK

工作区内的 `@nyoru/sdk` 提供 ESM 客户端和 TypeScript 声明。使用 Node.js 22.12 以上版本。调用方通过环境注入已授权的实例身份。无需读取本地凭据文件。

```js
import { createClient } from '@nyoru/sdk'

const { rpc } = createClient({
  origin: process.env.NYORU_ORIGIN,
  token: process.env.NYORU_TOKEN,
})
const result = await rpc({ op: 'tasks' })
if (!result.ok) throw new Error(result.code)
console.log(result.data.length)
```

- 来源使用 HTTPS 或本机 `http://127.0.0.1:端口`、`http://[::1]:端口`。请求发往 `/v1/rpc`，禁止跳转，默认超时 30 秒，可通过 `timeoutMs` 调整。
- [请求类型](request.d.ts) 与 [JSON Schema](request.schema.json) 由公开操作表生成。参数无效时本地抛错。服务拒绝时检查 `ok`、`code` 和 `message`。身份、任务和收据提供具体响应类型，其他操作的返回数据由调用方核对。
- 写操作需预先分配并保存 `request_id`。连接中断或回包无效时客户端返回 `RESULT_UNKNOWN`，不自动重试。用原实例调用 `rpc({op: 'operation', id: request_id})` 查询，再核对终端。
- 在仓库根目录运行 `pnpm check:api` 检查契约、客户端和类型。只读自检流程见 [Agent 接入说明](../../docs/agent-api.md)。
