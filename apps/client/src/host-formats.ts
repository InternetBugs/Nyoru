import { Buffer } from "buffer";
import type { HostSummary } from "./model";

export const hostFormats = { openssh: "OpenSSH", csv: "CSV", json: "JSON" };
export type HostFormat = keyof typeof hostFormats;

export function fileFormat(name: string, fallback: HostFormat): HostFormat {
  if (/\.csv$/i.test(name)) return "csv";
  if (/\.json$/i.test(name)) return "json";
  if (/^(config|ssh_config)$|\.(conf|config)$/i.test(name)) return "openssh";
  return fallback;
}

// The same profile fields are used for preview, clipboard and file output.
export function profile(host: HostSummary) {
  const hostname = host.host ?? "";
  if (!/^[a-zA-Z0-9_.:%-]+$/.test(hostname)) throw new Error("请检查所选主机的地址。");
  return { hostname, port: host.port ?? 22, user: host.username ?? "", label: host.name };
}

function csvField(value: string) {
  // A spreadsheet can evaluate formulas even inside a quoted field.
  const text = /^\s*[=+@-]/.test(value) ? "'" + value : value;
  return /[",\r\n]/.test(text) ? '"' + text.replace(/"/g, '""') + '"' : text;
}

function sshConfig(rows: ReturnType<typeof profile>[]) {
  const aliases = new Set<string>();
  return rows.map(({ hostname, port, user, label }) => {
    const base = label.replace(/[^\p{L}\p{N}._-]+/gu, "-").replace(/^-+|-+$/g, "") || "host";
    let alias = base;
    // A suffix for a duplicate must still fit the Worker's 96-byte label.
    for (let n = 2; aliases.has(alias.toLowerCase()); n++) {
      const suffix = "-" + n;
      const chars = Array.from(base);
      while (Buffer.byteLength(chars.join("") + suffix) > 96) chars.pop();
      alias = chars.join("") + suffix;
    }
    aliases.add(alias.toLowerCase());
    if (/[\x00-\x1f\x7f"]|\\(?:\\|\s|$)/.test(user)) {
      throw new Error("用户名含特殊字符，请改用 JSON 或 CSV 保留原值。");
    }
    const lines = ["Host " + alias, "    HostName " + hostname.replace(/%/g, "%%"), "    Port " + port];
    if (user) lines.push("    User " + (/[\s#'=]/.test(user) ? '"' + user + '"' : user));
    return lines.join("\n");
  }).join("\n\n") + "\n";
}

export function encodeHosts(format: HostFormat, hosts: HostSummary[]) {
  const rows = hosts.map(profile);
  if (format === "json") return JSON.stringify(rows, null, 2) + "\n";
  if (format === "openssh") return sshConfig(rows);
  const records = rows.map(({ hostname, port, user, label }) =>
    [hostname, String(port), user, label].map(csvField).join(","));
  return ["host,port,user,label", ...records].join("\r\n") + "\r\n";
}
