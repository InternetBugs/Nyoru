//! OpenSSH config / CSV / JSON 主机导入解析。
use super::*;

/// 导入预览的一条主机记录，字段与 import_scan/import_commit 的线格式一致。
pub(super) struct Imported {
    pub(super) hostname: String,
    pub(super) port: u16,
    pub(super) user: String,
    pub(super) label: String,
}

/// 解析失败统一以 IMPORT_PARSE_FAILED 开头，safe_error 只透出原因，不回显内容。
pub(super) fn parse_failed(detail: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("IMPORT_PARSE_FAILED {detail}")
}

pub(super) fn import_hostname(raw: &str, line: usize) -> Result<&str> {
    let host = raw.trim();
    if host.is_empty() {
        return Err(parse_failed(format!("第 {line} 行缺少主机名")));
    }
    ensure!(
        host.len() <= 253
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-.:%_".contains(&c)),
        "IMPORT_PARSE_FAILED 第 {line} 行主机名含不支持的字符"
    );
    Ok(host)
}

pub(super) fn import_port(raw: Option<&str>, line: usize) -> Result<u16> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(22),
        Some(text) => text
            .parse::<u16>()
            .ok()
            .filter(|p| *p >= 1)
            .ok_or_else(|| parse_failed(format!("第 {line} 行端口无效"))),
    }
}

pub(super) fn import_text(raw: Option<&str>, max: usize, line: usize) -> Result<String> {
    let text = raw.unwrap_or_default().trim();
    ensure!(
        text.len() <= max,
        "IMPORT_PARSE_FAILED 第 {line} 行字段超出长度限制"
    );
    Ok(text.to_owned())
}

/// 解析 OpenSSH config 的 Host 块，取 HostName/Port/User，忽略其他指令。
/// 含通配符的 Host 块（如 Host *）是默认值声明，跳过不生成条目。
pub(super) fn parse_openssh(content: &str) -> Result<Vec<Imported>> {
    struct Block {
        alias: String,
        hostname: Option<String>,
        port: Option<u16>,
        user: Option<String>,
        wildcard: bool,
    }
    fn finish(block: Block, out: &mut Vec<Imported>) {
        if block.wildcard {
            return;
        }
        let hostname = block.hostname.unwrap_or_else(|| {
            block
                .alias
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_owned()
        });
        out.push(Imported {
            hostname,
            port: block.port.unwrap_or(22),
            user: block.user.unwrap_or_default(),
            label: block.alias,
        });
    }
    let mut open: Option<Block> = None;
    let mut conditional = false;
    let mut out = vec![];
    for (i, raw) in content.lines().enumerate() {
        let line = raw.trim_start_matches('\u{feff}').trim();
        let n = i + 1;
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let keyword = line.split([' ', '\t', '=']).next().unwrap_or_default();
        let rest = line[keyword.len()..].trim_start();
        let value = rest.strip_prefix('=').unwrap_or(rest).trim();
        let args = match value.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next().unwrap_or_default(),
            None => value.split('#').next().unwrap_or_default().trim_end(),
        };
        match keyword.to_ascii_lowercase().as_str() {
            "host" => {
                conditional = false;
                if let Some(block) = open.take() {
                    finish(block, &mut out);
                }
                if args.is_empty() {
                    return Err(parse_failed(format!("第 {n} 行 Host 缺少别名")));
                }
                open = Some(Block {
                    alias: args.to_owned(),
                    hostname: None,
                    port: None,
                    user: None,
                    wildcard: args.contains('*') || args.contains('?') || args.contains('!'),
                });
            }
            "match" => {
                if let Some(block) = open.take() {
                    finish(block, &mut out);
                }
                conditional = true;
            }
            "hostname" | "port" | "user" if !conditional => {
                let block = open.as_mut().ok_or_else(|| {
                    parse_failed(format!("第 {n} 行 {keyword} 出现在 Host 块之外"))
                })?;
                match keyword.to_ascii_lowercase().as_str() {
                    "hostname" => {
                        block.hostname = Some(import_hostname(args, n)?.replace("%%", "%"));
                    }
                    "port" => block.port = Some(import_port(Some(args), n)?),
                    _ => block.user = Some(import_text(Some(args), 128, n)?),
                }
            }
            // Include、IdentityFile 等其余指令不影响导入预览，直接跳过。
            _ => {}
        }
    }
    if let Some(block) = open.take() {
        finish(block, &mut out);
    }
    Ok(out)
}

/// Accept the profile and wire names used by different SSH clients.
pub(super) fn parse_csv(content: &str) -> Result<Vec<Imported>> {
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(content.trim_start().as_bytes());
    let columns: Vec<String> = reader
        .headers()
        .map_err(|_| parse_failed("CSV 表头无效"))?
        .iter()
        .map(str::to_ascii_lowercase)
        .collect();
    let index = |name: &str| columns.iter().position(|c| c == name);
    let host_col = index("host")
        .or_else(|| index("hostname"))
        .or_else(|| index("address"))
        .ok_or_else(|| parse_failed("第 1 行表头缺少 host 列"))?;
    let port_col = index("port");
    let user_col = index("user").or_else(|| index("username"));
    let label_col = index("label")
        .or_else(|| index("name"))
        .or_else(|| index("alias"));
    let mut out = vec![];
    for (i, record) in reader.records().enumerate() {
        let cells = record.map_err(|_| parse_failed(format!("第 {} 条 CSV 记录无效", i + 1)))?;
        if cells.len() > columns.len() {
            return Err(parse_failed(format!(
                "第 {} 条 CSV 记录多出列，请检查逗号和引号",
                i + 1
            )));
        }
        let n = cells.position().map_or(i + 2, |p| p.line() as usize);
        let cell = |col: Option<usize>| col.and_then(|c| cells.get(c)).unwrap_or("");
        let hostname = import_hostname(cell(Some(host_col)), n)?.to_owned();
        let port = import_port(Some(cell(port_col)), n)?;
        let user = import_text(Some(cell(user_col)), 128, n)?;
        let label = import_text(Some(cell(label_col)), 96, n)?;
        out.push(Imported {
            label: if label.is_empty() {
                hostname.clone()
            } else {
                label
            },
            hostname,
            port,
            user,
        });
    }
    Ok(out)
}

/// JSON 顶层为主机对象数组，端口、用户名和名称可省略。
pub(super) fn parse_json(content: &str) -> Result<Vec<Imported>> {
    let value: Value = serde_json::from_str(content.trim_start_matches('\u{feff}'))
        .map_err(|_| parse_failed("JSON 语法无效，无法解析"))?;
    let array = value
        .as_array()
        .ok_or_else(|| parse_failed("JSON 顶层必须是对象数组"))?;
    let mut out = vec![];
    for (i, item) in array.iter().enumerate() {
        let n = i + 1;
        let object = item
            .as_object()
            .ok_or_else(|| parse_failed(format!("第 {n} 项不是对象")))?;
        let field = |name: &str| object.get(name).and_then(Value::as_str);
        let hostname = import_hostname(
            field("hostname")
                .or_else(|| field("host"))
                .or_else(|| field("address"))
                .unwrap_or(""),
            n,
        )?
        .to_owned();
        let port = match object.get("port").filter(|v| !v.is_null()) {
            None => 22,
            Some(Value::String(text)) => import_port(Some(text), n)?,
            Some(v) => v
                .as_u64()
                .filter(|p| (1..=65535).contains(p))
                .map(|p| p as u16)
                .ok_or_else(|| parse_failed(format!("第 {n} 项端口无效")))?,
        };
        let user = import_text(field("user").or_else(|| field("username")), 128, n)?;
        let label = import_text(
            field("label")
                .or_else(|| field("name"))
                .or_else(|| field("alias")),
            96,
            n,
        )?;
        out.push(Imported {
            label: if label.is_empty() {
                hostname.clone()
            } else {
                label
            },
            hostname,
            port,
            user,
        });
    }
    Ok(out)
}
