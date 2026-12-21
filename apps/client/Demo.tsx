// Separate entry. No IPC calls, filesystem discovery or real shell launches.
import { mount } from "nsh";
import { Window } from "nsh/desktop";
import { useTransport } from "./src/client";
import type { Frame } from "./src/model";
import { WorkspaceShell } from "./src/workspace";

const hosts = ["Blog", "Staging"].map((name, i) => ({
  id: "demo-" + i, name, username: "demo", host: name.toLowerCase() + ".example.test", unlocked: true, port: 22,
}));
const sessions: Frame[] = [];
function session(index: number) {
  const host = hosts[index];
  const name = host.name;
  const frame: Frame = { session_id: "demo-session-" + sessions.length, host_id: host.id,
    name, kind: "ssh", status: "live", epoch: 1, seq: 1, cols: 100, rows: 30,
    controller: "owner", can_write: true, private: false, screen: name + " · 仅模拟按键回显\r\n$ ", ansi: "",
    events: [], reset: true, gap: false, alt: false };
  sessions.push(frame);
  return frame;
}
const first = session(0);
first.can_write = false;
first.controller = "muse";
first.note = "请接管并检查文章预览。";
first.screen = "demo@blog  ~/site\r\n$ preview --check\r\n✓  12 篇文章已就绪\r\n$ ";
session(1);

useTransport({
  start: async () => "nyoru-virtual-demo",
  rpc: async raw => {
    const request = JSON.parse(raw);
    const { op, session_id } = request;
    const ok = (data: unknown) => JSON.stringify({ ok: true, data });
    const denied = () => JSON.stringify({ ok: false, code: "DEMO", message: "演示模式只提供虚构会话和输入回显，不会连接主机。" });
    if (op === "whoami") return ok({ id: "owner", owner: true, role: "owner", local: false, demo: true });
    if (op === "hosts") return ok(hosts);
    if (op === "import_commit") {
      const added = [];
      for (const item of request.entries) {
        if (hosts.some(h => h.host === item.hostname)) continue;
        const id = "demo-" + hosts.length;
        hosts.push({ id, name: item.label, host: item.hostname, username: item.user, port: item.port, unlocked: true });
        added.push(id);
      }
      return ok({ added });
    }
    if (op === "sessions") return ok(sessions);
    if (op === "open") return ok(session(hosts.findIndex(h => h.id === request.host_id)));
    const f = sessions.find(item => item.session_id === session_id);
    if (!f) return denied();
    if (op === "observe") return ok({ ...f, reset: f.seq !== request.after });
    if (op === "takeover") { f.epoch++; f.controller = "owner"; f.recipient = null; f.can_write = true; }
    else if (!f.can_write || f.epoch !== request.epoch) return denied();
    else if (op === "handoff") { f.epoch++; f.controller = null; f.can_write = false; f.recipient = request.to; f.note = request.note; }
    else if (op === "close") { f.status = "ended"; f.can_write = false; }
    else if (op === "resize") { f.cols = request.cols; f.rows = request.rows; f.seq++; }
    else if (op === "input") {
      f.screen = (f.screen + request.data.replace(/[^\r\n\x20-\x7e\u3000-\u9fff]/g, "").replace(/\r\n?|\n/g, "\r\n演示模式，未执行命令。\r\n$ ")).slice(-10000);
      f.seq++;
    } else if (op !== "heartbeat") return denied();
    return ok(f);
  },
});
mount(() => <Window id="demo" title="Nyoru · 演示" titleBar={{ style: "hidden", controls: "app" }}
  defaultSize={{ width: 1220, height: 780 }} minSize={{ width: 840, height: 540 }}><WorkspaceShell /></Window>);
