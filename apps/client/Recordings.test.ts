import { expect, test } from "nsh/test";
import { fixture, sample } from "./fixture";

const meta = { session_id: "fixture", host_label: "loopback", started: 10, ended_reason: "ended", frames: 2 };
test("replays paginated output with split UTF-8 without sending any terminal input", async () => {
  const { app, requests, writes } = await fixture([], (op, r) => {
    if (op === "events") return { ok: true, data: [] };
    if (op === "recording_list") return { ok: true, data: { recordings: [meta] } };
    if (op === "recording_read") {
      const frame = r.after_seq === 0 ? { seq: 1, t_ms: 0, data_b64: "5Lg=" } : { seq: 2, t_ms: 40, data_b64: "reaWhw==" };
      return { ok: true, data: { frames: [frame], meta, last_seq: frame.seq } };
    }
  });
  await app.press("协作与管理");
  await app.press("活动");
  await app.press("会话录像");
  await app.press("回放");
  await app.waitUntil(() => app.texts().join("").includes("中文"));
  expect(requests.filter(r => r.op === "recording_read").map(r => r.after_seq)).toEqual([0, 1]);
  await app.press("从头播放");
  await app.waitUntil(() => app.texts().join("").includes("中文"));
  await app.press("返回录像");
  await app.press("删除录像");
  expect(requests.some(r => r.op === "recording_delete")).toBe(false);
  await app.press("确认永久删除录像");
  expect(requests.find(r => r.op === "recording_delete")?.session_id).toBe("fixture");
  expect(writes().length).toBe(0);
  expect(JSON.stringify(app.storage())).not.toContain("中文");
});

test("only starts a recording after confirmation on a public live SSH session", async () => {
  const f = { ...sample(), kind: "ssh", recording: false };
  const { app, requests } = await fixture([f], op => {
    if (op === "recording_list") return { ok: true, data: { recordings: f.recording ? [{ ...meta, session_id: f.session_id, ended_reason: "live" }] : [] } };
    if (op === "recording_start") { f.recording = true; return { ok: true, data: f }; }
  });
  await app.press("id:session-demo");
  await app.press("更多操作");
  await app.press("录像");
  await app.press("录制当前会话");
  expect(requests.some(r => r.op === "recording_start")).toBe(false);
  await app.press("确认录制当前会话");
  expect(requests.find(r => r.op === "recording_start")?.session_id).toBe("demo");
  expect(app.count("text:停录并删除")).toBe(1);
});
