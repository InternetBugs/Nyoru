# 技术原型验收单

本单已于 2026-12-19 在隔离环境执行，结果见文末[执行记录](#执行记录)。用于检验真实的同一终端交接。界面演示、替代连接器、为接手者新开 SSH 都不能算通过。

## Windows 安装包增量验收（2026-12-23）

Windows x64 用 Inno Setup 6.7.4 和 `pnpm build:installer` 生成 0.1.1 [安装包](../scripts/Nyoru.iss)。当前用户安装成功，13 个程序和资源文件的 SHA-256 与[便携包](../tests/desktop/native-package.ps1)逐一吻合。Windows 搜索 `Nyoru` 显示“最佳匹配”应用。用临时数据目录分别从开始菜单快捷方式和 Windows Shell 的 `nyoru` 命令启动，均出现原生窗口并连上隔离后台。已核对卸载入口，卸载流程和跨版本升级待验证。

## 登录密码增量验收（2026-12-22）

- Windows 和 Debian WSL 各运行三套隔离的 Worker 与 Daemon。[设备圈测试](../tests/integration/circle.py)的 `--saved-passwords` 用回环 SSH 验证三端收到同一密文、各自保护登录密钥、离线重启后解锁及登录。取消保存后验证临时密码只在本机可用、定时备份跳过临时密码、其他成员重新联网后清除旧副本，再次勾选后能同步。
- Windows 先保存测试密码，再与 Debian WSL 通过回环地址配对。Debian 收到密码后断开设备圈并重启 Worker，成功登录测试 SSH 服务。跨物理设备的公网场景待验证。

## 桌面 SSH 指纹增量验收（2026-12-22）

Windows 原生窗口使用隔离目录和回环 SSH 服务。[连接测试](../tests/desktop/native_connect.py)验证本机 `known_hosts` 记录一致时自动保存指纹并登录，冲突时在填写密码前停止。Nyoru 已保存的指纹与服务器不一致时，即使系统记录匹配也会弹出警告、阻止登录并保留原记录。重开窗口后接回原有 SSH 会话通过。

## 个人设备圈增量验收（2026-12-21）

以下记录对应个人设备圈。后文早期的双端配对、指定主机和 NYR2 公网实验使用另一套协议，历史结果仅覆盖各自的测试环境。

| 验证环境 | 通过项目 |
|---|---|
| Windows 三个隔离 Worker 与 Daemon、真实 CLI、回环 SSH 夹具 | [设备圈](../tests/integration/circle.py)验证邀请取消和复用拒绝、一次性邀请地址与成员地址分离、核对码、权限与最后管理员保护、相同登录合并、暂停与恢复、锁定、冲突双版本和回收站、Agent 规则与令牌隔离、第三台设备一次加入、中转切回直连、管理员离线后接回相同终端、重复输入一次生效、连续输入保护与私密隔离。 |
| Windows 两个隔离 Worker | 用 280 条合成命令片段验证分帧同步，接收端核对记录总数和正文合计 17,780,000 字节。 |
| 离线与重启 | 同一脚本验证重启恢复、联合确认、离线移除、其他设备转交清理回执、保留本机原有主机、退出确认与加入新圈。[删除冲突](../tests/integration/policy.py)单独验证离线修改不会复活已删除主机。 |
| Windows NSH 原生宿主，临时数据目录 | [配对与 SSH](../tests/desktop/native_peer.py)验证粘贴链接、核对卡片、在另一台 Worker 执行一次输入并返回本机。[联合恢复](../tests/desktop/native_recovery.py)验证单份证明遭拒、两份确认后恢复指定成员的管理权。 |
| Windows 临时系统凭据与 SSH 夹具 | [系统凭据库](../tests/integration/keychain.py)验证设备自动解锁默认关闭、开启后重启恢复、关闭后重启锁定及清理。[SSH 密钥库](../tests/integration/ssh_keys.py)验证导入、去重、关联、解锁、登录和删除。 |
| Windows 隔离数据目录、回环 SSH | [密钥库测试](../tests/integration/ssh_keys.py)验证自动加密保存、重启恢复及旧版口令首次解锁迁移。[设备圈测试](../tests/integration/circle.py)的 `--saved-keys` 参数验证三个 Worker 同步未关联密钥、各自加密保存、回收站恢复、手动锁定与离线重启登录。 |
| Windows 原生私钥导入，隔离数据目录 | [桌面入口](../apps/client/App.tsx)通过 NSH 自动化拖入加密私钥，填写公钥和 OpenSSH 用户证书后保存，使用该条目登录只信任签发方的回环 SSH 夹具。另行粘贴多行私钥并核对指纹。[密钥库集成测试](../tests/integration/ssh_keys.py)验证拒绝不匹配的公钥和证书，以及重启后使用证书登录。 |
| 界面和静态检查 | NSH 交互夹具验证系统链接参数进入预览、点击前保持待确认、快速输入和本机布局恢复。Web 类型检查和生产构建通过。Docker 管理脚本验证模拟调用参数，Compose 通过 YAML 解析。 |

### Windows 单文件试用版与 ARM64 Docker 公网验收（6daf999）

- Windows x64 单独复制 EXE 到空目录，同时启动两个窗口。验证首次解包、临时身份生成和取消邀请、关闭两个窗口后保留 SSH，以及再次启动沿用相同设备 ID。
- 日用单文件版使用临时 Windows 用户目录验收。用便携版 nsh-11 在 `Nyoru\personal` 保存测试主机，退出后台，再启动[单文件版](../scripts/nsh-single.ps1)。核对原主机 ID 和设备密钥一致，确认重开窗口沿用同一设备身份。
- Windows x64 和 Linux ARM64 Docker 各使用一个临时身份，通过公网 TCP 直连。双方核对安全码并确认，Windows 向 Linux 同步测试主机和合成凭据，Linux 向 Windows 同步命令片段。Linux 操作 Windows 持有的回环 SSH，两端核对同一会话的后续输出。离圈确认完成后清理测试环境。
- 正式升级前检查活跃会话并备份，SQLite 副本通过 `quick_check`。升级后核对设备密钥、主机和授权数量。HTTPS 接口描述返回 200，匿名身份查询返回 401。用 Windows 包验证正式服务的一次性邀请后取消，未将测试设备加入正式节点。

### 网卡和 STUN 地址选择（fad76c3）

- 在同一 Windows 网络上，国内和海外各两台 STUN 节点都返回匹配的 IPv4 响应。使用独立的 Worker 和原生窗口验证两组结果、重新探测以及取消操作。分别连接本版和 6daf999 后台，单选 STUN 地址创建邀请，核对仅包含所选 IP 和实际 TCP 端口。
- [地址选择测试](../apps/client/Pairing.test.ts)覆盖两组结果去重、单组失败、刷新后清除过期选择、IPv6 和自定义端口。[STUN 测试](../apps/client/ext/nyoru-native/src/stun.rs)覆盖回环 UDP、事务匹配、IPv6 解析和截断响应。真实 IPv6 出口及不同地区运营商网络仍待实测。
- 从 6daf999 的临时个人主机库切换到日用单文件 EXE，验证主机 ID、设备身份、并发窗口、关闭窗口后的 SSH 和重开窗口。

尚待实测的条件包括打包版 Windows 注册链接与登录自启、Linux systemd、双方均无可达公网端口的 NAT 环境、大目录长期运行和管理员同时离线修改名单后的处理。

## 准备

在隔离环境使用 Windows 管理设备 W、Linux 执行设备 L 和单独的测试 SSH 主机 H。W 运行桌面和本地 Codex，L 提供 Web 与受限的 Muse 入口。准备一份随机的无敏感测试凭据、一份不参与同步的对照凭据。先在测试主机确认主机指纹。使用合成任务和不含机密的输出。

在 H 的测试目录准备一个可停在提问处的无副作用程序。它生成每次启动都不同的一次性标记，打印标记、当前目录和进程号，按顺序等待两个答案，最后打印原标记和每次收到的答案计数。只把标记用于验证连续性。

## 主线

| 步骤 | 执行与通过条件 | 留存的证据 |
|---|---|---|
| A01 | W 和 L 配对，只同步 H 和选定凭据。未选凭据不能在 L 取用。 | 两台设备各自可见的测试条目 ID |
| A02 | Muse 自定义连接器和 Codex MCP 各自只读查询测试任务。禁用其中一个实例后，另一个实例仍可用。恢复测试授权。 | 真实平台、实例 ID、授权结果 |
| A03 | Muse 经 L 打开 H 的持续终端并启动测试程序。W 关闭查看窗口，稍后在桌面和浏览器旁观。 | 三方相同的会话 ID、标记、进程号、首个提示 |
| A04 | 本人强制接管。先观察首个提示仍在等待，再输入第一个答案。 | 输入者切换，旧代失效，第一个答案只收到一次 |
| A05 | 向 Codex 发送交接说明。Codex 领取任务、读取最新快照、接受控制，回答第二个提示。 | 相同标记与进程号、每步操作者及答案各一次，无第二次登录 |
| A06 | Codex 写入一条待确认维护经验，W 确认。另一授权设备能查到来源和版本。 | 记忆版本、作者、审核者和原任务引用 |
| A07 | 保留运行中的另一个测试程序，重启 L 的管理服务，保持会话进程运行。重新认证、授权并接回。 | 同一程序标记、失联期间写入被拒绝、恢复后可读 |

## 易出错的分支

| 编号 | 注入条件 | 必须观察到的结果 |
|---|---|---|
| B01 | 延迟 Muse 的输入，在 A04 之后到达 | 拒绝旧代。旁观者调整窗口不改变远端大小。 |
| B02 | 已提交操作的回复丢失，相同请求再次到达 | 返回已有状态。证据不足时返回 Unknown，绝不重复发按键。 |
| B03 | 两个 Codex 实例同时领取同一份交接 | 仅一份领取成功。获胜者在读取当前屏幕前仍无输入权。 |
| B04 | 接手方的最高权限低于当前 Shell，或终端最近发生私密操作 | 拒绝原会话转交，受限方看不到敏感快照和历史。可另开匹配身份的终端。 |
| B05 | 断开控制端超过租约，期间有人接管 | 旧端恢复后只能重新申请。已运行程序不被自动停止。 |
| B06 | 断开管理设备，用测试时钟使离线授权到期，再同步较早授权 | 拒绝新操作。撤销生效后，旧记录或历史备份均不能重新授权。 |
| B07 | 两节点离线分别修改同一主机地址，或一方删除、另一方离线更新 | 暂停冲突目标自动连接，删除项不会自行恢复。 |
| B08 | Worker 退出或目标 SSH 断开 | 明确显示失联或结束，无法确认的操作保留 Unknown。新连接产生新 ID。 |
| B09 | 输出超出历史上限，随后进入含中文的全屏界面，晚加入再退出全屏 | 能恢复当前画面，缺失历史有标识，普通屏恢复后光标正确。 |
| B10 | 模拟一个能暂存密文的设备，以及两个无法互通的独占请求 | 暂存设备读不到明文。无法向同一协调方确权的一方不得开始严格独占操作。 |

每次执行记录构建版本、平台、用例、判定、可复现步骤和脱敏证据。区分通过、失败、阻塞、未执行。禁止把真实私钥、原始交互全文或个人聊天作为证据提交。

## 执行记录

- 构建版本：仓库 `main` 分支 2026-12-19 构建，`cargo` debug 二进制（`nyoru`、`nyoru-worker`、`nyorud` v0.1.0），Linux 侧为同源代码在 Debian (WSL2) 交叉构建。
- 平台：Windows 11（10.0.26300）管理设备与 Debian (WSL2) 执行设备，全部经 127.0.0.1 临时回环端口，隔离临时目录，仅合成凭据与合成任务。
- 复现：仓库根目录执行 `target/ssh-fixture-venv/Scripts/python.exe -I -B tests/integration/<用例>.py`，退出码 0 为通过；WSL 侧同命令见各脚本头注。
- 证据：仅保留脚本内的固定检查行与脱敏判定，不采集私钥、交互全文或子进程日志。

| 用例 | 判定 | 证据（脚本 · 检查行） |
|---|---|---|
| A01 | 通过 | cross_os.py · Windows 与 Debian 显式配对、选定主机与凭据同步、锁定与未选凭据被拒；peers.py 补本机双运行时 scope |
| A02 | 阻塞 | 真实 Muse 自定义连接器与真实 Codex 宿主未接入（外部平台条件未具备，按路线 P1 回退记录阻塞）。本机部分已通过：e2e.py 以 HTTP 模拟 Muse、MCP 模拟 Codex 完成只读查询、单实例禁用后另一实例可用、撤销后恢复授权的等价检查 |
| A03–A07 | 通过 | e2e.py · 同一 SSH 连接、标记、PID、目录贯穿接管、交接、记忆审批与撤销；policy.py 补 Daemon 重启后接回 |
| B01 | 通过 | e2e.py · 旧代输入被拒；policy.py · 旁观者调整窗口不改远端尺寸 |
| B02 | 通过（限制） | e2e.py · 相同 request_id 返回原结果且答案只计一次；policy.py · 结果不明保留 Unknown 收据。限制：重复请求以已确认操作模拟，未注入真实丢包 |
| B03 | 通过 | claim.py · 并发领取唯一胜者、另一侧 ALREADY_CLAIMED、胜者读屏前无输入权。发现：operate Agent 按 recipient 限定，实际竞态面为 owner 类身份，测试按实际行为断言 |
| B04 | 通过 | policy.py · 受限方无敏感快照与增量、私密模式清除领取并隐藏画面 |
| B05 | 通过 | policy.py · 30 秒真实租约到期，SSH 不中断，旧端需重新申请 |
| B06 | 通过 | policy.py · 过期与撤销授权在 Worker 重启后仍拒绝新操作 |
| B07 | 通过 | policy.py · 接收端删除在其后更新的版本同步下不复活并报冲突；peers.py · 冲突 profile 被拒 |
| B08 | 通过 | policy.py · Worker 失联保留 Unknown 收据、SSH 断开标注结束并阻止输入 |
| B09 | 通过 | history.py · 超历史上限后 gap 标识、中文全屏画面恢复、退出全屏后普通屏与光标正确 |
| B10 | 通过 | exclusive.py · 暂存设备仅存密文、任何 op 不出明文；协调方失联时两侧严格独占均被拒（PEER_UNREACHABLE），在线时仅一方获得（EXCLUSIVE_HELD）。原型级限制：双向同时交叉申请未裁决 |

### 仍无法证明的项

- 真实 Meta Muse 与真实 Codex 宿主的接入、认证与时长限制（A02，阻塞）。
- 真实丢包与迟到注入下的 B02（当前以已确认请求的重复提交模拟）。
- 跨异构真实网络的直连与中继、iroh 选型、系统密钥库与联合恢复（见路线图"需要实测再定的选型"）。
- B10 交叉申请已在后续双 Worker 回环测试中补验，见下方增量记录。
## 首个日用版本执行记录（2026-12-20）

- 构建版本：仓库 `main` 分支 2026-12-20 构建（`f580973`），`cargo` debug 二进制跑集成测试，打包验证用 `release/Nyoru-0.1.0-windows-x64` 便携包。
- 平台：Windows 11（10.0.26300）与 Debian (WSL2)，127.0.0.1 临时回环端口与隔离临时目录，仅合成凭据与虚构主机。
- 复现：仓库根目录 `target/ssh-fixture-venv/Scripts/python.exe -I -B tests/integration/<用例>.py`，退出码 0 为通过；`node tests/desktop/workspace.mjs release/Nyoru-0.1.0-windows-x64` 覆盖打包版界面。

| 用例 | 判定 | 证据（脚本 · 检查行） |
|---|---|---|
| 导入→修改→复查（不依赖 AI） | 通过 | daily.py · OpenSSH config 导入、指纹核实解锁（unlock 补写指纹）、file_write 后 file_read 与落盘字节一致 |
| Agent 检查任务 | 通过 | daily.py · MCP 面 hosts/tasks 可查、claim 后画面一致、范围内写入成功、范围外 FORBIDDEN |
| 中途断网 | 通过 | daily.py · CLI 返回 RESULT_UNKNOWN、HTTP 连接失败均明确报错，重启后读恢复；非静默成功 |
| 同一文件并发编辑 | 通过 | daily.py · 旧版本号写入拒 SFTP_CONFLICT 且磁盘未被覆盖，取新版本重写成功 |
| 权限过期 | 通过 | daily.py · 过期后读写 FORBIDDEN、重复授权 DUPLICATE_ID、新授权恢复 |
| 四层记忆 | 通过 | memory_layers.py · 全局/分组/主机/服务可见性与来源、set_host_group、set_host_tags（代理维护标签/分组）、迁移后旧行保持 host 层 |
| 逐项审批 | 通过 | approval.py · approve 档写 op 入队、批准幂等重放、撤销 STALE、过期 EXPIRED、observe/operate 回归 |
| 分支会话 | 通过 | branch.py · 同主机另开 SSH、PID/连接不同、列数继承、父闭子存、血缘可查 |
| 联合恢复 | 通过 | recovery.py · 设备指纹绑定、未配置可用、单独发起不可得、双设备确认后认领、撤销不计入、旧备份不重开 |
| 资源概览 | 通过 | resources.py · 采样解析与坏字段容错；打包桌面实测真实主机 CPU/内存/磁盘/网络读数 |
| 片段 | 通过 | snippets.py · 参数、待检查预填（不带 \r）、多行拒插 |
| 轻量 SFTP 与远程编辑 | 通过 | sftp.py · 列目录/读写；daily.py 场景 4 版本冲突 |
| 本地终端 | 通过 | local.py · PowerShell 与 WSL 本机会话、与 SSH 会话同规则 |
| 导入 | 通过 | import.py · 扫描预览、冲突拒绝；daily.py 场景 1 落库解锁 |
| 多标签/分屏/布局恢复 | 通过 | workspace.mjs（打包版）· 四段：窗口与七步交接、主机解锁与后台、手机与桌面共享 SSH、390/900/1160/1440 布局与登出停服 |
| 通知（Q42 最少信息） | 通过（webhook） | 打包版实测：真实会话交接回 owner 后 20 秒内 POST {type:'handoff',host,session_id,time} 到本地 listener，不含其他字段；CSP connect-src 已放行 http/https。桌面系统通知权限授予在 WebView2 内未实测 |

### 日用版仍无法证明的项

- 真实丢包注入（B02 同款限制）与跨真实异构网络的直连、中继、iroh 选型。
- 联合恢复仅在 127.0.0.1 多 runtime 演练；系统密钥库与真实多机网络下的恢复未验证。
- 此阶段尚未实现凭据备份解密。后续里程碑三已补齐本地备份恢复，重新登录测试见文末。

## 里程碑三执行记录（进行中，2026-12-20）

- 构建版本：`main` 分支 2026-12-20（`6e15853`），Windows 打包验证用 `release/Nyoru-0.1.0-windows-x64`；Linux 构建在 WSL Debian 用 `scripts/build-unix.sh`（`target/wsl-desktop`）实测。
- 复现：同上；合并回归为 25 个集成测试文件 + `cargo test` + `pnpm check:web`/`build:web` + 打包版 `workspace.mjs`。

| 用例 | 判定 | 证据（脚本 · 检查行） |
|---|---|---|
| 完整文件管理 | 通过 | sftp_full.py · 目录树导航、进度显示、取消、同名覆盖/跳过、8 场景；上传/下载业务上限 2 MiB（超限拒绝），传输层上限 4 MiB，2 MiB 边界文件经 CLI 实测完整到达 |
| 跳板与转发 | 通过 | forward.py · 多级跳板、`remote -L`/`remote -R` 端口转发（8 场景）；`-R` 数据经服务端转回本机 echo 接收器实测、经跳板链复用、agent 面 FORBIDDEN |
| 会话录像回放 | 通过 | record.py · 开始/停止/列表/回放、回放结束事件、9 场景 |
| PWA | 通过 | 打包版安装清单与 SW 注册仅浏览器模式启用（`__TAURI__` 判定）；workspace.mjs 布局段覆盖 |
| 资产到期提醒 | 通过 | reminders.py · 增删查、同主机同日期幂等、主机删除级联、owner-only、7 场景；UI 每日一次通知 |
| 触控目标 | 通过 | Playwright 仿真实机 390×844 扫 5 状态约 90 条命中区全部 ≥44×44（failures:0）；细指针桌面无变化 |
| Linux 桌面构建 | 通过 | WSL Debian `build-unix.sh` dev 2m45s / release 2m26s、`cargo test` 5 passed；Windows 侧回归构建与测试通过。Linux GUI 运行时未起（无显示环境） |
| Linux 测试根因修复 | 通过 | backend/tests.rs 临时目录显式 `set_permissions(0700)`（WSL drvfs 按 umask 建出 0755 不过 `protocol::private_dir` 校验） |
| 扩展接口（Q43） | 通过 | extensions.py · 7 场景（创建/边界拒绝/停用/删除吊销 token/agent 面不可达/known op 校验/e2e 回归）；KNOWN_OPS 白名单 + 逐请求 extension_gate |
| 独立加密备份（Q64） | 通过 | backup.py · 8 场景（导出/恢复往返+重启解锁、web/agent 面结构性 FORBIDDEN、错口令 BACKUP_DECRYPT、缺凭据 CREDENTIAL_REQUIRED、keep 目录滚动、定时备份落盘加密） |
| 可选辅助程序（Q34） | 通过 | helper.py · 5 场景；`nyoru helper --once`（Windows CIM/procfs）、未装/超时/坏输出静默省略 extended、资源面板进程 Top10 |

### 里程碑三仍无法证明的项

- 移动客户端、macOS 桌面未开工（本机无 macOS VM：E:\macos-vm 不存在、WSL Debian 无 /opt/osx，等用户提供环境或另行指示）。
- Linux 桌面仅验证到构建与单测，未在真实 Linux 图形会话运行。
- 真实丢包与跨异构网络限制同日用版。

## 仓库内增量验收（2026-12-20）

Windows 本机用 `cargo build --locked -p nyoru-worker -p nyorud -p nyoru` 更新 debug 程序。以下 Python 脚本按前述隔离命令运行。

- B10 通过。`exclusive.py` 在两个新配对的 Worker 上同时发起申请，等双方都进入待确认状态再放行。只产生一个持有者，另一端拒绝后续申请。协调方失联、单向申请和密文暂存场景也通过。范围限于同一对设备、同一主机、当前配对。
- B02 本机应用层丢回复与迟到投递通过。`lost_reply.py` 在 SSH 已收到首答后丢弃 HTTP 回包，凭原请求号查到记录。接管后到达的在途副本返回原代次收据，另一条旧代输入收到 `STALE_CONTROL`。两次答案均只计一次，MCP 无法读取其他实例的收据。尚未在异构网络上注入 IP 丢包。
- A02 本机预检通过。`agent_check.py` 使用 JS SDK 与 MCP stdio 读取同一条隔离 SSH 任务。HTTP 实例撤销后被拒，MCP 实例仍可见，程序仍停留在首个提示。`pnpm check:api` 核对 23 个公开操作、SDK 行为和 TypeScript 类型。真实 Muse 与 Codex 宿主仍阻塞。
- Q64 指定条目恢复后 SSH 登录通过。`restore_ssh.py` 只导出选定主机，关闭源 Worker，在独立目录恢复并重启。未选主机缺席，锁定时无法登录，备份口令不能解锁新凭据库。使用新的保管口令解锁后，凭恢复的测试私钥登录已核实指纹的 SSH 夹具。未使用系统密钥库。
- Q120 在 Windows 上运行开发诊断、桌面 `--build-only`、开发服务 `--smoke` 和按范围检查通过。见[开发命令](development.md)。
- Q116 在 WSL Debian x86_64 用预构建 Web 资源分别构建 v0.1.0 服务端包和桌面包。两份归档均通过 `check-linux-package.sh`，包内程序完成隔离 SSH 交接和 Daemon 重启，标记及 PID 一致。systemd 仅做静态校验，尚未实测服务管理器重启、Linux 图形窗口和 ARM64。

## 里程碑四增量记录（2026-12-20）

| 项目 | 判定 | 证据 |
|---|---|---|
| 系统密钥库 | 通过（Windows） | `tests/integration/keychain.py` · 随机隔离主机凭据写入 Windows 系统凭据管理器，锁定后无口令解锁，Worker 与 Daemon 重启后恢复，移除主机时删除条目。Linux Secret Service 未运行时应记录 BLOCK，不能当作失败后明文回退。 |
| 跨网络显式中继 | 通过（仓库内原型） | `cargo test -p nyoru-mesh` · 直连不可用后显式使用 RelayServer 完成同步，RPC 继续端到端 TLS，Relay 只配对并转发字节。 |
| 大文件分块传输 | 通过（隔离 SSH） | `tests/integration/large_transfer.py` · 5 MiB 乱序上传、Worker 重启后按原 transfer_id 恢复确认范围并补齐、分块下载、最终 SHA-256、取消临时文件、启动后版本冲突和路径逃逸。Web 文件面已切换到同一分块接口，单次业务上限为 512 MiB。 |
| Worker 重启后的配对恢复 | 通过（隔离双 Worker） | `tests/integration/peers.py` · 复用本机 mesh 证书和私钥、恢复对端 sync/RPC 锚点、持久化 RPC 收发序号并通过单边 Worker 重启后继续调用、确认监听地址重置、凭据保持锁定、恢复后可完成受限同步、撤销后配对和导入凭据不回归。 |

### Windows 自用包与 Linux 公网实测（2026-12-20）

- 在 WSL Debian 构建 Linux x86_64 无界面服务端包，核对归档清单、四个程序的版本和架构，运行包内隔离 SSH 交接和 Daemon 重启回归。测试服务器为 Debian 12、systemd 252。确认无活动会话后升级，保留原数据目录。服务器上的四个程序与新包逐个一致。Worker、Daemon 和 Relay 均已启动并设为开机启动。Nyoru 只有中继监听公网 TCP 39463，管理接口保持本机 IPC。
- 原失败记录中接收端等候 10 秒后退出，发送端在第 14 秒接入。NYR2 区分等待配对和 TLS 数据交换，使用随机挑战验证票据并按角色配对。已轮换旧票据，文件权限为 root 所有、0600，systemd 通过 LoadCredential 注入。旧版与 NYR2 不能混用。
- [公网联动脚本](../tests/integration/public_relay.py) 在两端使用隔离工作区，两次通过。主机资料单独发送时 Linux 拒绝无凭据登录。第二次接收开始 14 秒后 Windows 发送选中的临时密钥，双方收据一致。受限 RPC 仅能看到一台主机，管理请求被拒。Linux Worker 经回环反向转发连接临时 SSH 夹具，两次回答在同一终端各执行一次。撤销 Agent 后 RPC 被拒，撤销配对后导入凭据锁定。服务器正式工作区没有保留测试配对。
- Windows 另用临时密钥验证真实 OpenSSH SFTP。服务器临时监听仅绑定回环，限制为隔离目录中的 SFTP，Windows 经 SSH 本地转发连接。系统密钥库锁定后再次解锁成功。乱序上传 5 MiB 加 137 字节，在一个分块确认后关闭隧道，离线查询已确认范围。重新建立隧道后仅补齐其余分块，Linux sha256sum 与 Windows 下载结果均匹配原文件。已清理临时服务、文件和 Windows 凭据条目。
- [大文件回归](../tests/integration/large_transfer.py) 补验开始时指定的 SHA-256 不允许在提交时替换。Web 逐块读取上传文件并增量计算校验值，下载使用分块 Blob。通过 Web 类型检查、构建、Windows 便携包内容核对、桌面工作区隔离、关窗后后台存活测试。

两个归档位于本机 release/self-8bf3470。程序源码为 8bf3470，Windows 自用启动脚本更新至 c1a017a。四个 EXE 与实测程序一致。在独立环境实际启动 Personal.cmd 并核对了自用工作区路径和本机所有者身份。

| 自用归档 | SHA-256 |
|---|---|
| Nyoru-0.1.0-windows-x64-3.zip | D3206C3CB19FE41B301B513D8AE42BE2B7DFA745A5DBC0FB86EF2E618AFCD37C |
| Nyoru-0.1.0-linux-x86_64-server.tar.gz | E24E17471F41F986FC48ECEBA2167D333977C43DE37A3898455A97977953C9FE |

### 仍未验收的范围

- Windows 的系统密钥库结果仅适用于本次桌面会话。Linux 桌面和 macOS 暂缓。
- 公网中继仅验证一条真实路径。NAT 穿透、跨网直连、多网络切换、长时间断线和容量仍待验证。配对恢复已在隔离双 Worker 中验证，Linux 桌面和 macOS 继续暂缓。
- 续传已验证 Worker 重启后恢复 SQLite 中的传输合同和确认范围。未验证写入过程中丢包、界面自动续传、接近 512 MiB 上限和磁盘空间不足。远端临时文件仍需保留，Worker 退出会结束普通 SSH 会话，凭据不会随配对恢复自动解锁。

本次增量包位于 `release/Nyoru-0.1.0-linux-x86_64-server-pairing.tar.gz`，SHA-256 为 `9eaffff01904549c12bd4c9e1cf177ca63efc86dd358460dc6e86956f3dbee14`。该包的程序内容与已部署版本一致，服务器上的 `/opt/nyoru` 已更新，服务端数据目录 `/var/lib/nyoru` 未清空，Worker、Daemon 和 Relay 重启后均为 active。旧程序目录保留在 `/opt/nyoru.backup-20261220T100901Z-pairing`。

## NSH 早期原型记录（2026-12-20，已替换）

| 项目 | 判定 | 证据 |
|---|---|---|
| 原生工作区壳层 | 通过 | `pnpm check:nsh`；`nsh test apps/client` 覆盖窗口入口、工作区导航、本地 PowerShell 入口和会话信息 |
| 本地终端输入 | 通过 | `App.test.tsx` 模拟 `input` RPC，核对 `echo nsh\n` 载荷和输入栏提交路径 |
| ANSI 终端状态 | 通过 | `ansi-terminal.ts` 单测覆盖 ANSI 颜色、中文宽字符、光标移动与隐藏；Canvas 重放 `Frame.ansi` 增量流 |
| 会话交接 | 通过 | `App.test.tsx` 覆盖弹窗、接收者、交接说明、`handoff` RPC 和交接后 `等待接手` 状态 |
| 结果不明语义 | 已接入 | NSH RPC 客户端保留唯一 `request_id`，`RESULT_UNKNOWN` 提示要求先核对会话，未自动重发 |

这组证据仅对应早期无界面演示。后续版本已移除本地 Shell 启动能力，并改用 NSH 原生终端。

## NSH 原生 SSH 客户端（2026-12-20）

Windows x64，NSH 0.10.1。使用临时工作区、随机回环端口、一次性测试凭据和真实 SSH/SFTP 夹具。原生宿主测试通过当前源码运行界面并调用便携包内后台。双窗口验收另行直接启动成品 EXE。

| 范围 | 证据与判定 |
|---|---|
| 客户端与 Worker | `pnpm check:nsh`、`pnpm test:nsh`（48 项）、`pnpm build:nsh`、Worker 3 项单测通过。Web 类型检查与构建通过。原生界面测试覆盖快捷键、分屏、弹窗、剪贴板、历史查找、权限、文件冲突和结果不明时暂停输入。 |
| SSH 专用入口 | [旧请求回归](../tests/integration/local.py)验证旧本地终端请求被拒绝。[首次连接](../tests/desktop/native_connect.py)从空工作区输入地址、核对指纹、登录、关闭并重启原生窗口，确认相同 SSH 进程和两次回答各一次。 |
| 会话选择 | [主机入口](../apps/client/Ssh.test.ts)验证优先返回最近的个人会话，只有共享会话时可取消、旁观或另开连接。[对端权限](../apps/client/Pairing.test.ts)验证只读身份可查看已授权的会话，界面不提供独立登录。 |
| 交接、录像和编辑 | [SSH 交接](../tests/desktop/native_ssh.py)从主机入口查看 Agent 的原会话，验证 Windows 原生终端直接按键、本人接管、只读回放、SFTP 保存复查、交接和迟到输入拒绝。交接后该主机仍只有最初的一条 SSH 会话。Muse HTTP 与 Codex MCP 身份由夹具模拟。 |
| 分块传输 | [传输验收](../tests/desktop/native_transfer.py)使用独立测试入口，在真实 SFTP 上上传和下载 1,048,713 字节。每个方向三块，首块后暂停、查询进度再继续。远端和下载文件均与原始字节一致。系统文件选择器另用模拟测试。 |
| 设备与权限 | [双 Worker](../tests/desktop/native_peer.py)核对带设备身份的邀请和受限 Agent，SSH 仅开在执行端，返回时本机工作区不变。[三设备恢复](../tests/desktop/native_recovery.py)验证单份确认不足、第二端确认、签发后由指定设备接入。签发调用走本机 CLI，凭证通过测试内存交付。 |
| 转发与备份 | [管理功能](../tests/desktop/native_admin.py)验证关闭窗口后正反向转发仍可传输字节。两台主机仅导出一台，恢复到空工作区后使用恢复的凭据成功登录 SSH。 |
| 便携包 | [成品验收](../tests/desktop/native-package.ps1)通过归档逐文件 SHA-256、原生资源、默认个人目录与双窗口并发启动检查。测试经包内 CLI 打开 SSH，两个桌面窗口关闭后仍能观察同一会话的提示。 |

本轮未验收真实第三方 Muse/Codex 宿主接入、Windows 系统输入法组合、系统通知送达、托盘菜单实机操作、接近 512 MiB 的传输、外网跨设备链路及其他平台的图形运行。产物为未签名的 Windows x64 便携包。构建和复验方法见[本地开发](development.md)。

## SSH 密钥与主机编辑（2026-12-21）

Windows x64，源码构建，临时工作区与随机回环端口。使用一次性测试密钥和本地 SSH 夹具。

| 范围 | 增量验证 |
|---|---|
| 密钥与会话 | [SSH 回环测试](../crates/ssh/tests/loopback.rs)通过生成的 Ed25519 密钥登录并核对阶段顺序。[密钥库集成测试](../tests/integration/ssh_keys.py)通过 RSA 导入、加密私钥导入、错误口令拒绝、重复检测、双主机关联、重启后独立解锁、临时和已保存主机登录、跨窗口日志隔离及删除检查。 |
| Windows 原生界面 | 使用隔离后台实测密钥卡片、主机编辑和登录。延迟握手时显示连接阶段，错误密钥被拒后可打开主机详情，换成测试服务器授权的密钥，保存并连接至真实 PTY。检查了 1220 × 780 深色和 870 × 570 浅色布局。 |
| 模拟交互 | [密钥界面](../apps/client/Keys.test.ts)与[连接界面](../apps/client/Connection.test.ts)覆盖文件选择、复制公钥、导入主机补用户名、凭据更换、交互式验证、失败重试和未知结果查询。 |

本轮未验证公网主机、硬件密钥、真实多因素认证服务和其他操作系统的图形客户端。

### Linux ARM64 Docker 无头节点（2026-12-21）

- Windows x64 与 Ubuntu ARM64 节点使用独立工作区和临时 SSH 夹具。镜像在本地 WSL 交叉编译，按私有镜像摘要部署，Caddy 提供 HTTPS。[公网联动](../tests/integration/public_relay.py)验证配置单独发送后凭据保持锁定，选中测试密钥后登录成功。一次公网同步失败时接收方没有收据。重新建立隔离工作区，服务器经回环连接同机中继，Windows 通过公网连接，完整用例通过。
- 两端同时通过独立路由查询身份。服务器能读取 Windows 授权主机，观察实例打开终端被拒。撤销反向授权后 Windows 仍能在 Linux 操作 SSH。HTTP 实例通过 HTTPS 执行 `pwd` 返回 0，再通过 MCP 打开持续终端，Windows 领取并接手。标记、进程号和目录一致，两个回答各执行一次，旧控制者输入、管理操作和已撤销令牌均被拒。
- 公网用例使用协议测试客户端。A02 仍需真实 Muse 和 Codex 宿主验证。正式数据目录与测试目录隔离，验收后撤销测试身份并清理测试工作区。Worker 重启后的监听重建、长期运行和跨网断线仍需实测。

### Docker 节点连接宿主机 OpenSSH（2026-12-21）

- 已部署镜像对应 `b7e2435`。Windows 测试客户端通过公网 HTTPS 和 MCP 调用 Linux Worker，目标为同一台宿主机的 `127.0.0.1:22`。连接前将 Worker 探测结果与宿主机 Ed25519 公钥指纹核对。临时低权限账号使用仅允许回环来源、指定测试命令和交互程序的独立密钥，密钥留在服务器。
- HTTPS 执行 `id -un` 确认测试身份，MCP 执行 `uname -m` 返回 `aarch64`。宿主机日志确认三次公钥登录，对应两次独立命令和一条持续 PTY。MCP 完成第一步后，Windows 隔离 Worker 经公网中继领取任务、读取画面并接受控制。会话 ID、随机标记和进程号一致，两个回答各一次。旧控制者输入返回 `STALE_CONTROL`。
- 撤销云端实例后，HTTP 身份查询和 MCP 工具发现均返回 403，Windows 仍能查询身份。随后撤销 Windows 实例、解除配对、移除测试主机、账号、组和密钥。复查主机、会话及有效授权均为零，保留两条撤销记录。测试使用协议客户端，A02 的真实 Muse 和 Codex 宿主接入仍待验证。
