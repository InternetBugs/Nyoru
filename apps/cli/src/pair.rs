use super::*;
use std::{io::IsTerminal, path::Path};

pub fn command() -> Command {
    Command::new("pair")
        .about("生成一次性邀请，或通过 nyoru://pair/… 链接加入设备圈")
        .arg(Arg::new("link").value_name("LINK"))
        .arg(
            Arg::new("address")
                .long("address")
                .action(ArgAction::Append)
                .help("选择要分享的连接地址，例如 vpn.example.org:39465，可重复指定"),
        )
        .arg(
            Arg::new("status")
                .long("status")
                .action(ArgAction::SetTrue)
                .help("查看设备和待核对的安全码"),
        )
        .arg(
            Arg::new("cancel")
                .long("cancel")
                .action(ArgAction::SetTrue)
                .help("取消当前配对"),
        )
        .arg(
            Arg::new("confirm")
                .long("confirm")
                .value_name("CODE")
                .help("确认两端显示的六位安全码"),
        )
        .arg(
            Arg::new("admin")
                .long("admin")
                .action(ArgAction::SetTrue)
                .help("同时授予新设备管理权限"),
        )
        .arg(
            Arg::new("other-admin")
                .long("other-admin")
                .action(ArgAction::SetTrue)
                .help("首次组网由另一端管理"),
        )
        .group(ArgGroup::new("action").args(["status", "cancel", "confirm", "link"]))
}

async fn call(home: &Path, token: &str, mut body: Value) -> Result<Value> {
    if !body["op"]
        .as_str()
        .is_some_and(|op| matches!(op, "circle_info" | "circle_prepare"))
    {
        body["request_id"] = json!(Uuid::new_v4().to_string());
    }
    let reply = nyoru_protocol::call(home, token, body)
        .await
        .context("请求结果未知，请运行 nyoru pair --status 核对")?;
    ensure!(!contains_credential(&reply, token), "响应异常");
    ensure!(
        reply["ok"] == true,
        "{}",
        reply["message"].as_str().unwrap_or("配对失败")
    );
    Ok(reply["data"].clone())
}

pub async fn run(args: &ArgMatches, home: &Path, token: &str) -> Result<()> {
    if args.get_flag("cancel") {
        call(home, token, json!({"op":"circle_cancel"})).await?;
        println!("已取消");
        return Ok(());
    }
    let info = async || call(home, token, json!({"op":"circle_info"})).await;
    let mut current = info().await?;
    let confirm = args.get_one::<String>("confirm");
    if args.get_flag("status") {
        for d in current["devices"].as_array().context("无法读取设备")? {
            println!(
                "{}  {}  {}  {}",
                d["name"],
                d["system"],
                if d["online"] == true {
                    "在线"
                } else {
                    "离线"
                },
                if d["admin"] == true { "管理员" } else { "" }
            );
        }
        if current["pending"].is_null() {
            return Ok(());
        }
    } else if confirm.is_none() {
        if let Some(link) = args.get_one::<String>("link") {
            current = call(home, token, json!({"op":"circle_join","link":link})).await?;
        } else {
            let mut request = json!({"op":"circle_invite"});
            if let Some(addrs) = args.get_many::<String>("address") {
                request["addresses"] = json!(addrs.collect::<Vec<_>>());
            }
            let invitation = call(home, token, request).await?;
            println!("{}", invitation["link"].as_str().context("没有生成邀请")?);
            eprintln!("邀请十分钟内有效。请在另一台设备添加此链接，并在两端核对安全码。");
            if !io::stdin().is_terminal() {
                return Ok(());
            }
            loop {
                tokio::time::sleep(Duration::from_millis(750)).await;
                current = info().await?;
                if !current["pending"].is_null() {
                    break;
                }
                ensure!(!current["invite"].is_null(), "邀请已使用、取消或过期");
            }
        }
    }
    let pending = &current["pending"];
    let code = pending["code"].as_str().context("没有待确认的请求")?;
    println!(
        "{}  {}  安全码 {code}",
        pending["device"]["name"], pending["device"]["system"]
    );
    if args.get_flag("status") || pending["confirmed"] == true {
        return Ok(());
    }
    eprintln!("加入后将双向同步所有主机和可迁移凭据。");
    if let Some(value) = confirm {
        ensure!(value == code, "两端安全码不一致");
    } else if io::stdin().is_terminal() {
        eprint!("两端安全码相同并同意加入？[y/N] ");
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        if !input.trim().eq_ignore_ascii_case("y") {
            call(home, token, json!({"op":"circle_cancel"})).await?;
            return Ok(());
        }
    } else {
        eprintln!("核对后运行 nyoru pair --confirm {code}");
        return Ok(());
    }
    call(
        home,
        token,
        json!({"op":"circle_confirm","attempt":pending["attempt"],"code":code,
        "admin":args.get_flag("admin"),"manage_here":!args.get_flag("other-admin")}),
    )
    .await?;
    println!("本机已确认，双方确认后生效。");
    Ok(())
}
