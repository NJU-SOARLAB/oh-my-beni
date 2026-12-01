---
translationKey: reference/connection-pitfalls
sourceRevision: 1
---

# 真机建连与视频预览排坑手册（G0–G8）

本页汇总 OhMyBeni 首次对接 MONDO Beni 真机（固件协议 `major=1, minor=0`，版本 `0x1a0b1502`，局域网 IP `192.168.31.177`）过程中实际复现、定位并修复的全部连接、信令、业务 RPC 与主摄 H.265 视频预览坑点，面向负责传输栈维护、真机联调与二次接入的研发人员。当前状态：**G1–G6 建连与 16 路遥测、G8a 主摄 960×720 60 fps 实时出图已完成真机人工验收；双目拼接流（`version=2`）与运动控制（G10）待后续固件开放及现场验证**。

## 概述与故障全貌 {#overview}

MONDO Beni 局域网 SDK 的通信链路横跨两层传输与四段握手：**TCP 1024 上的 TLS 1.3 外部 PSK 鉴权 + 信令 Zenoh + WebRTC SDP 交换**，以及 **UDP 1024 上的 WebRTC ICE/DTLS + `beni` DataChannel 业务 Zenoh + H.265 视频媒体轨**。因为机器人同一时间仅允许一个 SDK 客户端接入，且业务遥测与控制指令全部跑在 WebRTC `beni` DataChannel 内部（即使不需要看画面，也必须完成 SDP Offer/Answer 协商），链路中任意一环的协议偏差或观测盲区都会导致整条通道卡死，甚至触发机器人侧 SDK 监听服务异常退出。

**文档边界**：本页聚焦实测复现的传输与视频排坑、固件行为边界、源码修复位置及快速排查判据，**不**替代首次开箱的分步操作教程（操作步骤见 [Day-1 真机 Bring-up 手册](../guide/quickstart.md#steps)），也**不**重复全部 85 项业务协议字段定义（协议清单见 [ADR 决策记录与 Beni 协议核查](../spec/adr-and-protocol.md#protocol-pitfalls)）。

## 建连时序与故障定位图 {#handshake-flow}

下图给出 G1–G8 完整交互时序，并标出了本次真机联调实际踩中的 6 处关键故障点：

```mermaid
sequenceDiagram
    participant C as OhMyBeni 客户端 (Rust)
    participant R as MONDO Beni 真机 (1024)
    Note over C,R: 坑1: macOS 本地网络权限异常会导致 TCP 1024 报 os error 65
    C->>R: G1 TCP 1024 TLS 1.3 External PSK (Beni-SDK-v1)
    R-->>C: TLS_AES_128_GCM_SHA256 (18-24 ms)
    C->>R: G2 信令 Zenoh (本地回环字节泵, 15-109 ms)
    Note over C,R: 坑2: Offer 若含 recvonly 的 a=msid/a=ssrc 会令对端异常退出且 1024 永久 refused
    Note over C,R: 坑3: 信令勿订 ** 且对端回完 Answer 会秒关 TCP, 需 500 ms 优雅排空
    C->>R: G3 仅订阅 device/sdk/webrtc/answer, 发布清理后 Offer
    R-->>C: 返回 sendonly Answer (1672-1677 B, 254-299 ms) 并立即关闭 TCP 1024
    C->>R: G4 UDP 1024 WebRTC ICE/DTLS + DataChannel beni (59-75 ms)
    C->>R: G5 业务 Zenoh 提前同时订阅 beni/session 与 device/**
    R-->>C: 每 250 ms 推送 17 B beni/session (总耗时 415-495 ms)
    Note over C,R: 坑4: ping_req 的 ping_data 须严格 16 字节, 否则固件静默丢弃
    C->>R: G6 RPC (16B ping_req / get_version / sn) 与 16 路遥测订阅
    R-->>C: ping RTT 8-11 ms, 持续推送 status 与 tracking 数据
    Note over C,R: 坑5: sdk_preview_req 须带 16B session_id 且当前固件仅认 version=1
    C->>R: G8a sdk_preview_req (version=1, enabled=1, session_id=16B) + RTCP PLI
    R-->>C: ret_code=0, 推送 960x720 60 fps H.265 Annex-B
    Note over C,R: 坑6: FFmpeg 8.0 解码须指定 yuvj420p 且禁用 -fflags nobuffer
```

排查建连卡点时，建议按以下最小对照树快速缩小故障面，避免反复向机器人发脏 Offer 占死唯一会话槽：

```mermaid
flowchart TD
    S["建连失败"] --> P1{"ping 通且 nc TCP 1024 通?"}
    P1 -- "终端通但 daemon 报 os error 65" --> F1["检查 macOS 本地网络权限, 从可达终端重启 daemon"]
    P1 -- "TCP 1024 和 UDP 1024 均 ECONNREFUSED" --> F2["机器人 SDK 服务已退出或未开启, 检查 App 状态并重启机器人"]
    P1 -- "TCP 1024 通" --> P2{"不发 Offer 仅做 TLS+Zenoh 能否反复重连?"}
    P2 -- "能反复重连, 发 Offer 后立刻失联" --> F3["核查 Offer SDP 是否残留 a=msid/a=ssrc/a=msid-semantic"]
    P2 -- "拿到 Answer 但 DataChannel 超时" --> F4["核查 UDP 1024 防火墙, VPN 网卡泄漏与本地候选 IP"]
    P2 -- "已 Online 但 RPC 超时或无视频" --> F5["核查 16B attachment/ping_data, 16B session_id 与 preview version=1"]
```

## 实测踩坑逐项复盘 {#pitfalls}

![真机 375 ms 完成 G1–G5 全链路握手后的 Dashboard 实时状态与协议实验室观测](/shots/protocol-lab-89-topics.png)

下表汇总本次真机联调的全部 7 类核心问题，正文随后按层次展开原因、根治方案与实测数据。

| 编号 | 所在阶段 | 典型报错或现象 | 真实根因 | 解决策略 |
| --- | --- | --- | --- | --- |
| 1 | G0/G1 TCP 建连 | 终端可 `ping`/`nc`，daemon 报 `No route to host (os error 65)` | macOS 本地网络权限按进程上下文隔离，旧后台进程无局域网访问权 | 从已验证 `nc` 可达的终端重启 `beni-daemon` 并放行本地网络权限 |
| 2 | G3 SDP Offer | 等满 20 s 无 Answer，之后 TCP/UDP 1024 永久 `Connection refused` | `str0m` 在 `recvonly` 轨生成 `a=msid`/`a=ssrc`/`a=msid-semantic`，固件拒收并异常退出 | 发 Offer 前用 `sanitize_beni_offer_sdp` 清除四类发送源行 |
| 3 | G2/G3 信令诊断 | 对端秒断却误报 20 s 超时，失败后抓包与 SDP 全空 | 信令多订 `**`、对端 TLS EOF 未唤醒等待、立即丢弃回环 Socket 易致 RST | 去掉 `**`、加 500 ms 半关闭排空、远端断连快速报错并保留时间线 |
| 4 | G5/G6 业务首包 | `ping_req` 超时 5000 ms，`last_ping_rtt_ms` 恒为空 | `ping_data` 仅传 3 字节（协议需 16 字节），且 `device/**` 订阅滞后于 `beni/session` | 补足精确 16 字节 `ping_data` 并在等 `beni/session` 前提前订阅 `device/**` |
| 5 | G8a 视频开关 | 点「开启主摄」提示成功但 `main_frames` 恒为 0 | 漏传 16 字节 `session_id`，且当前固件拒收 `version=2`（`ret_code=2`） | 补齐 `session_id`、主摄走 `version=1`（双目自动回退）并校验 `ret_code=0` |
| 6 | G8a H.265 解码 | 收到 60 fps H.265 却无画面，或 FFmpeg 输出 0 帧 | 原接口只返占位 SVG；FFmpeg 8.0 拒非全范围 YUV 且 `-fflags nobuffer` 吞帧 | 新增 `video.rs` 用 `yuvj420p` + `mpjpeg` 实时流推送 `/api/video/stream` |
| 7 | 运行期与运维 | 重连报端口占用或 `Connection refused`、DSH 退出、15 分钟掉电 12% | 单客户端槽位被旧进程占用、子 shell 退出发 `SIGHUP`、图传功耗高 | 替换旧进程并常驻终端启动，真机联调期间及时供电，测试传 `TMPDIR=/tmp` |

### 坑 1：macOS 本地网络权限导致的 `No route to host (os error 65)`

**现象**：在终端执行 `ping 192.168.31.177` 与 `nc -vz -G 3 192.168.31.177 1024` 均显示正常可达，但此前后台拉起的 `beni-daemon` 每次发起 TCP 连接都立刻返回 `TCP connect to 192.168.31.177:1024 failed: No route to host (os error 65)`，尚未进入 TLS 握手。

**根因与定位**：macOS 的本地网络隐私隔离（Local Network Privacy）会按父进程或应用上下文拦截局域网出站套接字，直接返回 `EHOSTUNREACH (65)`。同时现场 Wi-Fi 曾出现过较高瞬时丢包，但同一时刻 `nc` 成功而 daemon 失败把问题锁定在了进程网络上下文。

**解法**：在 macOS「系统设置 → 隐私与安全性 → 本地网络」确认终端与宿主应用已获准访问，退出旧进程并在已验证 `nc` 连通的终端重新启动 `beni-daemon`。重启后错误立即消除，TLS 1.3 外部 PSK 在 `18–24 ms` 内握手成功。

### 坑 2（核心阻塞）：`recvonly` Offer 携带 `a=msid` / `a=ssrc` 触发机器人 SDK 服务不可逆关闭

**现象**：通过对照实验把问题精确隔离到了 SDP Offer 内容：只执行 TLS 1.3 PSK + 信令 Zenoh 握手并主动断开时，可连续多次成功重连（TLS 耗时 115 ms、26 ms）；一旦向 `app/sdk/webrtc/offer` 发送未清理的 Offer（无论 2 条视频轨还是仅 1 条主摄轨），客户端等满 20 秒收不到 `device/sdk/webrtc/answer`，并且**紧接着 TCP 1024 变为 `Connection refused`、UDP 1024 返回 ICMP Port Unreachable（`ECONNREFUSED`）**。等待超过 5 分钟（远超协议 30 秒信令超时与 30 秒 DataChannel 回收超时）依然无法恢复，只能重启机器人。

**根因**：MONDO Beni 工程师确认“SDK 只外发媒体流，不会接收”。按 RFC 8829，`a=recvonly` 媒体段不应携带本地发送源声明；但查看 `str0m 0.26.0` 源码（`src/change/sdp.rs` 的 `add_media`）发现，即便方向为 `Direction::RecvOnly` 且不传 `stream_id`/`track_id`，`str0m` 仍会无条件生成 `a=msid-semantic: WMS ...`、`a=msid:...`、`a=ssrc:...` 与 `a=ssrc-group:FID ...`（此前使用 Python `aiortc` 也遇到过完全相同的行为）。机器人固件解析 `recvonly` Offer 时遇到本地发送源声明会异常中断，且 SDK 监听服务未能自行重启恢复。

**解法**：在 `crates/beni-transport/src/rtc.rs` 实现 `sanitize_beni_offer_sdp()`，发出 Offer 前逐行剔除 `a=msid-semantic:`、`a=msid:`、`a=ssrc:`、`a=ssrc-group:`，严格保留 `\r\n` 行尾以及 `a=group:BUNDLE`、`a=recvonly`、`H265/90000`、`a=rtcp-mux`、局域网 `a=candidate`、DTLS 指纹和 `m=application 9 UDP/DTLS/SCTP webrtc-datachannel`。修复后首次连接即在 **254–299 ms** 内收到真机 `1672–1677 B` 的 `a=sendonly` Answer（内含机器人侧 `a=msid:beni ...`），随后连续 3 次无重启断开与重连全部在 **415–966 ms** 内完整通过 G1–G5。

### 坑 3：信令 Zenoh 的多余通配订阅、半关闭竞态与观测盲区

**现象**：排查坑 2 期间，客户端每次失败都死等满 20 秒并只报告笼统的 `G3 timed out waiting for device/sdk/webrtc/answer`，Dashboard `/api/state` 里的 `offer_sdp` 和 `signaling_wire_dumps` 均为空数组，无法区分“Offer 没送到”、“机器人静默忽略”还是“机器人收到后几毫秒内崩溃断链”。

**根因**：第一，原实现在信令会话中额外执行了 `declare_subscriber("**")`，超出协议最小信令面；第二，`zenoh_pump` 的远端读协程遇到 TLS `EOF` 后直接退出 `tokio::select!` 并关闭本地回环 TCP，一方面会造成本地 `zenoh::Session` 读不到出错事件而一直阻塞到 20 秒超时，另一方面由于协议规定**机器人回完 Answer 会立刻关闭 TCP 1024**，立刻丢弃回环套接字存在向本地 Zenoh 触发 `TCP RST` 冲掉末尾 Answer 帧的竞态；第三，`connect()` 出错时直接丢弃了局部 `ConnectionTimeline`，且 `beni-daemon` 默认 `beni_transport=info` 压掉了线级 hex 日志。

**解法**：移除信令 `**` 订阅，严格仅订阅 `device/sdk/webrtc/answer`；在 `crates/beni-transport/src/zenoh_pump.rs` 增加带毫秒偏移的 TX/RX/EOF 线级转储（最多 32 条、每条 64 字节 hex）、`wait_remote_closed()` 通道以及远端 `EOF` 后先 `lw.shutdown()` 再等待 **500 ms** 排空回环缓冲的优雅退出逻辑；在 `crates/beni-transport/src/session.rs` 新增 `connect_with_timeline()`，使 G3 收到远端提前断链时在 500 ms 宽限期后立刻报错，并在任何阶段失败时都将 `offer_sdp`、`answer_sdp`、`stages` 与 `signaling_wire_dumps` 完整保留到 `/api/state`。

### 坑 4：业务首包 `ping_req` 长度不符与 `device/**` 订阅竞态

**现象**：G1–G5 首次在真机全绿（966 ms 拿到 17 字节 `beni/session`）后，探针紧接着调用 `/cmd/common/ping_req` 却等待 5000 ms 超时，Dashboard 中 `tx_scheduler.last_ping_rtt_ms` 也始终为空。

**根因**：`Beni-SDK` 协议定义 `CommonPingReq.ping_data` 为固定 `u8 [16]`（16 字节探测载荷），但原 `main.rs` 与 `core.rs` 发送的是 3 字节 `"hex:4F4D42"`，真机固件静默丢弃不回执。此外原实现直到收到首个 `beni/session` 后才声明 `device/**` 订阅并立刻返回，存在首条 RPC 回执先于通配订阅生效的竞态窗口。

**解法**：在等待 `beni/session` 之前同步声明 `device/**` 订阅；将 `ping_data` 统一改为精确 16 字节 `"hex:4F4D4200000000000000000000000001"`。修改后真机 `ping_req` 稳定在 **8–11 ms** 内返回 `ret_code=0` 并原样回显 16 字节载荷。

### 坑 5：主摄预览请求漏传 `session_id` 且当前固件拒绝 `version=2`

**现象**：连接在线且 16 路状态遥测持续刷新，但在 Dashboard 点击「开启主摄」后页面提示成功，而 `video.main_frames` 始终为 `0`。

**根因**：第一，`core.rs::set_preview` 构造 `/cmd/vt/sdk_preview_req` 时漏填了必填字段 `session_id`（当前 16 字节连接 ID）；第二，补上 `session_id` 后实测发现，发送 `version=2, operation=1, enabled=1, stream_mask=1` 时当前内测固件直接返回 `{"enabled":0,"ret_code":2}`（参数无效），改为 `version=1, operation=1, enabled=1` 后立即返回 `{"enabled":1,"ret_code":0}` 并在 2 秒内收到 112 帧 H.265 视频；第三，原 `set_preview` 与前端 `post()` 辅助函数未校验 `ret_code == 0`，吞掉了固件拒收错误。

**解法**：在 `core.rs::set_preview` 中强制写入 `session_id`，主摄单路与关闭预览默认使用 `version=1`，仅当请求双目（`stream_mask & 2 != 0`）时尝试 `version=2` 并在遇到 `ret_code=2` 时自动回退 `version=1`，非零 `ret_code` 一律返回错误；开启后在 0 ms 和 250 ms 两次发送 RTCP PLI 请求关键帧，加速首帧解码。

### 坑 6：H.265 实时解码在 FFmpeg 8.0 下的两个隐蔽陷阱

**现象**：收到真机 60 fps H.265 Annex-B 帧后，原本 `/api/video/snapshot` 只返回一张静态占位 SVG 文本图；改为接入本机 Homebrew `ffmpeg 8.0.1` 做实时解码时，又连续遇到两个导致 0 帧输出的隐蔽问题。

**根因**：第一，FFmpeg 8.0 的 `mjpeg` 编码器严格拒绝非全范围 YUV（`yuv420p`），直接报 `Non full-range YUV is non-standard, set strict_std_compliance to at most unofficial`；第二，对无封装时间戳的裸流 `-f hevc`，同时加 `-fflags nobuffer` 或 `-fps_mode passthrough` 会导致 FFmpeg 8.0 解析器丢弃帧，输出 `No filtered frames for output stream`（管道仅吐出 18 字节边界头、0 个 JPEG 帧）。

**解法**：在 `crates/beni-daemon/src/video.rs` 中新增按轨懒启动的 `VideoDecoderHub`，以已验证参数启动 `ffmpeg` 并用 `mpjpeg` 按精确 `Content-Length` 切分每一帧完整 JPEG（彻底避免启发式扫描 `FF D9` 的误切风险）：

```bash
ffmpeg -hide_banner -loglevel error \
  -probesize 131072 -analyzeduration 200000 -flags low_delay \
  -f hevc -i pipe:0 \
  -an -strict unofficial -pix_fmt yuvj420p \
  -f mpjpeg -boundary_tag BENIFRAMEDELIM -q:v 5 pipe:1
```

解码后的最新 JPEG 同时供给 `GET /api/video/snapshot`（以及 ClawSpine `look()` 视觉工具），并通过 `GET /api/video/stream?camera=main` 以 `multipart/x-mixed-replace; boundary=frame` 直推浏览器 `<img>`。真机实测稳定输出 **960×720、60 fps** 清晰实时画面（2 秒 120 帧完整 JPEG，单帧约 42 KB）。

### 坑 7：单会话独占、后台 `SIGHUP`、耗电与测试 `SUN_LEN` 限制

**单客户端独占与旧进程冲突**：机器人同一时间只允许一个 SDK 客户端连接。若旧版 `beni-daemon` 仍在后台运行，一方面会占用 8765 端口和机器人唯一连接槽（新进程连 1024 直接吃 `Connection refused`），另一方面若在浏览器点重连仍会由旧二进制发出未清理的 Offer 再次把机器人 SDK 打挂。升级后务必先 `kill -TERM` 清掉旧进程再启动新二进制。

**后台子 shell 的 `SIGHUP`**：通过临时子 shell `nohup ... &` 启动带 `--dsh` 的守护进程时，子 shell 退出会向托管的 DeepSeek Harness 子进程发送 `SIGHUP` 导致内嵌 DSH 退出；日常使用建议在独立常驻终端直接前台启动 `beni-daemon`。

**高功耗低电保护**：连续开启遥测与 60 fps 主摄图传时电量下降明显（本次联调约 15 分钟内 `soc` 从 `18%` 降至 `6%`）。协议在电量低于 25% 和 10% 时会依次禁用跳跃/空翻直至低电关机，长时联调请保持充电。

**macOS UDS 路径长度（`SUN_LEN`）**：在路径较长的临时目录（如嵌套超过 104 字节的沙盒 `TMPDIR`）下运行 `cargo test -p beni-daemon` 时，Unix Domain Socket 绑定会报 `path must be shorter than SUN_LEN`，测试时显式传 `TMPDIR=/tmp` 即可。

## 真机实测核实的协议事实 {#firmware-facts}

本次实测一并确认了先前文档中标注“待真机核实”的多项关键协议细节（完整抓包基线见 `captures/day1-real-probe.json`）：

| 核查项 | 实测结论 | 实测依据 |
| --- | --- | --- |
| Zenoh 线协议兼容（ADR-004） | `zenoh 1.10.2` 回环字节泵直接兼容，无需启用手写兜底 | 信令 Zenoh 15–109 ms、业务 Zenoh 47 ms，连续多次无报错 |
| `robot/status` 有符号角编码 | 采用 **zigzag `sint32`**（`zigzag_robot_status = true`） | 实测 `pitch_angle=-14`（`-1.4°`）、`roll_angle=-8`（`-0.8°`）、`gimbal_angle=-1224`（`-122.4°`） |
| 主摄预览协议版本 | 当前内测固件（`major=1, minor=0`）仅接受 `version=1` | `version=2` 返回 `ret_code=2`；`version=1` 返回 `ret_code=0`，出图 `960×720 @ 60 fps` |
| 主摄 SDP Answer 能力 | 机器人 Offer 应答为 `a=sendonly`，带 `a=msid:beni ...` | `H265/90000` (`level-id=93`) + `rtx/90000`，仅单条 `192.168.31.177:1024` UDP 候选 |
| 未建档推送主题 | 实测稳定观测到 2 个公开手册未列出的主题 | `device/data/vt/perf_data`（26 B，~1 Hz）与 `device/status/camera/relative_trajectory_replay_status`（61 B，~1 Hz） |
| 语音通话开启延迟 | `app/cmd/audio/op_req(0)` 极快响应 | 真机实测 **11 ms** 返回开启成功 |

## 关键实现位置 {#implementation}

所有修复均已落地在以下源码文件，排查或二次开发时可直接定位：

- `crates/beni-transport/src/rtc.rs`：`sanitize_beni_offer_sdp()` 清理 `recvonly` Offer 发送源声明；`run_rtc_loop()` 补充 ICE 与 DataChannel 状态日志。
- `crates/beni-transport/src/zenoh_pump.rs`：带毫秒时间戳的 TX/RX/EOF 线级转储、`wait_remote_closed()` 通知与 500 ms 半关闭排空窗口。
- `crates/beni-transport/src/session.rs`：移除信令 `**` 订阅、提前声明 `device/**` 订阅，以及失败时保留完整 `ConnectionTimeline` 的 `connect_with_timeline()`。
- `crates/beni-transport/tests/transport_e2e.rs`：`offer_sdp_strips_send_source_attrs_and_preserves_required_lines` 与 `signaling_remote_close_fails_fast_and_preserves_timeline` 回归单测。
- `crates/beni-daemon/src/video.rs`：基于 `ffmpeg` `mpjpeg` 管道的按轨懒启动 H.265 → JPEG 解码器与最新帧/广播分发中心 `VideoDecoderHub`。
- `crates/beni-daemon/src/core.rs`：`set_preview()` 补齐 16 字节 `session_id` 与 `v2 -> v1` 回退及 `ret_code` 校验；`look()` 优先返回真实解码 JPEG；`ping_req` 修正为 16 字节。
- `crates/beni-daemon/src/http_api.rs`：新增 `GET /api/video/stream?camera=main|stereo` 实时 MJPEG 流端点。
- `apps/dashboard/src/components/DriveVideoTab.tsx`：主摄开启后直连 `/api/video/stream` 实时播放，并仅在后端返回成功时切换播放态。

## 如何复现与验证 {#verification}

1. **离线单元测试与 M2 线级全栈回归**（验证 Offer 清理、远端断连快速失败、模拟机器人建连与语音/安全闭环）：

```bash
TMPDIR=/tmp OPENSSL_DIR=/opt/homebrew/opt/openssl@3 \
PKG_CONFIG_PATH=/opt/homebrew/opt/opus/lib/pkgconfig \
cargo test -p beni-transport -p beni-daemon
```

预期结果：`beni-transport` 5/5 通过、`beni-daemon` 4/4 通过。

2. **真机只读探针（G1–G6 全链路验证并落盘基线）**：

```bash
RUST_LOG=info,beni_daemon=debug,beni_transport=info,str0m=warn,zenoh=warn \
./target/debug/beni-daemon probe \
  --credentials secrets/beni_pairing.json \
  --sniff-secs 5 \
  --out captures/day1-real-probe.json
```

预期结果：总耗时约 `400–1000 ms` 完成 G1–G5，`ping_req` RTT 约 `8–15 ms`，5 秒嗅探收到 14 路以上 `device/**` 主题并写入 `captures/day1-real-probe.json`。

3. **常驻 Dashboard 与主摄 60 fps 实时流验收**：

```bash
./target/debug/beni-daemon daemon \
  --credentials secrets/beni_pairing.json \
  --dsh --host 127.0.0.1 --port 8765
```

开启主摄后可用以下两条接口命令直接核验真实 JPEG 与实时流帧率：

```bash
curl -s -X POST -H 'Content-Type: application/json' -H 'x-beni-role: debug' \
  -d '{"version":1,"enabled":true,"stream_mask":1}' \
  http://127.0.0.1:8765/api/preview
curl -s 'http://127.0.0.1:8765/api/video/snapshot?camera=main' | head -c 200
```

预期结果：`/api/preview` 返回 `{"ok":true,"data":{"enabled":1,"ret_code":0}}`；`/api/video/snapshot` 返回 `mediaType: "image/jpeg"`（`960×720`）；Dashboard「驾驶与视频」页流畅展示实时画面。

## 已知局限与后续事项 {#limitations}

- **双目拼接流（`version=2`）**：当前真机内测固件拒绝 `sdk_preview_req` `version=2`（`ret_code=2`），双目 `640×960` 上下拼接流与 SEI 时间戳真机实测需待后续固件开放；当前实现已在请求双目遇 `ret_code=2` 时自动回退到 `version=1` 主摄。
- **主机侧解码依赖**：实时 H.265 → MJPEG 解码当前依赖宿主机 PATH 中的 `ffmpeg` 可执行文件；若目标机器未安装 `ffmpeg`，`/api/video/snapshot` 会优雅降级为状态 SVG，不影响遥测、语音与控制链路。
- **HMS 活跃故障快照与后续闸门**：当前 Dashboard 已稳定接收 16 路主动遥测并跑通主摄 60 fps 视频，G7 全套语音听感/打断、G9 14 颗 LED 物理编号、G10 地面慢速运动与急停、以及 `hms_synced` 实测待真机充完电后继续逐项验收。

操作步骤见 [Day-1 真机 Bring-up 手册](../guide/quickstart.md#steps)，完整协议陷阱与 ADR 清单见 [ADR 决策记录与 Beni 协议核查](../spec/adr-and-protocol.md#protocol-pitfalls)。
