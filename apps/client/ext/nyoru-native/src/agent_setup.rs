//! User-scoped stdio configuration. Only the generated entry crosses the UI bridge.
use nyoru_agent::credentials;
use serde_json::{Value, json};
use std::{env, fs, io::Write, path::PathBuf};
use tempfile::NamedTempFile;
use toml_edit::{Array, DocumentMut, Item, Table, value};

mod probe;
#[cfg(test)]
mod tests;

const CONFLICT: &str = "同名 MCP 配置已存在或已被修改，请检查后再操作。";
const INVALID: &str = "无法解析原有 MCP 配置，请检查文件格式。";
const CHANGED: &str = "配置文件正在使用或内容已变化，请重新预览。";

struct Setup {
    id: String,
    codex: bool,
    // Generic stdio clients receive a copyable snippet, with no file access.
    file: Option<PathBuf>,
    home: PathBuf,
    command: PathBuf,
}

impl Setup {
    fn current(id: String) -> Result<Self, String> {
        let (prefix, nonce) = id.rsplit_once('-').ok_or("实例 ID 无效")?;
        if nonce.len() != 12 || !nonce.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("实例 ID 无效".into());
        }
        let user = env::home_dir().ok_or("无法定位用户目录")?;
        let file = match prefix {
            "nyoru-codex" => Some(
                env::var_os("CODEX_HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| user.join(".codex"))
                    .join("config.toml"),
            ),
            "nyoru-claude" => Some(
                env::var_os("CLAUDE_CONFIG_DIR")
                    .map(PathBuf::from)
                    .unwrap_or(user)
                    .join(".claude.json"),
            ),
            "nyoru-mcp" => None,
            _ => return Err("未知的 Agent 平台".into()),
        };
        let home = nyoru_protocol::default_home();
        let command = super::service_dir()?.join(format!("nyoru{}", env::consts::EXE_SUFFIX));
        if file
            .iter()
            .chain([&home, &command])
            .any(|p| !p.is_absolute() || p.to_str().is_none())
        {
            return Err("请使用有效的绝对路径。".into());
        }
        Ok(Self {
            codex: prefix == "nyoru-codex",
            id,
            file,
            home,
            command,
        })
    }

    fn args(&self) -> [&str; 5] {
        [
            "--data-dir",
            self.home.to_str().unwrap(),
            "mcp",
            "--instance",
            &self.id,
        ]
    }

    fn toml_entry(&self) -> Table {
        let mut table = Table::new();
        table["command"] = value(self.command.to_str().unwrap());
        table["args"] = value(self.args().into_iter().collect::<Array>());
        table
    }

    fn json_entry(&self) -> Value {
        json!({"type":"stdio", "command":self.command, "args":self.args()})
    }

    fn read(&self) -> Result<Option<String>, String> {
        let Some(file) = &self.file else {
            return Ok(None);
        };
        match file.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Ok(m) if m.is_file() && m.len() <= 16 * 1024 * 1024 => (),
            _ => return Err("请选择常规配置文件，大小上限为 16 MiB。".into()),
        }
        fs::read_to_string(file)
            .map(Some)
            .map_err(|_| "无法读取 Agent 配置。".into())
    }

    // Return None only when removal is already complete. Never replace a foreign entry.
    fn edit(&self, original: Option<&str>, remove: bool) -> Result<Option<String>, String> {
        if self.codex {
            let mut doc = original
                .unwrap_or_default()
                .parse::<DocumentMut>()
                .map_err(|_| INVALID)?;
            if !doc.contains_key("mcp_servers") {
                let mut servers = Table::new();
                servers.set_implicit(true);
                doc["mcp_servers"] = Item::Table(servers);
            }
            let servers = doc["mcp_servers"].as_table_like_mut().ok_or(INVALID)?;
            if remove {
                let Some(entry) = servers.get(&self.id) else {
                    return Ok(None);
                };
                let entry = entry.as_table_like().ok_or(CONFLICT)?;
                let args = entry.get("args").and_then(Item::as_array).ok_or(CONFLICT)?;
                if entry.len() != 2
                    || entry.get("command").and_then(Item::as_str) != self.command.to_str()
                    || !args
                        .iter()
                        .map(|arg| arg.as_str())
                        .eq(self.args().map(Some))
                {
                    return Err(CONFLICT.into());
                }
                servers.remove(&self.id);
            } else {
                if servers.contains_key(&self.id) {
                    return Err(CONFLICT.into());
                }
                servers.insert(&self.id, Item::Table(self.toml_entry()));
            }
            return Ok(Some(doc.to_string()));
        }
        let mut doc: Value = serde_json::from_str(original.unwrap_or("{}")).map_err(|_| INVALID)?;
        let root = doc.as_object_mut().ok_or(INVALID)?;
        let servers = root
            .entry("mcpServers")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or(INVALID)?;
        if remove {
            let Some(entry) = servers.get(&self.id) else {
                return Ok(None);
            };
            if *entry != self.json_entry() {
                return Err(CONFLICT.into());
            }
            servers.remove(&self.id);
        } else {
            if servers.contains_key(&self.id) {
                return Err(CONFLICT.into());
            }
            servers.insert(self.id.clone(), self.json_entry());
        }
        Ok(Some(
            serde_json::to_string_pretty(&doc).map_err(|_| INVALID)? + "\n",
        ))
    }

    fn publish(&self, original: Option<&str>, updated: &str) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let parent = file.parent().ok_or(INVALID)?;
        fs::create_dir_all(parent).map_err(|_| "无法创建配置目录。")?;
        let mut temp = NamedTempFile::new_in(parent).map_err(|_| "无法创建临时配置。")?;
        temp.write_all(updated.as_bytes())
            .and_then(|_| temp.as_file().sync_all())
            .map_err(|_| "无法保存配置，请检查磁盘空间。")?;
        if original.is_none() {
            temp.persist_noclobber(file).map_err(|_| CHANGED)?;
        } else {
            // Windows blocks replacement while the destination itself is locked.
            let lock = fs::File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(self.home.join("agent-setup.lock"))
                .map_err(|_| CHANGED)?;
            lock.try_lock().map_err(|_| CHANGED)?;
            if self.read()?.as_deref() != original {
                return Err(CHANGED.into());
            }
            temp.persist(file)
                .map_err(|_| "无法替换配置，请关闭正在写入的应用后重试。")?;
        }
        Ok(())
    }

    async fn execute(&self, action: &str, token: &str) -> Result<Value, String> {
        if action == "remove" {
            credentials::remove(&self.home, &self.id).map_err(|_| "无法清理系统凭据。")?;
            let original = self.read()?;
            if let Some(updated) = self.edit(original.as_deref(), true)? {
                self.publish(original.as_deref(), &updated)?;
            }
            return Ok(json!({}));
        }
        if !self.command.is_file() {
            return Err("找不到配套的 nyoru 命令行程序。".into());
        }
        let original = self.read()?;
        if action == "test" {
            if self.file.is_some() {
                self.edit(original.as_deref(), true)?
                    .ok_or("找不到已接入的 MCP 配置。")?;
            }
            return self.probe().await;
        }
        let updated = self.edit(original.as_deref(), false)?.ok_or(INVALID)?;
        match action {
            "preview" => Ok(json!({"path":self.file, "snippet":self.edit(None, false)?})),
            "install" => {
                credentials::save(&self.home, &self.id, token)
                    .map_err(|_| "系统凭据库无法保存授权。")?;
                let result = self.probe().await.and_then(|report| {
                    self.publish(original.as_deref(), &updated)?;
                    Ok(report)
                });
                if result.is_err() {
                    credentials::remove(&self.home, &self.id)
                        .map_err(|_| "配置失败，请在授权页清理系统凭据。")?;
                }
                result
            }
            _ => Err("未知的接入操作".into()),
        }
    }
}

pub(super) async fn run(action: &str, id: String, token: &str) -> Result<String, String> {
    let setup = Setup::current(id)?;
    setup
        .execute(action, token)
        .await
        .map(|result| result.to_string())
}
