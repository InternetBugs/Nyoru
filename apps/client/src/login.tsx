import { Text, View, cleanup, signal } from "nsh";
import { Checkbox } from "nsh/base";
import type { HostSummary } from "./model";
import { busy, identity, run } from "./session-state";
import { KeyPicker, canManageKeys, pickPrivateKey } from "./ssh-keys";
import { theme } from "./theme";
import { Action, Field, Icon, Note } from "./ui";

export function loginFields(host?: HostSummary) {
  const method = signal(host?.ssh_key_id ? "密钥库" : identity()?.agent_available ? "ssh-agent" : "密码");
  const keyId = signal(host?.ssh_key_id ?? "");
  const legacy = signal(!!host?.ssh_key_legacy);
  const remember = signal(method() === "密码");
  const saveLabel = () => {
    switch (method()) {
      case "密码": return "保存密码";
      case "私钥": return "保存私钥";
      case "私钥路径": return "记住私钥路径";
      case "ssh-agent": return "记住登录方式";
      default: return "";
    }
  };
  const secret = signal("");
  const show = signal(false);
  const key = signal("");
  const file = signal("");
  const path = signal("");
  const pass = signal("");
  function clear() {
    secret.set(""); show.set(false); key.set(""); file.set(""); path.set("");
    keyId.set(""); legacy.set(false); pass.set(""); remember.set(method() === "密码");
  }
  cleanup(clear);
  function auth() {
    switch (method()) {
      case "密钥库": return { kind: "saved_key", key_id: keyId(), ...(legacy() ? { passphrase: pass() } : {}) };
      case "ssh-agent": return { kind: "agent" };
      case "2FA / 交互": return { kind: "keyboard_interactive", answers: [] };
      case "私钥路径": return { kind: "keyfile", path: path().trim(), passphrase: pass() || undefined };
      case "私钥": return { kind: "key", pem: key(), passphrase: pass() || undefined };
      default: return { kind: "password", secret: secret() };
    }
  }
  function ready() {
    switch (method()) {
      case "密钥库": return !!keyId() && (!legacy() || !!pass());
      case "私钥路径": return !!path().trim();
      case "私钥": return !!key();
      case "密码": return !!secret();
      default: return true;
    }
  }
  function fields() {
    return { auth: auth(), save_credential: saveLabel() ? remember() : undefined };
  }
  return { method, keyId, legacy, remember, saveLabel, secret, show, file, path, pass, clear, auth, ready, fields,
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
  return <View class="gap-2.5">
    <If when={!p.bound}>
      <View class="flex-row flex-wrap gap-1.5"><Each of={methods}>{item =>
        <Action small label={item()} disabled={busy()} selected={l.method() === item()} onPress={() => {
          if (l.method() !== item()) { l.method.set(item()); l.clear(); }
        }} />}
      </Each></View>
    </If>
    <If when={l.method() === "密钥库"}>
      <If when={!!p.bound}><Note text={"SSH 密钥 · " + p.bound} /></If>
      <If when={!p.bound}>
        <KeyPicker id={l.keyId()} select={(id, legacy) => { l.pass.set(""); l.legacy.set(!!legacy); l.keyId.set(id); }} />
      </If>
      <If when={l.legacy()}><Field secret label="旧版密钥口令，仅需一次" value={l.pass()} set={l.pass.set} readonly={busy()} /></If>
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
    <If when={!p.temporary && !!l.saveLabel()}>
      <Checkbox class="h-7 flex-row items-center self-start gap-2" checked={l.remember()} disabled={busy()}
        accessibilityLabel={l.saveLabel()} onChange={event => l.remember.set(event.checked)}
        indicatorClass="h-4 w-4 items-center justify-center rounded-[4px] border"
        indicatorStyle={{ backgroundColor: l.remember() ? theme().accent : theme().bgInput,
          borderColor: l.remember() ? theme().accent : theme().borderStrong }}
        indicator={<If when={l.remember()}><Icon name="check" size={13} stroke={3} color={theme().accentText} /></If>}>
        <Text class="text-sm" style={{ color: theme().textSecondary }}>{l.saveLabel()}</Text>
      </Checkbox>
    </If>
  </View>;
}
