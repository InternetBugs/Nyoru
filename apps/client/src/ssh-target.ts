export type SshTarget = { host: string; port: number; username: string };

// Accept an endpoint only. Never invoke ssh.exe or send a pasted command to a shell.
export function parseTarget(value: string): SshTarget | undefined {
  const raw = value.trim().replace(/^ssh:\/\//i, "");
  if (!raw || /[\s/\\?#\x00-\x1f\x7f]/.test(raw)) return;
  const parts = raw.split("@");
  if (parts.length > 2 || (parts.length === 2 && !/^[a-zA-Z0-9._-]{1,128}$/.test(parts[0]))) return;
  const username = parts.length === 2 ? parts[0] : "";
  const endpoint = parts[parts.length - 1];
  const ipv6 = endpoint.startsWith("[");
  const parsed = ipv6 ? /^\[([a-fA-F0-9:.]+(?:%[a-zA-Z0-9_.-]+)?)\](?::(\d{1,5}))?$/.exec(endpoint)
    : /^([a-zA-Z0-9_][a-zA-Z0-9_.-]*)(?::(\d{1,5}))?$/.exec(endpoint);
  if (!parsed || parsed[1].length > 253 || (ipv6 && !parsed[1].includes(":"))) return;
  const port = Number(parsed[2] ?? 22);
  if (port < 1 || port > 65535) return;
  return { host: parsed[1], port, username };
}
