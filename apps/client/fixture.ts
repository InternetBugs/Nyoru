import { open, type OpenOptions, type Platform } from "nsh/test";
import type { Frame, RpcArgs } from "./src/model";

export function sample(id = "demo", owner = true): Frame {
  return { session_id: id, host_id: "test-host", kind: "ssh", name: "测试终端 " + id, epoch: 1, seq: 2, status: "live",
    controller: owner ? "owner" : "muse", can_write: owner, cols: 80, rows: 24, events: [],
    screen: "中文 é", ansi: "\x1b[31m中文\x1b[0m é", reset: true, gap: false, alt: false };
}

export async function fixture(sessions: Frame[] = [], respond?: (op: string, r: RpcArgs) => unknown,
  options: { invitation?: string; clipboard?: string; storage?: Record<string, string>; width?: number;
    stunIp?: (region: string, ipv6: boolean) => Promise<string>;
    agentSetup?: (action: string, id: string, token: string) => Promise<string>;
    network?: OpenOptions["network"];
    platform?: Platform; readPrivateKey?: (path: string) => Promise<string> } = {}) {
  const requests: (RpcArgs & { op: string })[] = [];
  const app = await open("./App.tsx", {
    width: 1200, height: 800, ...options,
    modules: { "nyoru-native": {
      "Nyoru.invitation": async () => options.invitation ?? "",
      "Nyoru.agentSetup": options.agentSetup ?? (async () => { throw new Error("未配置接入测试"); }),
      "Nyoru.readPrivateKey": options.readPrivateKey ?? (async () => { throw new Error("未提供测试私钥"); }),
      "Nyoru.stunIp": options.stunIp ?? (async () => ""),
      "Nyoru.desktopSettings": async () => "{}",
      "Nyoru.start": async () => "test-home",
      "Nyoru.rpc": async (raw: string) => {
        const r = JSON.parse(raw);
        requests.push(r);
        const override = await respond?.(r.op, r);
        if (override !== undefined) return JSON.stringify(override);
        const f = sessions.find(t => t.session_id === r.session_id);
        let data: unknown = {};
        switch (r.op) {
          case "whoami": data = { id: "owner", owner: true, local: true, role: "owner", version: "test" }; break;
          case "hosts": data = []; break;
          case "system_known_hosts": data = { fingerprints: [] }; break;
          case "sessions": data = sessions; break;
          case "open": {
            const item = sample("term" + (sessions.length + 1));
            item.host_id = String(r.host_id);
            sessions.push(item);
            data = item;
            break;
          }
          case "handoff": Object.assign(f!, { can_write: false, controller: null, recipient: r.to, epoch: f!.epoch + 1 }); break;
          case "claim": f!.claimed_by = "owner"; break;
          case "takeover": case "accept": Object.assign(f!, { can_write: true, controller: "owner", recipient: null, claimed_by: null, epoch: f!.epoch + 1 }); break;
          case "close": Object.assign(f!, { can_write: false, status: "ended" }); break;
          case "resize": Object.assign(f!, { cols: r.cols, rows: r.rows, seq: f!.seq + 1 }); break;
          case "observe": data = r.after === f?.seq ? { ...f, ansi: "", reset: false } : f; break;
        }
        return JSON.stringify({ ok: true, data: f && r.op !== "observe" ? f : data });
      },
    } },
  });
  await app.waitFor("id:workspace-ready");
  return { app, requests, writes: () => requests.filter(r => r.op === "input") };
}
