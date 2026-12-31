//! 剪映 4K 工作负载压测：真实 WinFsp/FUSE 挂载盘 + 真实协议栈 + 可选延迟/限速代理。
//!
//! 不驱动剪映界面，而是用剪映这类剪辑软件的典型 I/O 模式压挂载盘：
//! 1. 顺序播放读取：4K 素材按 256 KiB 块连续读（解码预览）；
//! 2. 时间线 scrub：随机 seek 到 GOP 边界读 1 MiB，再连续读 2 个 64 KiB 帧；
//! 3. 导出成片：64 KiB 块顺序写，每 128 MiB 刷一次盘，结束时 flush + close。
//!
//! 统计命中率、吞吐、单次操作延迟分布，并与 WinFsp 回调 25 秒超时对比余量。
//!
//! 用法（Windows）：
//!   cargo run -p lount-mount --release --example clip4k_bench -- \
//!     --drive P: --source-mb 512 --read-mb 128 --scrub-count 200 --write-mb 256
//! 模拟弱网：追加 `--delay-ms 25 --rate-mbps 50`（每方向空闲延迟 25 ms、总带宽 50 Mbps）。

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lount_core::{serve_on, ClientKind, Invite, RemoteShare, ShareConfig};
use lount_mount::{mount_share, prepare_runtime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};

const MIB: u64 = 1024 * 1024;
/// WinFsp 挂载回调单次远程 IO 的硬超时，见 `crates/lount-mount/src/windows.rs`。
const CALLBACK_TIMEOUT_SECS: f64 = 25.0;

struct Args {
    drive: String,
    root: PathBuf,
    source_mb: u64,
    read_mb: u64,
    scrub_count: usize,
    write_mb: u64,
    delay_ms: u64,
    rate_mbps: f64,
    keep: bool,
    /// basic = 顺序读 + scrub + 导出写；export = 导出编码线程混合负载。
    workload: String,
    tracks: usize,
    exports: usize,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            drive: "P:".into(),
            root: std::env::temp_dir().join("lount-clip4k-bench"),
            source_mb: 512,
            read_mb: 128,
            scrub_count: 200,
            write_mb: 256,
            delay_ms: 0,
            rate_mbps: 0.0,
            keep: false,
            workload: "basic".into(),
            tracks: 3,
            exports: 2,
        }
    }
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut iter = std::env::args().skip(1);
    while let Some(flag) = iter.next() {
        let mut next = |name: &str| {
            iter.next()
                .ok_or_else(|| format!("{name} 缺少参数值"))
        };
        match flag.as_str() {
            "--drive" => args.drive = next("--drive")?,
            "--root" => args.root = PathBuf::from(next("--root")?),
            "--source-mb" => args.source_mb = next("--source-mb")?.parse().map_err(|_| "source-mb")?,
            "--read-mb" => args.read_mb = next("--read-mb")?.parse().map_err(|_| "read-mb")?,
            "--scrub-count" => args.scrub_count = next("--scrub-count")?.parse().map_err(|_| "scrub-count")?,
            "--write-mb" => args.write_mb = next("--write-mb")?.parse().map_err(|_| "write-mb")?,
            "--delay-ms" => args.delay_ms = next("--delay-ms")?.parse().map_err(|_| "delay-ms")?,
            "--rate-mbps" => args.rate_mbps = next("--rate-mbps")?.parse().map_err(|_| "rate-mbps")?,
            "--workload" => args.workload = next("--workload")?,
            "--tracks" => args.tracks = next("--tracks")?.parse().map_err(|_| "tracks")?,
            "--exports" => args.exports = next("--exports")?.parse().map_err(|_| "exports")?,
            "--keep" => args.keep = true,
            other => return Err(format!("未知参数: {other}")),
        }
    }
    Ok(args)
}

fn percentiles(samples: &[f64]) -> (f64, f64, f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let pick = |p: f64| -> f64 {
        let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
        sorted[idx]
    };
    (
        pick(0.50),
        pick(0.95),
        pick(0.99),
        sorted[sorted.len() - 1],
    )
}

struct Scenario {
    bytes: u64,
    seconds: f64,
    ops: usize,
    errors: u64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_ms: f64,
}

impl Scenario {
    fn new(bytes: u64, seconds: f64, ops: usize, errors: u64, samples: &[f64]) -> Self {
        let (p50, p95, p99, max) = percentiles(samples);
        Self {
            bytes,
            seconds,
            ops,
            errors,
            p50_ms: p50,
            p95_ms: p95,
            p99_ms: p99,
            max_ms: max,
        }
    }
    fn mbps(&self) -> f64 {
        if self.seconds <= 0.0 { 0.0 } else { self.bytes as f64 / MIB as f64 / self.seconds }
    }
}

/// 单个场景期间的读缓存差分。
struct CacheDelta {
    hits: u64,
    misses: u64,
    fetched_bytes: u64,
}
impl CacheDelta {
    fn between(before: &lount_core::read_cache::CacheStats, after: &lount_core::read_cache::CacheStats) -> Self {
        Self {
            hits: after.hits.saturating_sub(before.hits),
            misses: after.misses.saturating_sub(before.misses),
            fetched_bytes: after.fetched_bytes.saturating_sub(before.fetched_bytes),
        }
    }
    fn hit_rate(&self) -> f64 {
        let total = self.hits + self.misses;
        if total == 0 { 0.0 } else { self.hits as f64 / total as f64 }
    }
}

fn generate_source(path: &Path, size: u64) -> std::io::Result<()> {
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() == size {
            return Ok(());
        }
    }
    let mut file = File::create(path)?;
    let mut block = vec![0u8; 4 * 1024 * 1024];
    let mut state = 0x1234_5678u32;
    for byte in block.iter_mut() {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *byte = (state >> 24) as u8;
    }
    let mut left = size;
    while left > 0 {
        let n = left.min(block.len() as u64) as usize;
        file.write_all(&block[..n])?;
        left -= n as u64;
    }
    file.sync_all()?;
    Ok(())
}

fn bench_sequential_read(path: &Path, bytes: u64, block: usize) -> Scenario {
    bench_read_from(path, 0, bytes, block)
}

fn bench_read_from(path: &Path, start_offset: u64, bytes: u64, block: usize) -> Scenario {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return Scenario::new(0, 0.0, 0, 1, &[]),
    };
    if start_offset > 0 && file.seek(SeekFrom::Start(start_offset)).is_err() {
        return Scenario::new(0, 0.0, 0, 1, &[]);
    }
    let mut buf = vec![0u8; block];
    let mut samples = Vec::new();
    let mut errors = 0u64;
    let mut read = 0u64;
    let start = Instant::now();
    while read < bytes {
        let t = Instant::now();
        match file.read(&mut buf) {
            Ok(0) => {
                if read < bytes {
                    let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
                    eprintln!("[bench] 提前 EOF: read={read} target={bytes} file_len={size}");
                }
                break;
            }
            Ok(n) => {
                samples.push(t.elapsed().as_secs_f64() * 1000.0);
                read += n as u64;
            }
            Err(_) => {
                errors += 1;
                break;
            }
        }
    }
    Scenario::new(read, start.elapsed().as_secs_f64(), samples.len(), errors, &samples)
}

/// 多线程场景的聚合指标：字节与操作数求和，wall clock 计吞吐，延迟取各线程最大值。
fn combine(parts: &[Scenario], wall_seconds: f64) -> Scenario {
    Scenario {
        bytes: parts.iter().map(|part| part.bytes).sum(),
        seconds: wall_seconds,
        ops: parts.iter().map(|part| part.ops).sum(),
        errors: parts.iter().map(|part| part.errors).sum(),
        p50_ms: parts.iter().map(|part| part.p50_ms).fold(0.0, f64::max),
        p95_ms: parts.iter().map(|part| part.p95_ms).fold(0.0, f64::max),
        p99_ms: parts.iter().map(|part| part.p99_ms).fold(0.0, f64::max),
        max_ms: parts.iter().map(|part| part.max_ms).fold(0.0, f64::max),
    }
}

fn bench_scrub(path: &Path, size: u64, count: usize) -> Scenario {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(_) => return Scenario::new(0, 0.0, 0, 1, &[]),
    };
    let gop = MIB as usize;
    let frame = 64 * 1024usize;
    let mut gop_buf = vec![0u8; gop];
    let mut frame_buf = vec![0u8; frame];
    let mut samples = Vec::with_capacity(count);
    let mut errors = 0u64;
    let mut bytes = 0u64;
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let span = size.saturating_sub(3 * MIB);
    let start = Instant::now();
    for _ in 0..count {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let pos = if span == 0 { 0 } else { seed % span };
        let t = Instant::now();
        if file.seek(SeekFrom::Start(pos)).is_err() {
            errors += 1;
            continue;
        }
        let mut ok = true;
        if file.read_exact(&mut gop_buf).is_err() {
            errors += 1;
            ok = false;
        } else {
            bytes += gop as u64;
        }
        if ok {
            for _ in 0..2 {
                if file.read_exact(&mut frame_buf).is_err() {
                    errors += 1;
                    break;
                }
                bytes += frame as u64;
            }
        }
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    Scenario::new(bytes, start.elapsed().as_secs_f64(), samples.len(), errors, &samples)
}

fn bench_export_write(path: &Path, bytes: u64, block: usize) -> (Scenario, Vec<f64>, f64) {
    let mut file = match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
    {
        Ok(file) => file,
        Err(_) => return (Scenario::new(0, 0.0, 0, 1, &[]), Vec::new(), 0.0),
    };
    let data = vec![0xABu8; block];
    let mut samples = Vec::new();
    let mut sync_samples = Vec::new();
    let mut errors = 0u64;
    let mut written = 0u64;
    let start = Instant::now();
    while written < bytes {
        let t = Instant::now();
        if file.write_all(&data).is_err() {
            errors += 1;
            break;
        }
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
        written += block as u64;
        if written % (128 * MIB) == 0 {
            let t = Instant::now();
            if file.sync_all().is_err() {
                errors += 1;
                break;
            }
            sync_samples.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let flush_start = Instant::now();
    let _ = file.sync_all();
    let flush_ms = flush_start.elapsed().as_secs_f64() * 1000.0;
    let scenario = Scenario::new(written, start.elapsed().as_secs_f64(), samples.len(), errors, &samples);
    drop(file);
    (scenario, sync_samples, flush_ms)
}

/// 全局令牌桶：所有连接共享一条链路带宽。
struct RateLimiter {
    started: Instant,
    total: std::sync::atomic::AtomicU64,
}

impl RateLimiter {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            total: std::sync::atomic::AtomicU64::new(0),
        }
    }
    /// 返回当前超高字节需要补睡的时长。
    fn debt(&self, bytes: u64, rate_mbps: f64) -> Option<Duration> {
        if rate_mbps <= 0.0 {
            return None;
        }
        let total = self
            .total
            .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed)
            + bytes;
        let expect = Duration::from_secs_f64(total as f64 * 8.0 / (rate_mbps * 1_000_000.0));
        let elapsed = self.started.elapsed();
        expect.checked_sub(elapsed).filter(|d| !d.is_zero())
    }
}

/// 本地 TCP 代理：注入空闲首包延迟（模拟 RTT 的一半）和全局限速（模拟带宽）。
async fn start_proxy(target: SocketAddr, delay_ms: u64, rate_mbps: f64) -> SocketAddr {
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .await
        .expect("proxy bind");
    let addr = listener.local_addr().expect("proxy addr");
    let limiter = Arc::new(RateLimiter::new());
    tokio::spawn(async move {
        loop {
            let Ok((inbound, _)) = listener.accept().await else {
                break;
            };
            let delay = Duration::from_millis(delay_ms);
            let rate = rate_mbps;
            let limiter = Arc::clone(&limiter);
            tokio::spawn(async move {
                let Ok(outbound) = TcpStream::connect(target).await else {
                    return;
                };
                let (in_r, in_w) = inbound.into_split();
                let (out_r, out_w) = outbound.into_split();
                let up = tokio::spawn(pump(in_r, out_w, delay, rate, Arc::clone(&limiter)));
                let down = tokio::spawn(pump(out_r, in_w, delay, rate, limiter));
                let _ = up.await;
                let _ = down.await;
            });
        }
    });
    addr
}

async fn pump(
    mut reader: OwnedReadHalf,
    mut writer: OwnedWriteHalf,
    delay: Duration,
    rate_mbps: f64,
    limiter: Arc<RateLimiter>,
) {
    let mut buf = vec![0u8; 256 * 1024];
    let mut last_activity = Instant::now() - Duration::from_secs(1);
    loop {
        let n = match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        if let Some(debt) = limiter.debt(n as u64, rate_mbps) {
            tokio::time::sleep(debt).await;
        }
        // 只有对端空闲后发来的首包才加往返延迟，避免把大块传输按段放大。
        if !delay.is_zero() && last_activity.elapsed() > Duration::from_millis(30) {
            tokio::time::sleep(delay).await;
        }
        if writer.write_all(&buf[..n]).await.is_err() {
            break;
        }
        last_activity = Instant::now();
    }
    let _ = writer.shutdown().await;
}

fn fmt_num(value: f64) -> String {
    format!("{value:.2}")
}

struct ExportReport {
    mixed_read: Scenario,
    mixed_write: Scenario,
    multi_track: Scenario,
    multi_export: Scenario,
}

/// 导出编码线程场景：剪映导出时会同时读源素材、多轨并发读、并可能同时跑多个导出任务。
fn run_export_workload(args: &Args, mounted_source: &Path) -> ExportReport {
    let tracks = args.tracks.max(1);
    let exports = args.exports.max(1);

    // 1) 混合读写：读源素材与写成片并行。
    let (mixed_read, mixed_write) = std::thread::scope(|scope| {
        let source = mounted_source.to_path_buf();
        let read_bytes = args.read_mb * MIB;
        let read_handle = scope.spawn(move || bench_read_from(&source, 0, read_bytes, 256 * 1024));
        let export_path = PathBuf::from(format!("{}\\export_mixed.mp4", args.drive));
        let write_bytes = args.write_mb * MIB;
        let write_handle =
            scope.spawn(move || bench_export_write(&export_path, write_bytes, 64 * 1024).0);
        (read_handle.join().unwrap(), write_handle.join().unwrap())
    });

    // 2) 多轨并发读：每条轨道从素材不同位置顺序读。
    let per_track = args.read_mb * MIB / tracks as u64;
    let source_size = args.source_mb * MIB;
    let track_start = Instant::now();
    let track_parts: Vec<Scenario> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for index in 0..tracks {
            let source = mounted_source.to_path_buf();
            let offset = source_size * index as u64 / tracks as u64;
            handles.push(scope.spawn(move || {
                bench_read_from(&source, offset, per_track, 256 * 1024)
            }));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    let multi_track = combine(&track_parts, track_start.elapsed().as_secs_f64());

    // 3) 多导出任务并发：多个导出文件同时写。
    let per_export = args.write_mb * MIB / exports as u64;
    let export_start = Instant::now();
    let export_parts: Vec<Scenario> = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for index in 0..exports {
            let path = PathBuf::from(format!("{}\\export_{index}.mp4", args.drive));
            handles.push(scope.spawn(move || {
                bench_export_write(&path, per_export, 64 * 1024).0
            }));
        }
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    let multi_export = combine(&export_parts, export_start.elapsed().as_secs_f64());

    ExportReport {
        mixed_read,
        mixed_write,
        multi_track,
        multi_export,
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args().map_err(|err| format!("参数错误: {err}"))?;
    prepare_runtime();
    fs::create_dir_all(&args.root)?;
    let root = fs::canonicalize(&args.root)?;

    let source_name = "source_4k.mp4";
    let export_name = "export_4k.mp4";
    let source_size = args.source_mb * MIB;
    println!("[1/4] 生成测试素材 {} MiB -> {}", args.source_mb, root.display());
    generate_source(&root.join(source_name), source_size)?;

    let token = "clip4k-bench-token".to_string();
    let mut config = ShareConfig::new(root.clone(), token.clone(), 0)?;
    config.bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let fingerprint = config.fingerprint().to_string();
    let (server_addr, server_handle) = serve_on(config).await?;

    let connect_addr = if args.delay_ms > 0 || args.rate_mbps > 0.0 {
        start_proxy(server_addr, args.delay_ms, args.rate_mbps).await
    } else {
        server_addr
    };
    println!(
        "[2/4] 共享端 {}，代理 {}（delay={}ms 单向, rate={} Mbps）",
        server_addr, connect_addr, args.delay_ms, args.rate_mbps
    );
    let invite = Invite::tcp(connect_addr, token, fingerprint);
    let share = Arc::new(RemoteShare::connect_as(invite, 4, ClientKind::Mount).await?);
    let mount = mount_share(Arc::clone(&share), &args.drive)?;
    // 等盘符在系统里出现。
    let mounted_source = PathBuf::from(format!("{}\\{}", args.drive, source_name));
    let mounted_export = PathBuf::from(format!("{}\\{}", args.drive, export_name));
    let mut ready = false;
    for _ in 0..40 {
        if mounted_source.exists() {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if !ready {
        return Err(format!("挂载盘 {} 未就绪", args.drive).into());
    }
    println!("[3/4] 已挂载 {}，开始压测", args.drive);

    if args.workload == "export" {
        let tracks = args.tracks.max(1);
        let exports = args.exports.max(1);
        let writes0 = share.write_stats();
        let report = run_export_workload(&args, &mounted_source);
        let _ = share.flush("export_mixed.mp4").await;
        for index in 0..exports {
            let _ = share.flush(&format!("export_{index}.mp4")).await;
        }
        let writes1 = share.write_stats();
        let flushed_batches = writes1.flushed_batches.saturating_sub(writes0.flushed_batches);
        let flushed_bytes = writes1.flushed_bytes.saturating_sub(writes0.flushed_bytes);
        let max_single_ms = [
            report.mixed_read.max_ms,
            report.mixed_write.max_ms,
            report.multi_track.max_ms,
            report.multi_export.max_ms,
        ]
        .into_iter()
        .fold(0.0f64, f64::max);
        let margin = if max_single_ms <= 0.0 {
            f64::INFINITY
        } else {
            (CALLBACK_TIMEOUT_SECS * 1000.0) / max_single_ms
        };

        println!("[4/4] 导出编码线程压测完成（{tracks} 轨并发读，{exports} 个导出任务并发）\n");
        println!("| 场景 | 数据量 | 耗时 | 吞吐 | 操作数 | p50 | p95 | p99 | max | 错误 |");
        println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
        for (name, s) in [
            ("导出同时读源素材(读线程)".to_string(), &report.mixed_read),
            ("导出同时写目标(写线程)".to_string(), &report.mixed_write),
            (format!("多{tracks}轨并发读(聚合)"), &report.multi_track),
            (format!("{exports}个导出任务并发(聚合)"), &report.multi_export),
        ] {
            println!(
                "| {} | {} MiB | {} s | {} MiB/s | {} | {} ms | {} ms | {} ms | {} ms | {} |",
                name,
                s.bytes / MIB,
                fmt_num(s.seconds),
                fmt_num(s.mbps()),
                s.ops,
                fmt_num(s.p50_ms),
                fmt_num(s.p95_ms),
                fmt_num(s.p99_ms),
                fmt_num(s.max_ms),
                s.errors
            );
        }
        println!();
        println!(
            "写缓冲（导出阶段）: flushed_batches={} flushed={} MiB 平均每批={} KiB",
            flushed_batches,
            flushed_bytes / MIB,
            if flushed_batches > 0 { flushed_bytes / flushed_batches as u64 / 1024 } else { 0 }
        );
        println!(
            "单次 IO 最大耗时 {} ms，相对 25 s 超时余量 {}x（{}）",
            fmt_num(max_single_ms),
            fmt_num(margin),
            if max_single_ms < CALLBACK_TIMEOUT_SECS * 1000.0 { "未超时" } else { "已超时" }
        );
        println!(
            "\nJSON {{\"workload\":\"export\",\"tracks\":{tracks},\"exports\":{exports},\"delay_ms\":{},\"rate_mbps\":{},\"mixed_read\":{{\"bytes\":{},\"seconds\":{},\"mbps\":{},\"p95_ms\":{},\"max_ms\":{},\"errors\":{}}},\"mixed_write\":{{\"bytes\":{},\"seconds\":{},\"mbps\":{},\"p95_ms\":{},\"max_ms\":{},\"errors\":{}}},\"multi_track\":{{\"bytes\":{},\"seconds\":{},\"mbps\":{},\"p95_ms\":{},\"max_ms\":{},\"errors\":{}}},\"multi_export\":{{\"bytes\":{},\"seconds\":{},\"mbps\":{},\"p95_ms\":{},\"max_ms\":{},\"errors\":{}}},\"flushed_batches\":{},\"flushed_bytes\":{},\"max_single_ms\":{},\"timeout_margin\":{}}}",
            args.delay_ms,
            fmt_num(args.rate_mbps),
            report.mixed_read.bytes, fmt_num(report.mixed_read.seconds), fmt_num(report.mixed_read.mbps()), fmt_num(report.mixed_read.p95_ms), fmt_num(report.mixed_read.max_ms), report.mixed_read.errors,
            report.mixed_write.bytes, fmt_num(report.mixed_write.seconds), fmt_num(report.mixed_write.mbps()), fmt_num(report.mixed_write.p95_ms), fmt_num(report.mixed_write.max_ms), report.mixed_write.errors,
            report.multi_track.bytes, fmt_num(report.multi_track.seconds), fmt_num(report.multi_track.mbps()), fmt_num(report.multi_track.p95_ms), fmt_num(report.multi_track.max_ms), report.multi_track.errors,
            report.multi_export.bytes, fmt_num(report.multi_export.seconds), fmt_num(report.multi_export.mbps()), fmt_num(report.multi_export.p95_ms), fmt_num(report.multi_export.max_ms), report.multi_export.errors,
            flushed_batches, flushed_bytes, fmt_num(max_single_ms), fmt_num(margin)
        );

        drop(mount);
        server_handle.abort();
        if !args.keep {
            let _ = fs::remove_file(root.join(source_name));
            let _ = fs::remove_file(root.join("export_mixed.mp4"));
            for index in 0..exports {
                let _ = fs::remove_file(root.join(format!("export_{index}.mp4")));
            }
            let _ = fs::remove_dir(&root);
        }
        return Ok(());
    }

    let cache0 = share.cache_stats();
    let seq = bench_sequential_read(&mounted_source, args.read_mb * MIB, 256 * 1024);
    let cache1 = share.cache_stats();
    let scrub = bench_scrub(&mounted_source, source_size, args.scrub_count);
    let cache2 = share.cache_stats();
    let writes0 = share.write_stats();
    let (export, sync_samples, flush_ms) = bench_export_write(&mounted_export, args.write_mb * MIB, 64 * 1024);
    let _ = share.flush(export_name);
    let cache3 = share.cache_stats();
    let writes1 = share.write_stats();

    let seq_cache = CacheDelta::between(&cache0, &cache1);
    let scrub_cache = CacheDelta::between(&cache1, &cache2);
    let all_cache = CacheDelta::between(&cache0, &cache3);
    let flushed_batches = writes1.flushed_batches.saturating_sub(writes0.flushed_batches);
    let flushed_bytes = writes1.flushed_bytes.saturating_sub(writes0.flushed_bytes);
    let buffered_left = writes1.buffered_bytes;

    let max_single_ms = [seq.max_ms, scrub.max_ms, export.max_ms, flush_ms]
        .into_iter()
        .fold(0.0f64, f64::max);
    let margin = if max_single_ms <= 0.0 { f64::INFINITY } else { (CALLBACK_TIMEOUT_SECS * 1000.0) / max_single_ms };
    let sync_max = percentiles(&sync_samples).3;

    println!("[4/4] 压测完成，结果如下\n");
    println!("| 场景 | 数据量 | 耗时 | 吞吐 | 操作数 | p50 | p95 | p99 | max | 错误 |");
    println!("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |");
    for (name, s) in [
        ("顺序播放读取 256K", &seq),
        ("时间线 scrub 1M+2x64K", &scrub),
        ("导出写 64K", &export),
    ] {
        println!(
            "| {} | {} MiB | {} s | {} MiB/s | {} | {} ms | {} ms | {} ms | {} ms | {} |",
            name,
            s.bytes / MIB,
            fmt_num(s.seconds),
            fmt_num(s.mbps()),
            s.ops,
            fmt_num(s.p50_ms),
            fmt_num(s.p95_ms),
            fmt_num(s.p99_ms),
            fmt_num(s.max_ms),
            s.errors
        );
    }
    println!();
    println!(
        "读缓存（顺序播放）: hits={} misses={} 命中率={}% 拉取={} MiB 放大率={}x",
        seq_cache.hits,
        seq_cache.misses,
        fmt_num(seq_cache.hit_rate() * 100.0),
        fmt_num(seq_cache.fetched_bytes as f64 / MIB as f64),
        fmt_num(if seq.bytes == 0 { 0.0 } else { seq_cache.fetched_bytes as f64 / seq.bytes as f64 })
    );
    println!(
        "读缓存（时间线 scrub）: hits={} misses={} 命中率={}% 拉取={} MiB 放大率={}x",
        scrub_cache.hits,
        scrub_cache.misses,
        fmt_num(scrub_cache.hit_rate() * 100.0),
        fmt_num(scrub_cache.fetched_bytes as f64 / MIB as f64),
        fmt_num(if scrub.bytes == 0 { 0.0 } else { scrub_cache.fetched_bytes as f64 / scrub.bytes as f64 })
    );
    println!(
        "读缓存（全程）: hits={} misses={} 命中率={}% 拉取={} MiB",
        all_cache.hits,
        all_cache.misses,
        fmt_num(all_cache.hit_rate() * 100.0),
        fmt_num(all_cache.fetched_bytes as f64 / MIB as f64)
    );
    println!(
        "写缓冲: flushed_batches={} flushed={} MiB 平均每批={} KiB 剩余={} B",
        flushed_batches,
        flushed_bytes / MIB,
        if flushed_batches > 0 { flushed_bytes / flushed_batches as u64 / 1024 } else { 0 },
        buffered_left
    );
    println!(
        "sync/close 刷盘耗时: max={} ms, 最后 flush={} ms",
        fmt_num(sync_max),
        fmt_num(flush_ms)
    );
    println!(
        "单次 IO 最大耗时 {} ms，相对 25 s 超时余量 {}x（{}）",
        fmt_num(max_single_ms),
        fmt_num(margin),
        if max_single_ms < CALLBACK_TIMEOUT_SECS * 1000.0 { "未超时" } else { "已超时" }
    );

    println!(
        "\nJSON {{\"delay_ms\":{},\"rate_mbps\":{},\"seq\":{{\"bytes\":{},\"seconds\":{},\"mbps\":{},\"p50_ms\":{},\"p95_ms\":{},\"p99_ms\":{},\"max_ms\":{},\"errors\":{},\"hits\":{},\"misses\":{},\"hit_rate\":{},\"fetched_bytes\":{},\"amplification\":{}}},\"scrub\":{{\"bytes\":{},\"seconds\":{},\"mbps\":{},\"p50_ms\":{},\"p95_ms\":{},\"p99_ms\":{},\"max_ms\":{},\"errors\":{},\"hits\":{},\"misses\":{},\"hit_rate\":{},\"fetched_bytes\":{},\"amplification\":{}}},\"export\":{{\"bytes\":{},\"seconds\":{},\"mbps\":{},\"p50_ms\":{},\"p95_ms\":{},\"p99_ms\":{},\"max_ms\":{},\"errors\":{}}},\"write\":{{\"flushed_batches\":{},\"flushed_bytes\":{},\"buffered_bytes\":{}}},\"flush_ms\":{},\"max_single_ms\":{},\"timeout_margin\":{}}}",
        args.delay_ms,
        fmt_num(args.rate_mbps),
        seq.bytes, fmt_num(seq.seconds), fmt_num(seq.mbps()), fmt_num(seq.p50_ms), fmt_num(seq.p95_ms), fmt_num(seq.p99_ms), fmt_num(seq.max_ms), seq.errors,
        seq_cache.hits, seq_cache.misses, fmt_num(seq_cache.hit_rate()), seq_cache.fetched_bytes,
        fmt_num(if seq.bytes == 0 { 0.0 } else { seq_cache.fetched_bytes as f64 / seq.bytes as f64 }),
        scrub.bytes, fmt_num(scrub.seconds), fmt_num(scrub.mbps()), fmt_num(scrub.p50_ms), fmt_num(scrub.p95_ms), fmt_num(scrub.p99_ms), fmt_num(scrub.max_ms), scrub.errors,
        scrub_cache.hits, scrub_cache.misses, fmt_num(scrub_cache.hit_rate()), scrub_cache.fetched_bytes,
        fmt_num(if scrub.bytes == 0 { 0.0 } else { scrub_cache.fetched_bytes as f64 / scrub.bytes as f64 }),
        export.bytes, fmt_num(export.seconds), fmt_num(export.mbps()), fmt_num(export.p50_ms), fmt_num(export.p95_ms), fmt_num(export.p99_ms), fmt_num(export.max_ms), export.errors,
        flushed_batches, flushed_bytes, buffered_left,
        fmt_num(flush_ms), fmt_num(max_single_ms), fmt_num(margin)
    );

    drop(mount);
    server_handle.abort();
    if !args.keep {
        let _ = fs::remove_file(root.join(source_name));
        let _ = fs::remove_file(root.join(export_name));
        let _ = fs::remove_dir(&root);
    }
    Ok(())
}
