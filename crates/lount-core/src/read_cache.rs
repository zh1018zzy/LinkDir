//! 挂载端读缓存与顺序预读。
//!
//! 缓存只服务「确认顺序」的读取：视频播放、剪辑预览、整文件复制这类负载
//! 会连续拉几 MB 以上，按 256 KiB 对齐缓存并提前预读，可以把逐块往返压到接近零。
//! 拖时间线这类随机 seek 只取实际请求的字节，不放大到整块，避免浪费带宽。
//!
//! 一致性靠三点保证：
//! - 每个文件的缓存绑定共享端 generation，超过校验间隔先 stat 一次，版本变了就清空；
//! - 本端写入、截断、改名、删除后立刻失效对应路径；
//! - 断线重连后清空全部缓存，避免沿用断线前的旧内容。

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lount_proto::DEFAULT_CHUNK_SIZE;

/// 默认缓存上限 64 MiB。256 KiB 一块，最多约 256 块。
pub const DEFAULT_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;
/// 默认 generation 校验间隔。
pub const DEFAULT_VALIDATION_TTL: Duration = Duration::from_secs(2);
/// 顺序读触发预读时，向前多读 4 MiB。
pub const PREFETCH_AHEAD_BYTES: u64 = 4 * 1024 * 1024;
/// 距离已预读水位低于 1 MiB 时补充预读。
pub const PREFETCH_LOW_WATER: u64 = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct CacheConfig {
    pub max_bytes: usize,
    pub validation_ttl: Duration,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_CACHE_MAX_BYTES,
            validation_ttl: DEFAULT_VALIDATION_TTL,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// 完全命中缓存的请求次数。
    pub hits: u64,
    /// 需要从远端读取的请求次数。
    pub misses: u64,
    /// 后台预读补齐的块数。
    pub prefetched_blocks: u64,
    /// 实际从远端拉取的字节数（含预读）。
    pub fetched_bytes: u64,
    /// 因内存上限被淘汰的块数。
    pub evictions: u64,
}

/// 一次需要向远端发起的读取。
#[derive(Debug, Clone, Copy)]
pub struct FetchPlan {
    /// 网络请求起点。顺序读时为块起点，随机读时为调用方给的原偏移。
    pub offset: u64,
    /// 网络请求长度。
    pub len: u32,
    /// 顺序读时为块起点，需要写入缓存；随机读时为 None，直接返回不缓存。
    pub block_start: Option<u64>,
    /// 调用方请求中落在这段读取里的字节数。
    pub want_len: usize,
    /// 调用方请求在这段读取内的起始偏移（相对 offset）。
    pub want_offset: usize,
}

struct CachedBlock {
    /// 从块起点开始的连续有效字节，长度不超过 DEFAULT_CHUNK_SIZE。
    data: Vec<u8>,
    /// 已经读到文件末尾，后续不需要再补拉。
    eof: bool,
    last_used: u64,
}

struct FileCache {
    blocks: BTreeMap<u64, CachedBlock>,
    generation: Option<u64>,
    validated_at: Option<Instant>,
    /// 上一次顺序读结束的位置，用来判定当前请求是否延续顺序访问。
    sequential_end: Option<u64>,
    /// 已经安排预读到的位置（不含）。
    prefetch_cursor: Option<u64>,
    last_used: u64,
}

impl FileCache {
    fn new() -> Self {
        Self {
            blocks: BTreeMap::new(),
            generation: None,
            validated_at: None,
            sequential_end: None,
            prefetch_cursor: None,
            last_used: 0,
        }
    }

    fn block_bytes(&self) -> usize {
        self.blocks.values().map(|block| block.data.len()).sum()
    }
}

struct CacheState {
    files: HashMap<String, FileCache>,
    used_bytes: usize,
    clock: u64,
    stats: CacheStats,
}

/// 挂载端共享的读缓存。内部锁只保护内存结构，不跨越任何 await。
pub struct ReadCache {
    state: Mutex<CacheState>,
    config: CacheConfig,
}

impl ReadCache {
    pub fn new(config: CacheConfig) -> Self {
        Self {
            state: Mutex::new(CacheState {
                files: HashMap::new(),
                used_bytes: 0,
                clock: 0,
                stats: CacheStats::default(),
            }),
            config,
        }
    }

    pub fn stats(&self) -> CacheStats {
        self.lock().stats
    }

    pub fn config(&self) -> &CacheConfig {
        &self.config
    }

    /// 记录一次访问并判断是否属于顺序读。
    ///
    /// 从 0 开始，或紧跟上一次读取结束位置（允许不超过一个块的间隙），
    /// 都视为顺序读；跳到别处则重置顺序状态。
    pub fn note_access(&self, path: &str, offset: u64, len: usize) -> bool {
        let mut state = self.lock();
        let clock = state.tick();
        let file = state.files.entry(path.to_string()).or_insert_with(FileCache::new);
        file.last_used = clock;
        let end = offset.saturating_add(len as u64);
        let sequential = match file.sequential_end {
            None => offset == 0,
            Some(prev) => offset >= prev && offset - prev <= DEFAULT_CHUNK_SIZE as u64,
        };
        // 跳走后立即作废正在进行的预读水位，避免后台继续为旧位置白拉 4 MiB。
        if !sequential {
            file.prefetch_cursor = None;
        }
        file.sequential_end = Some(end);
        sequential
    }

    /// 当前顺序访问方向上的预读目标。随机跳读后会变成 `None`。
    pub fn current_prefetch_target(&self, path: &str) -> Option<u64> {
        self.lock().files.get(path).and_then(|file| file.prefetch_cursor)
    }

    /// 当前缓存的最新校验是否已超过 TTL，需要重新 stat 校验 generation。
    pub fn needs_validation(&self, path: &str) -> bool {
        let state = self.lock();
        let Some(file) = state.files.get(path) else {
            return true;
        };
        match file.validated_at {
            None => true,
            Some(at) => at.elapsed() >= self.config.validation_ttl,
        }
    }

    /// 记录一次 stat 校验结果。generation 与缓存绑定时记录，未绑定时清空缓存。
    pub fn set_validated(&self, path: &str, generation: u64) {
        let mut state = self.lock();
        let old = state.files.get(path).and_then(|file| file.generation);
        if old.is_some_and(|old| old != generation) {
            state.clear_file(path);
        }
        let clock = state.tick();
        let file = state.files.entry(path.to_string()).or_insert_with(FileCache::new);
        file.generation = Some(generation);
        file.validated_at = Some(Instant::now());
        file.last_used = clock;
    }

    /// 完全命中时返回请求区间的数据，并更新 LRU 时间。
    pub fn read(&self, path: &str, offset: u64, len: usize) -> Option<Vec<u8>> {
        if len == 0 {
            return Some(Vec::new());
        }
        let mut state = self.lock();
        let clock = state.tick();
        let file = state.files.get_mut(path)?;
        if file.blocks.is_empty() {
            return None;
        }
        file.last_used = clock;
        let mut out = Vec::with_capacity(len);
        let mut cursor = offset;
        let end = offset + len as u64;
        while cursor < end {
            let block_start = (cursor / DEFAULT_CHUNK_SIZE as u64) * DEFAULT_CHUNK_SIZE as u64;
            let block = file.blocks.get_mut(&block_start)?;
            let inner = (cursor - block_start) as usize;
            let available = block.data.len();
            if inner >= available {
                return None;
            }
            let want = ((end - cursor) as usize).min(available - inner);
            out.extend_from_slice(&block.data[inner..inner + want]);
            block.last_used = clock;
            cursor += want as u64;
            if want == 0 {
                return None;
            }
        }
        Some(out)
    }

    /// 完全命中时记一次命中。
    pub fn record_hit(&self) {
        self.lock().stats.hits += 1;
    }

    /// 记录一次实际网络读取的字节数（含后台预读）。
    pub fn record_fetched(&self, bytes: usize) {
        self.lock().stats.fetched_bytes += bytes as u64;
    }

    /// 生成远端读取计划。顺序读按块补齐并缓存；随机读只取实际需要的字节。
    pub fn plan_fetches(&self, path: &str, offset: u64, len: usize, sequential: bool) -> Vec<FetchPlan> {
        if len == 0 {
            return Vec::new();
        }
        self.lock().stats.misses += 1;
        if !sequential {
            // 非顺序读同样按块拆分：挂载端可能一次请求数 MiB（例如 Windows 读
            // 大文件），而服务端单次 read_range 只接受一个块大小以内的长度。
            let mut plans = Vec::new();
            let mut cursor = offset;
            let end = offset.saturating_add(len as u64);
            while cursor < end {
                let chunk = ((end - cursor) as usize).min(DEFAULT_CHUNK_SIZE as usize);
                plans.push(FetchPlan {
                    offset: cursor,
                    len: chunk as u32,
                    block_start: None,
                    want_len: chunk,
                    want_offset: 0,
                });
                cursor += chunk as u64;
            }
            return plans;
        }

        let mut state = self.lock();
        let clock = state.tick();
        let file = state.files.entry(path.to_string()).or_insert_with(FileCache::new);
        file.last_used = clock;
        let end = offset + len as u64;
        let first_block = (offset / DEFAULT_CHUNK_SIZE as u64) * DEFAULT_CHUNK_SIZE as u64;
        let last_block = ((end - 1) / DEFAULT_CHUNK_SIZE as u64) * DEFAULT_CHUNK_SIZE as u64;
        let mut plans = Vec::new();
        let mut block_start = first_block;
        while block_start <= last_block {
            let block_end = block_start + DEFAULT_CHUNK_SIZE as u64;
            let want_from = offset.max(block_start);
            let want_to = end.min(block_end);
            if let Some(block) = file.blocks.get_mut(&block_start) {
                block.last_used = clock;
            }
            // 每个覆盖块都生成计划，由调用方从返回数据里截取 want 区间。
            // 这里不能再跳过“已缓存”的块：并发读时缓存可能在 `read()` 失败后
            // 被别的线程补齐，跳过会让返回字节缺失甚至为空，WinFsp 会当成 EOF。
            plans.push(FetchPlan {
                offset: block_start,
                len: DEFAULT_CHUNK_SIZE,
                block_start: Some(block_start),
                want_len: (want_to - want_from) as usize,
                want_offset: (want_from - block_start) as usize,
            });
            block_start = block_end;
        }
        plans
    }

    /// 写入一个完整块（或读到 EOF 的尾部块）。
    pub fn insert(
        &self,
        path: &str,
        block_start: u64,
        data: Vec<u8>,
        eof: bool,
        is_prefetch: bool,
    ) {
        if data.is_empty() && !eof {
            return;
        }
        let mut state = self.lock();
        let clock = state.tick();
        let file = state.files.entry(path.to_string()).or_insert_with(FileCache::new);
        file.last_used = clock;
        let added = data.len();
        if let Some(old) = file.blocks.insert(
            block_start,
            CachedBlock {
                data,
                eof,
                last_used: clock,
            },
        ) {
            state.used_bytes -= old.data.len();
        }
        state.used_bytes += added;
        if is_prefetch {
            state.stats.prefetched_blocks += 1;
        }
        state.evict_to_limit(self.config.max_bytes);
    }

    /// 计算顺序读需要预读到的目标位置，并推进预读水位。
    /// 返回 `Some(target_end)` 表示后台应该补齐 `[current, target_end)`。
    pub fn take_prefetch_target(&self, path: &str, read_end: u64) -> Option<u64> {
        let mut state = self.lock();
        let file = state.files.get_mut(path)?;
        let cursor = file.prefetch_cursor.unwrap_or(read_end);
        // 随机跳读后重置水位，避免为旧位置继续预读。
        if read_end < cursor {
            file.prefetch_cursor = Some(read_end);
        }
        let cursor = file.prefetch_cursor.unwrap_or(read_end);
        if read_end.saturating_add(PREFETCH_LOW_WATER) >= cursor {
            let target = read_end.saturating_add(PREFETCH_AHEAD_BYTES);
            if target > cursor {
                file.prefetch_cursor = Some(target);
                return Some(target);
            }
        }
        None
    }

    /// 预读任务取下一批需要补齐的块起点，最多 `limit` 个。
    pub fn prefetch_blocks(&self, path: &str, cursor: u64, target: u64, limit: usize) -> Vec<u64> {
        let state = self.lock();
        let Some(file) = state.files.get(path) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut block_start = (cursor / DEFAULT_CHUNK_SIZE as u64) * DEFAULT_CHUNK_SIZE as u64;
        while block_start < target && out.len() < limit {
            let filled = file.blocks.get(&block_start).is_some_and(|block| {
                block.data.len() as u64 >= u64::from(DEFAULT_CHUNK_SIZE) || block.eof
            });
            if !filled {
                out.push(block_start);
            }
            block_start += DEFAULT_CHUNK_SIZE as u64;
        }
        out
    }

    /// 失效单个路径的缓存，并强制下次访问重新校验 generation。
    pub fn invalidate(&self, path: &str) {
        self.lock().clear_file(path);
    }

    /// 失效一个目录及其子路径（改名或移动目录时使用）。
    pub fn invalidate_prefix(&self, prefix: &str) {
        if prefix.is_empty() {
            self.invalidate_all();
            return;
        }
        let mut state = self.lock();
        let exact = prefix.to_string();
        let with_slash = format!("{prefix}/");
        let keys: Vec<String> = state
            .files
            .keys()
            .filter(|key| key.as_str() == exact || key.starts_with(&with_slash))
            .cloned()
            .collect();
        for key in keys {
            state.clear_file(&key);
        }
    }

    pub fn invalidate_all(&self) {
        let mut state = self.lock();
        state.files.clear();
        state.used_bytes = 0;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CacheState> {
        self.state.lock().expect("read cache mutex")
    }
}

impl CacheState {
    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn clear_file(&mut self, path: &str) {
        let dropped = self.files.get(path).map_or(0, FileCache::block_bytes);
        self.used_bytes -= dropped;
        if let Some(file) = self.files.get_mut(path) {
            file.blocks.clear();
            file.generation = None;
            file.validated_at = None;
            file.prefetch_cursor = None;
        }
    }

    /// 按最近使用时间淘汰，直到总占用不超过上限。
    fn evict_to_limit(&mut self, limit: usize) {
        if self.used_bytes <= limit {
            return;
        }
        let mut victims: Vec<(u64, String, u64, usize)> = Vec::new();
        for (path, file) in &self.files {
            for (&block_start, block) in &file.blocks {
                victims.push((block.last_used, path.clone(), block_start, block.data.len()));
            }
        }
        victims.sort_unstable_by_key(|item| item.0);
        for (_, path, block_start, len) in victims {
            if self.used_bytes <= limit {
                break;
            }
            if let Some(file) = self.files.get_mut(&path) {
                if file.blocks.remove(&block_start).is_some() {
                    self.used_bytes -= len;
                    self.stats.evictions += 1;
                }
            }
        }
    }
}
