//! 资源采样解析与确认证明提取。
use super::*;

/// 从确认证明列表提取设备标识。
#[cfg(feature = "mesh-fixture")]
pub(super) fn ids_of(proofs: &Value) -> Vec<&str> {
    proofs.as_array().map_or(Vec::new(), |list| {
        list.iter()
            .map(|p| p["device"].as_str().unwrap_or_default())
            .collect()
    })
}
/// 一次性采样命令：1 秒窗口读 /proc 与 df，输出固定 key=value 行。结尾注释
/// 是 fixture 识别采样请求的标记。net_rx_kb/net_tx_kb 为窗口内的 KB/s。
pub(super) const RESOURCES_COMMAND: &str = r#"r1=$(awk '/^cpu /{print $2+$3+$4+$5+$6+$7+$8, $2+$3+$4; exit}' /proc/stat); n1=$(awk 'NR>2{rx+=$2;tx+=$10}END{print rx,tx}' /proc/net/dev); sleep 1; r2=$(awk '/^cpu /{print $2+$3+$4+$5+$6+$7+$8, $2+$3+$4; exit}' /proc/stat); n2=$(awk 'NR>2{rx+=$2;tx+=$10}END{print rx,tx}' /proc/net/dev); awk -v r1="$r1" -v r2="$r2" -v n1="$n1" -v n2="$n2" -v mt=$(awk '/^MemTotal/{print $2}' /proc/meminfo) -v ma=$(awk '/^MemAvailable/{print $2}' /proc/meminfo) -v du=$(df -kP / | awk 'END{print $3}') -v dt=$(df -kP / | awk 'END{print $2}') 'BEGIN{split(r1,a," ");split(r2,b," ");split(n1,c," ");split(n2,d," ");t=b[1]-a[1];cpu=t>0?100*(b[2]-a[2])/t:0;printf "cpu_percent=%.1f mem_used_mb=%.0f mem_total_mb=%.0f disk_used_gb=%.2f disk_total_gb=%.2f net_rx_kb=%.1f net_tx_kb=%.1f\n",cpu,(mt-ma)/1024,mt/1024,du/1048576,dt/1048576,(d[1]-c[1])/1024,(d[2]-c[2])/1024}' # nyoru-resources"#;

pub(super) async fn sample_resources(chain: Vec<nyoru_ssh::Config>) -> Result<Value> {
    match nyoru_ssh::exec_chain(chain, RESOURCES_COMMAND).await {
        Ok(result) if result.exit_code == Some(0) => Ok(parse_resources(&result.stdout)),
        Err(e) if e.is::<nyoru_ssh::BeforeExec>() => Err(ssh_failure(e)),
        _ => bail!("RESOURCES_FAILED"),
    }
}

// Q34 可选辅助程序：目标机装有 nyoru CLI 时用同一条 exec 通道探测
// `nyoru helper --once`，成功则附加 extended（进程/磁盘明细）；未装、
// 超时或输出不合契约都静默省略，不影响基础采样。
pub(super) const HELPER_COMMAND: &str = "nyoru helper --once";
pub(super) const HELPER_TIMEOUT: Duration = Duration::from_secs(2);

/// 解析 helper 的单行 JSON，校验契约后返回 extended 字段；任何缺失或不合
/// 类型的字段都让整个 extended 省略，而不是带半截数据返回。
pub(super) fn parse_extended(stdout: &str) -> Option<Value> {
    let line = stdout
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with('{') && l.contains("\"helper\""))?;
    let value: Value = serde_json::from_str(line).ok()?;
    if value["type"].as_str()? != "helper" {
        return None;
    }
    let procs = value["procs"]
        .as_array()?
        .iter()
        .map(|p| {
            Some(json!({
                "pid": p["pid"].as_u64()?,
                "name": p["name"].as_str()?.chars().take(64).collect::<String>(),
                "cpu_percent": p["cpu_percent"].as_f64()?,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let disks = value["disks"]
        .as_array()?
        .iter()
        .map(|d| {
            Some(json!({
                "mount": d["mount"].as_str()?.chars().take(128).collect::<String>(),
                "total": d["total"].as_f64()?,
                "free": d["free"].as_f64()?,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    let mut procs = procs;
    procs.sort_by(|a, b| {
        b["cpu_percent"]
            .as_f64()
            .partial_cmp(&a["cpu_percent"].as_f64())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    procs.truncate(10);
    Some(json!({"procs": procs, "disks": disks}))
}

/// 从采样输出里挑出固定字段；缺失或不可解析的字段保持 null，不报错。
pub(super) fn parse_resources(stdout: &str) -> Value {
    let mut out = json!({});
    for key in [
        "cpu_percent",
        "mem_used_mb",
        "mem_total_mb",
        "disk_used_gb",
        "disk_total_gb",
        "net_rx_kb",
        "net_tx_kb",
    ] {
        let needle = format!("{key}=");
        let value = stdout.rfind(&needle).and_then(|at| {
            stdout[at + needle.len()..]
                .split_whitespace()
                .next()
                .and_then(|token| token.parse::<f64>().ok())
                .filter(|n| n.is_finite())
        });
        out[key] = value.map_or(Value::Null, |n| json!(n));
    }
    out
}
