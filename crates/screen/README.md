# nyoru-screen

每条 PTY 由所属 Worker 持有一个 `Screen`。由 Worker 确认观察权限、控制者尺寸、会话代次和私密状态。本包只消费允许显示的输出，不读 SSH 配置，不写磁盘，不发送按键。

## 接入

```rust
use nyoru_screen::Screen;

let mut terminal = Screen::new(120, 40);
terminal.feed(b"$ ");
let initial = terminal.view(None);
assert_eq!(initial["screen"], "$ ");
let after = terminal.seq();
terminal.feed("你好".as_bytes());
let update = terminal.view(Some(after));
assert_eq!(update["ansi"], "你好");
assert_eq!(update["screen"], "$ 你好");
```

每个读者保留自己已完成显示的 `seq`。首次连接或更换会话传 `None`，已连接的读者传 `Some(seq)`。按顺序处理响应，尺寸变化先调用 `xterm.resize(cols, rows)`，若 `reset` 为真再调用 `xterm.reset()`，最后把非空 `ansi` 交给 `xterm.write`。在写入完成的回调中更新读者序号。显示完整历史需要把 xterm 的 `scrollback` 设到 10,000。

| 字段 | 含义 |
| --- | --- |
| `seq` | 本实例的输出版本，起始为 0。一次有效 `feed` 或尺寸变化增加一次。过滤掉的内容、半个字符和未完成的指令不单独占版本。 |
| `cols`、`rows` | 实际列数和行数。为容纳双宽字符和限制分配，分别限制在 2 到 400、2 到 200。向 PTY 发送尺寸时也应使用相同范围。 |
| `screen` | 当前可见屏的纯文本，供 Agent 读取。沿用 vt100 的软换行拼接和空行裁剪规则。 |
| `ansi` | 给 xterm 的完整快照或增量。没有新内容时为空串。 |
| `reset` | 本次已包含完整快照。调整尺寸、退出备用屏、清除历史和增量失效会触发重画。 |
| `gap` | 请求的版本已淘汰、来自未来，或本次快照的普通屏历史已截断。显示缺口提示，直接使用随附快照。读者追上后，后续连续增量不再重复提示。 |
| `alt` | 当前是否处于备用屏。备用屏快照只给出可见画面，退出时恢复普通屏和原光标。 |

## 边界

- 依据[会话规则 Q69 至 Q71](../../docs/sessions.md)，普通屏按滚出的物理行保存最近 10,000 行以内的纯文本。历史数据预算 8 MiB，回滚文本含换行最多 7 MiB，近期增量最多 1 MiB、10,000 个滚出行和 4,096 次更新。先到任一上限就淘汰旧数据。大块输入会继续解析到末尾，超大增量改发快照。当前双屏网格、解析器的有限滚动缓冲、容器元数据及响应的临时内存另计。会话总量和全局预算由宿主管理。
- 回滚文本不保存颜色。可见画面由 vt100 恢复样式、光标位置和显隐、应用光标键、键盘、鼠标及括号粘贴模式。缩窄窗口时按网格裁剪，不重排已有画面。备用屏模式 47、1047、1049 统一按 1049 处理。当前支持常用显示指令，完整 Vim、tmux 行为仍需实测。
- UTF-8 和控制指令跨分片续接。仅放行允许的显示指令。OSC、DCS 等字符串在进入解析器前丢弃，包括 OSC 52 剪贴板和 OSC 8 链接。可见标签和普通网址仍是外部文本。客户端应按文本渲染，不自动打开链接，不将内容解释为可信操作。过长的 CSI 指令和非法 UTF-8 丢弃，未结束的控制串持续忽略至终止或取消。
- 同一 `Screen` 中的历史可能进入后续快照。私密输出不能喂入共享实例，重新开放分享前由 Worker 确认可见范围并隔离旧状态。

## 增量验证

```powershell
$env:CARGO_TARGET_DIR = 'target/nyoru-screen'
rustup run stable cargo test -p nyoru-screen
rustup run stable cargo test -p nyoru-screen --test xterm -- --ignored
rustup run stable cargo clippy -p nyoru-screen --all-targets -- -D warnings
```

第二条测试命令使用 Node 和已安装的 `apps/web` 的 `@xterm/xterm`，在内存中回放 Worker 输出。测试覆盖[验收单 B09](../../docs/acceptance.md)的合成场景。真实 SSH、浏览器渲染和跨设备交接需要单独验收。
