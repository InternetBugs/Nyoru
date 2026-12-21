import { View, cleanup, signal } from "nsh";
import type { HostSummary } from "./model";
import { busy, identity, run } from "./session-state";
import { KeyPicker, canManageKeys, pickPrivateKey } from "./ssh-keys";
import { Action, Field, Note } from "./ui";

export function loginFields(host?: HostSummary) {
  const method = signal(host?.ssh_key_id ? "密钥库" : identity()?.agent_available ? "ssh-agent" : "密码");
  const keyId = signal(host?.ssh_key_id ?? "");
  const storage = signal("仅本次");
  const secret = signal("");
  const show = signal(false);
  const key = signal("");
  const file = signal("");
  const path = signal("");
  const pass = signal("");
  const vault = signal("");
  function clear() {
    secret.set(""); show.set(false); key.set(""); file.set(""); path.set("");
    keyId.set(""); pass.set(""); vault.set(""); storage.set("仅本次");
  }
  cleanup(clear);
  function auth() {
    switch (method()) {
      case "密钥库": return { kind: "saved_key", key_id: keyId(), passphrase: pass() };
      case "ssh-agent": return { kind: "agent" };
      case "2FA / 交互": return { kind: "keyboard_interactive", answers: [] };
      case "私钥路径": return { kind: "keyfile", path: path().trim(), passphrase: pass() || undefined };
      case "私钥": return { kind: "key", pem: key(), passphrase: pass() || undefined };
      default: return { kind: "password", secret: secret() };
    }
  }
  function ready(temporary = false) {
    if (!temporary && storage() === "保管口令" && (!vault().trim() || Array.from(vault()).length < 8)) return false;
    switch (method()) {
      case "密钥库": return !!keyId() && !!pass();
      case "私钥路径": return !!path().trim();
      case "私钥": return !!key();
      case "密码": return !!secret();
      default: return true;
    }
  }
  function fields() {
    return { auth: auth(), system_keychain: storage() === "系统密钥库",
      vault_passphrase: storage() === "保管口令" ? vault() : undefined };
  }
  return { method, keyId, storage, secret, show, file, path, pass, vault, clear, auth, ready, fields,
    choose: () => run(async () => {
      const picked = await pickPrivateKey();
      if (!picked) return;
      if (!picked.pem.includes("PRIVATE KEY-----")) throw new Error("请选择私钥文件，公钥文件不能用于登录。");
      key.set(picked.pem); file.set(picked.name); pass.set("");
    }),
  };
}

export function LoginFields(p: { login: ReturnType<typeof loginFields>; temporary?: boolean; bound?: string }) {
  const l = p.login;
  const methods = ["密码", ...(canManageKeys() ? ["密钥库"] : []), "ssh-agent", "私钥", "私钥路径", "2FA / 交互"];
  const persist = () => !p.temporary && l.method() !== "密钥库" && l.method() !== "2FA / 交互";
  return <View class="gap-2.5">
    <If when={!p.bound}>
      <View class="flex-row flex-wrap gap-1.5"><Each of={methods}>{item =>
        <Action small label={item()} disabled={busy()} selected={l.method() === item()} onPress={() => {
          if (l.method() !== item()) { l.clear(); l.method.set(item()); }
        }} />}
      </Each></View>
    </If>
    <If when={l.method() === "密钥库"}>
      <If when={!!p.bound}><Note text={"SSH 密钥 · " + p.bound} /></If>
      <If when={!p.bound}>
        <KeyPicker id={l.keyId()} select={id => { l.pass.set(""); l.keyId.set(id); }} />
      </If>
      <If when={!!l.keyId()}><Field secret label="密钥保管口令" value={l.pass()} set={l.pass.set} readonly={busy()} /></If>
    </If>
    <If when={l.method() === "ssh-agent"}>
      <Note text={identity()?.agent_available ? "使用本机 ssh-agent 中的密钥登录。" : "未检测到运行中的 ssh-agent，可切换到密码或私钥。"} />
    </If>
    <If when={l.method() === "2FA / 交互"}><Note text="连接后按服务器提示输入验证码或密码。" /></If>
    <If when={l.method() === "密码"}>
      <View class="flex-row items-end gap-2">
        <View class="min-w-0 flex-1"><Field secret={!l.show()} value={l.secret()} set={l.secret.set} label="登录密码" readonly={busy()} /></View>
        <Action quiet label={l.show() ? "隐藏" : "显示"} onPress={() => l.show.set(!l.show())} />
      </View>
    </If>
    <If when={l.method() === "私钥"}>
      <Action label={l.file() ? "重新选择私钥文件" : "选择私钥文件"} disabled={busy()} onPress={l.choose} />
      <If when={!!l.file()}><Note text={l.file()} /></If>
    </If>
    <If when={l.method() === "私钥路径"}>
      <Field value={l.path()} set={l.path.set} label="本机私钥路径，例如 ~/.ssh/id_ed25519" max={512} />
    </If>
    <If when={l.method() === "私钥" || l.method() === "私钥路径"}>
      <Field secret value={l.pass()} set={l.pass.set} label="私钥口令，可选" readonly={busy()} />
    </If>
    <If when={persist()}>
      <View class="flex-row flex-wrap gap-1.5"><Each of={["仅本次", "保管口令", "系统密钥库"]}>{item =>
        <Action small label={item()} disabled={busy()} selected={l.storage() === item()}
          onPress={() => { l.vault.set(""); l.storage.set(item()); }} />}
      </Each></View>
      <If when={l.storage() === "保管口令"}><Field secret value={l.vault()} set={l.vault.set} label="凭据保管口令" /></If>
      <Note text={l.storage() === "系统密钥库" ? "系统密钥库允许后台重启后自动解锁。" :
        l.storage() === "保管口令" ? "口令至少 8 个字符，重启后台后需要再次输入。" : "凭据仅保留到手动锁定或后台退出。"} />
    </If>
  </View>;
}
