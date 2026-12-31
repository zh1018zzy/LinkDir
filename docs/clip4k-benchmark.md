# 4K 剪辑场景压测报告

**结论**：在真实 WinFsp 挂载盘 + 真实协议栈上跑剪映式 4K I/O 负载，三档网络（回环 / Wi-Fi 模拟 100 Mbps + 10 ms RTT / 中继模拟 20 Mbps + 60 ms RTT）下 **未触发 25 s 回调超时**，最差单次 IO 1.71 s（余量 14.6x）。

- 顺序读命中率 58–80%，随机 scrub 放大 ~2x，导出写合并稳定为 1 MiB/批。
- 文件锁：`LockFileEx` 在同一挂载点本机有效；**跨设备（另一客户端写同一区间）不生效**——WinFsp 2.1 的 `FSP_FILE_SYSTEM_INTERFACE` 没有 Lock/Unlock 回调，挂载层拿不到锁请求（详见文末方案）。

> 测试边界：驱动的是挂载盘上的剪映式 I/O 模式，不是剪映 GUI 本身；无真机手机/丢包/省电杀后台。

## 方法

- 程序：`crates/lount-mount/examples/clip4k_bench.rs`（`--workload basic|export`）、`examples/clip_lock_check.rs`。
- 环境：512 MiB 素材、挂载到 `P:`、4 条连接客户端；网络条件由本机 TCP 代理注入：空闲首包延迟 + 共享令牌桶限速，回环为无代理基线。
- 场景：顺序播放读（256 KiB/次）、时间线 scrub（随机 1 MiB + 2×64 KiB，200 次）、导出写（64 KiB/次，256 MiB，含 sync/flush）；导出编码线程加测：混合读写（读 128 MiB 同时写 256 MiB）、3 轨并发读、2 个导出任务并发写。

## 结果

### 基础场景（128 MiB 读 / 200 次 scrub / 256 MiB 写）

| 指标 | 回环 | Wi-Fi（100 Mbps / 10 ms） | 中继（20 Mbps / 60 ms） |
|---|---|---|---|
| 顺序读命中率 / 吞吐 | 79.7% / 395 MiB/s | 58.8% / 8.5 MiB/s | 77.0% / 1.98 MiB/s |
| scrub 放大 / 最大延迟 | 2.07x / 15 ms | 2.00x / 342 ms | 2.01x / 1602 ms |
| 导出写吞吐 / 最大延迟 | 55 MiB/s / 81 ms | 11.8 MiB/s / 259 ms | 2.38 MiB/s / 459 ms |
| **单次 IO 最大 / 25 s 余量** | **80.5 ms / 310x** | **342 ms / 73x** | **1601 ms / 15.6x** |
| 错误数 | 0 | 0 | 0 |

### 导出编码线程（3 轨并发读，2 个导出任务并发）

| 场景（吞吐） | 回环 | Wi-Fi | 中继 |
|---|---|---|---|
| 导出同时读源素材 | 324 MiB/s | 5.74 MiB/s | 1.12 MiB/s |
| 导出同时写目标 | 47.4 MiB/s | 7.08 MiB/s | 1.48 MiB/s |
| 3 轨并发读（聚合） | 369 MiB/s | 8.83 MiB/s | 1.83 MiB/s |
| 2 导出任务并发（聚合） | 55.0 MiB/s | 11.6 MiB/s | 2.34 MiB/s |
| **单次 IO 最大 / 25 s 余量** | **58.3 ms / 428x** | **826 ms / 30x** | **1715 ms / 14.6x** |

写合并：导出写 4096 次 64 KiB → 512 批 × 1024 KiB（三档一致，p50 0.11–0.15 ms；长尾来自 1 MiB 刷盘等待）。

### 文件锁与只读占用（`clip_lock_check`）

| 检查 | 结果 |
|---|---|
| 同挂载点本机另一个句柄再锁 / 写被锁区间 | 被拒（`ERROR_LOCK_VIOLATION` 33） |
| 另一客户端写只读打开的素材（默认 `read_guard=true`） | 被拒（`WouldBlock`「文件正在被其他设备读取」） |
| 关闭只读句柄后再写 | 成功 |
| `read_guard=false` 时另一客户端写同一区间 | 成功（LockFileEx 未转发到共享端） |
| 协议层 `lock_range/unlock_range` | 互斥正常，解锁后可再锁 |

实现：`ShareConfig.read_guard`（默认 `true`），`crates/lount-core/src/lease.rs`。最后一条连接断开时释放该客户端的读句柄占用（`server.rs`）。

## 压测中发现并修复的问题

1. **并发预读**：`run_prefetch` 原来串行拉块，顺序读命中率仅 21.9% → 改为每批 4 块并发后 81.3%，吞吐 149 → 285 MiB/s。
2. **随机跳读不停止旧预读**：scrub 流量放大 3.05x → 非顺序访问清空预读水位、后台每批核对最新方向，降到 2.07x，中继下 scrub 295 s → 188 s。
3. **并发读提前 EOF**：`ReadCache::plan_fetches` 顺序分支跳过“已缓存”块，多轨并发时竞态导致返回缺字节甚至空数组，WinFsp 当成 EOF（3 轨读 26.9 MiB 处提前结束）。改为每个覆盖块都返回抓取计划后 6 次复跑全部读满。

## Windows 锁转发：方案与落地状态

**精确转发 `LockFileEx`（字节区间锁）：用 WinFsp 做不到**——其接口表没有 Lock/Unlock 回调，也不把 `ShareAccess` 交给用户态。可行路径按性价比排序：

- **A（已实现，默认开启）：文件级只读占用（软锁）**。`ShareConfig.read_guard`；任一客户端以只读方式打开文件期间（服务端已有 `open(write=false)` 句柄登记），其他客户端打开写、写、截断、删除、改名都会被拒（`WouldBlock`「文件正在被其他设备读取」，挂载端映射为 `STATUS_LOCK_NOT_GRANTED`/`EAGAIN`，手机/CLI 直接给中文原因、不再另存冲突副本；复用已有错误码，0.1.5/0.1.6 协议保持兼容）；同客户端多句柄不互斥；最后一条连接断开时清理占用（`lease.rs` + `server.rs` + `session.rs`）；共享端“正在访问”列表显示各端正在读取的文件（`AccessSession.read_paths`）。粒度是整文件而非区间，但覆盖了“导出/编辑时别的设备别改我素材”的主场景。
- **B（中期，能获得精确区间锁）：换 Dokan 驱动**。Dokan 的 `DOKAN_OPERATIONS` 提供 `LockFile/UnlockFile`（需 `DOKAN_OPTION_FILELOCK_USER_MODE`）且 `ZwCreateFile` 能拿到 `ShareAccess`，回调里映射到现有 `share.lock_range/unlock_range` 即可。代价是更换驱动、重写 `windows.rs`、打包/签名/兼容现有 WinFsp 用户，且锁操作每次多一轮 RTT。
- **C（不建议）**：用户态 hook 拦截 `LockFileEx` 或写过滤驱动，安全软件误报、与 WinFsp 本地锁表形成双重语义，维护成本最高。

## 复现

```bash
cargo build -p lount-mount --release --example clip4k_bench --example clip_lock_check
target/release/examples/clip4k_bench.exe --drive P: --source-mb 512 --read-mb 128 --scrub-count 200 --write-mb 256
target/release/examples/clip4k_bench.exe --drive P: --workload export --source-mb 512 --read-mb 128 --write-mb 256 --tracks 3 --exports 2
target/release/examples/clip4k_bench.exe --drive P: ... --delay-ms 5 --rate-mbps 100   # 模拟弱网
target/release/examples/clip_lock_check.exe --drive P:
```
