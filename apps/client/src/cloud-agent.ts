// The public gateway authenticates against the Worker that serves this origin.
export function cloudOrigin(raw: string) {
  const text = raw.trim();
  if (!/^https:\/\/[^\s/?#@\\]+\/?$/i.test(text)) return "";
  try {
    const url = new URL(text);
    const host = url.hostname.toLowerCase();
    if (host === "localhost" || host.endsWith(".localhost") || host === "[::1]" ||
      host.startsWith("127.") || host === "0.0.0.0" || host === "[::]") return "";
    return url.origin;
  } catch { return ""; }
}

export type Scope = { mode: "observe" | "approve" | "operate"; ttl_seconds: number; host_ids: string[] };
export type Check = { id: string; role: Scope["mode"]; hosts: number; tasks: number; tools: string[] };

export function cloudCommands(origin: string, id: string, scope: Scope) {
  // Use only IDs accepted by the Worker in the copyable shell commands.
  if (!scope.host_ids.length || scope.host_ids.length > 256 ||
      ![id, ...scope.host_ids].every(key => /^[A-Za-z0-9._-]{1,96}$/.test(key))) {
    throw new Error("请核对服务器上的主机 ID。一次最多选择 256 台主机。");
  }
  const hosts = scope.host_ids.map(host => "--host=" + host).join(" ");
  return {
    origin,
    grant: "python3 admin.py grant " + id + " " + hosts + " --mode " + scope.mode + " --hours " + scope.ttl_seconds / 3600,
    revoke: "python3 admin.py revoke " + id,
    prompt: "请创建名为 Nyoru 的自定义连接器，使用 " + origin + "/openapi.json 。" +
      "仅访问 " + origin + "，用安全凭据栏填写 Bearer 令牌。先只调用 GET /v1/whoami、GET /v1/hosts 和 GET /v1/tasks，" +
      "检查 ok 为 true、实例 ID 是 " + id + "，并报告可见主机数和任务数。",
  };
}

export async function checkCloud(origin: string, id: string, scope: Scope, token: string): Promise<Check> {
  if (!origin || cloudOrigin(origin) !== origin || !/^[a-f0-9]{64}$/i.test(token)) throw new Error("请检查 HTTPS 地址和实例令牌。");
  const signal = AbortSignal.timeout(12000);
  async function get(path: string) {
    try {
      const response = await fetch(origin + path, {
        signal, credentials: "omit", redirect: "error", cache: "no-store",
        headers: path === "/openapi.json" ? {} : { Authorization: "Bearer " + token },
      });
      if (response.status === 401 || response.status === 403) return { ok: false };
      if (!response.ok) throw new Error();
      return await response.json();
    } catch { throw new Error("无法读取 " + path + "，请检查 HTTPS 域名和服务器的 Agent 入口。"); }
  }
  const schema = await get("/openapi.json");
  const tools = Object.keys(schema?.paths ?? {}).filter(path => /^\/v1\/\w+$/.test(path)).map(path => path.slice(4));
  if (!["whoami", "hosts", "tasks"].every(name => tools.includes(name))) throw new Error("此地址缺少 Nyoru 的只读接口。");
  const me = await get("/v1/whoami");
  if (me?.ok !== true || me.data?.instance_id !== id || me.data?.role !== scope.mode || me.data?.owner !== false) {
    throw new Error("实例或权限不匹配，请核对本次签发的令牌和有效期。");
  }
  const hosts = await get("/v1/hosts");
  const tasks = await get("/v1/tasks");
  if (hosts?.ok !== true || !Array.isArray(hosts.data) || tasks?.ok !== true || !Array.isArray(tasks.data)) {
    throw new Error("无法读取授权主机或任务，请核对服务器端授权。");
  }
  const visible = new Set(hosts.data.map((host: { id: string }) => host.id));
  if (visible.size !== scope.host_ids.length || scope.host_ids.some(host => !visible.has(host))) {
    throw new Error("服务器返回的主机范围和选择不一致，请核对签发命令。");
  }
  return { id, role: scope.mode, tools, hosts: visible.size, tasks: tasks.data.length };
}
