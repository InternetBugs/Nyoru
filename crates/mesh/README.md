# nyoru-mesh

P4 配对原型。一个 `Node` 对应一个工作区、一份临时设备身份和一个对端。Worker 负责核对对端、审批授权、保管收到的测试凭据。库不读取 SSH 配置、文件或系统信任库。默认直连，也可显式指定 [NYR2 中继](../../deploy/linux/README.md#公网中继)。

## 接入 Daemon

```rust
use nyoru_mesh::{Listener, Node, Scope, Update};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let w = Node::new("lab")?;
    let l = Node::new("lab")?;
    // 实际部署时，通过可信的独立渠道交换并核对双方 anchor() 公共证书 DER。
    let grant = Scope::host("h").with_credential("key-1");
    w.pair(l.anchor(), [grant.clone()])?;
    l.pair(w.anchor(), [grant])?;

    let listener = Listener::bind("127.0.0.1:0".parse()?).await?;
    let addr = listener.local_addr()?;
    let update = Update::host("h", 1, b"test.invalid".to_vec())
        .with_credential("key-1", vec![0, 1, 2]);
    let (sent, received) = tokio::join!(w.send(addr, &update), l.receive(&listener));
    sent?;
    let received = received?;
    assert_eq!(received.host_id, "h");
    assert_eq!(received.version, 1);
    assert_eq!(received.metadata, b"test.invalid");
    assert_eq!(received.credential.as_ref().unwrap().id, "key-1");
    // 只有已授权的本地凭据库适配器可取 credential.bytes，禁止记录或发给前端。
    w.revoke();
    l.revoke();
    Ok(())
}
```

- 每端只配对一次。双方分别列出允许双向收发的主机和对应凭据 ID。每条快照最多带一份凭据，默认只发元数据。元数据和凭据均为非空字节串，分别最多 256 KiB 和 64 KiB，ID 限 1 至 128 字节且不含空白和控制字符。元数据由调用方筛选，严禁混入凭据。
- 每次 `receive` 处理一条连接。双方用 rustls 双向 TLS 1.3 验证证书，并核对完整对端证书和 `nyoru-mesh/1` 协议。配对端先收到工作区、主机和可选凭据的 ID、版本和长度，批准后才发送载荷。按来源主机接收递增的正整数版本，过期或重复返回 `Error::Replay`。
- 等待入站连接不限时，建立连接后限时 10 秒。确认仅代表内存接收，未落库。发送中断且可能已投递时返回 `Error::Unknown`，禁止自动重发。持久化时应由 Daemon 再核对授权与版本。
- `revoke()` 立即停用本端配对，唤醒等候的收发任务。停止监听还要释放 `Listener`。已交出的字节无法追回。重启生成新身份，必须重新人工配对。持久授权、离线冲突处理和凭据轮换由上层负责。

## 显式字节中继

当两个设备没有可用的直连地址时，可以在部署侧运行 `RelayServer`，两端各创建同一组 `RelayTicket`，再调用 `send_via_relay`、`receive_via_relay` 或相应的 RPC relay 方法。RelayServer 只验证路由票据并配对两条 TCP 流，随后透传字节。双端仍执行原有的 TLS 证书固定和工作区校验，中继不会解析主机、凭据或业务请求。

中继路径由调用方明确选择。直连失败后可以根据错误状态显式走中继，`Unknown` 结果不得切换路径重发。仓库单测使用回环 RelayServer，只证明库内闭环，不能证明公网部署、NAT 穿透或异构网络质量。

## 独立的受限 RPC

另建一对 `Node` 和一个专用 `Listener`。两端独立核对公共证书后各调用一次 `pair_rpc(&[u8]) -> Result<()>`。RPC 使用 `nyoru-rpc/1` 和双向 TLS 1.3，和同步配对互斥。下面的 handler 只接受一个固定测试请求。

```rust
use nyoru_mesh::{Error, Listener, Node};

#[tokio::main(flavor = "current_thread")]
async fn main() -> nyoru_mesh::Result<()> {
    let w = Node::new("lab")?;
    let l = Node::new("lab")?;
    w.pair_rpc(l.anchor())?;
    l.pair_rpc(w.anchor())?;
    let listener = Listener::bind("127.0.0.1:0".parse().unwrap()).await?;
    let addr = listener.local_addr()?;
    let request = br#"{"id":1,"method":"observe","host":"h"}"#;
    let (reply, served) = tokio::join!(
        w.rpc(addr, request),
        l.serve_rpc(&listener, |bytes| async move {
            if bytes != request { return Err(Error::Denied); }
            Ok(br#"{"id":1,"result":"ok"}"#.to_vec())
        })
    );
    served?;
    assert_eq!(reply?, br#"{"id":1,"result":"ok"}"#);
    l.revoke();
    Ok(())
}
```

- `rpc(SocketAddr, &[u8]).await` 返回 `Result<Vec<u8>>`。`serve_rpc(&Listener, handler).await` 接受一次连接，返回 `Result<()>`。handler 接收 `Vec<u8>`，异步返回 `nyoru_mesh::Result<Vec<u8>>`。业务拒绝可用 `Ok(拒绝响应字节)` 传回，handler 返回 `Err` 会关闭连接。
- 每个方向串行处理。每条连接一问一答，请求和响应均非空，上限分别为 256 KiB 和 1 MiB。客户端总时限和服务端接入后时限各 30 秒。调用 `revoke()` 可停止本端收发和取消等待中的 handler，已执行的操作无法撤回。
- 接收端在调用 handler 前消费递增序号，拒绝旧帧。再次调用 `rpc` 是新请求。Daemon 必须校验 Agent token、工作区、允许的方法、指定主机及会话，并由 Worker 校验输入权和业务请求 ID。发送后中断返回 `Error::Unknown`，查原操作状态，禁止重发。禁止记录原始请求或把任意地址转给 SSH。

## 同步双进程实测

在仓库根目录开两个终端。接收端先启动，用打印的实际端口替换第二条命令里的 `PORT`。

```sh
rustup run stable cargo run -p nyoru-mesh --example mesh_pair -- receive 127.0.0.1:0
rustup run stable cargo run -p nyoru-mesh --example mesh_pair -- send 127.0.0.1:PORT
```

双方各自显示 `anchor`。通过已认证的独立渠道核对后，先在接收端粘贴发送端的 Base64 公共证书，再在发送端粘贴接收端的。示例只使用随机测试字节。发送端保留 `control`，接收端应显示 `received host=h version=1 credential=key-1`，随后两端退出。

跨机时两条命令都改用接收端的固定私网或 VPN 接口地址和端口。仅支持回环、RFC 1918 IPv4 和 IPv6 ULA，拒绝通配和公网地址。防火墙只放行对端。用 `rustup run stable cargo test -p nyoru-mesh` 增量验证。本机回环不覆盖 Windows 与 Linux 跨机或实际 SSH 登录验收。
