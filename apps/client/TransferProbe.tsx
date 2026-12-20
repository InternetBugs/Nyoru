// Windows test entry only. Exercise the production transfer code and native
// file writer on synthetic data in a disposable loopback fixture workspace.
import { Text, mount, signal } from "nsh";
import { Window } from "nsh/desktop";
import { client, localCall, type Rpc } from "./src/client";
import type { HostSummary, RpcArgs } from "./src/model";
import { Transfer } from "./src/transfer";

const result = signal("Checking isolated fixture");
async function exercise() {
  const home = await client.start();
  if (!/[\\/]nyoru-nsh-xfer-[a-z0-9_-]+[\\/]runtime$/i.test(home)) throw new Error("workspace");
  const profiles = await localCall<HostSummary[]>("hosts");
  const host = profiles[0];
  if (profiles.length !== 1 || host.name !== "loopback-transfer" || host.host !== "127.0.0.1") throw new Error("fixture");
  const data = new Uint8Array(2 * 524288 + 137);
  for (let i = 0; i < data.length; i++) data[i] = (i * 37 + 19) & 255;
  const path = "fixture.bin";
  let task: Transfer;
  let chunks = 0;
  let reads = 0;
  const withPause: Rpc = async <T,>(op: string, args: RpcArgs = {}) => {
    const reply = await localCall<T>(op, args);
    if (op === "file_transfer_chunk" && ++chunks === 1) task.pause();
    if (op === "file_transfer_status") reads++;
    return reply;
  };
  for (const upload of [true, false]) {
    chunks = reads = 0;
    task = new Transfer(host.id, path, upload ? { file: new Blob([data]), overwrite: false } :
      { destination: home + "/received.bin", size: data.length }, withPause);
    result.set(upload ? "Uploading" : "Downloading");
    await task.run();
    if (task.state() !== "paused" || task.offset() !== 524288) throw new Error("pause");
    await task.run();
    if (task.state() !== "done" || task.offset() !== data.length || chunks !== 3 || reads !== 1) throw new Error("resume");
  }
  result.set("Transfer verified");
}
mount(() => <Window id="transfer-test" title="Transfer test"><Text>{result()}</Text></Window>);
void exercise().catch(() => result.set("Failed while " + result()));
