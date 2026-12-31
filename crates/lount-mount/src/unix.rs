//! macOS / Linux 的 FUSE 挂载。
//!
//! FUSE 回调跑在独立线程上，远程读写通过专用 Tokio 运行时阻塞等待，
//! 避免和命令行自己的运行时互相卡住。

use std::collections::HashMap;
use std::ffi::OsStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use fuser::{
    spawn_mount, BackgroundSession, Config, Errno, FileAttr, FileHandle, FileType, Filesystem,
    FopenFlags, Generation, INodeNo, InitFlags, KernelConfig, LockOwner, LockType, MountOption,
    ReplyAttr, ReplyCreate, ReplyData, ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyLock,
    ReplyOpen, ReplyStatfs, ReplyWrite, Request, SessionACL, SetAttr,
};
use lount_core::{CoreError, RemoteShare};
use lount_proto::{DirEntry, ErrorCode};
use tokio::runtime::{Handle, Runtime};

use crate::MountError;

const ROOT_INO: u64 = 1;
const TTL: Duration = Duration::from_secs(1);
const GENERATION: Generation = Generation(0);
/// 阻塞加锁可能等很久，不能套用普通远程访问的 15 秒超时。
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
const WHOLE_FILE_END: u64 = u64::MAX;

/// 已挂上的 Unix 目录。
pub struct UnixMount {
    session: Option<BackgroundSession>,
}

impl Drop for UnixMount {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            let _ = session.umount_and_join();
        }
    }
}

fn fs_runtime_handle() -> Handle {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(4)
                .enable_all()
                .thread_name("lount-fuse")
                .build()
                .expect("无法启动挂载运行时")
        })
        .handle()
        .clone()
}

/// 把远程共享挂到指定目录。目录不存在时会先创建。
pub fn mount_unix(share: Arc<RemoteShare>, mountpoint: &str) -> Result<UnixMount, MountError> {
    std::fs::create_dir_all(mountpoint)
        .map_err(|err| MountError::Message(format!("mkdir_mount_failed:{mountpoint}: {err}")))?;

    let writable = share.writable;
    let fs = RemoteFs::new(share);
    let mut config = Config::default();
    config.mount_options = vec![
        MountOption::FSName("lount".into()),
        if writable {
            MountOption::RW
        } else {
            MountOption::RO
        },
        MountOption::NoAtime,
    ];
    // 挂载给当前用户使用，避免其他本机账户直接看到共享内容。
    config.acl = SessionACL::Owner;
    config.n_threads = Some(4);

    let session = spawn_mount(fs, mountpoint, &config)
        .map_err(|err| MountError::Message(format!("folder_mount_failed:{mountpoint}: {err}")))?;
    Ok(UnixMount {
        session: Some(session),
    })
}

struct InodeTable {
    next: u64,
    by_ino: HashMap<u64, String>,
    by_path: HashMap<String, u64>,
}

impl InodeTable {
    fn new() -> Self {
        let mut by_ino = HashMap::new();
        let mut by_path = HashMap::new();
        by_ino.insert(ROOT_INO, String::new());
        by_path.insert(String::new(), ROOT_INO);
        Self {
            next: ROOT_INO + 1,
            by_ino,
            by_path,
        }
    }

    fn path(&self, ino: u64) -> Option<String> {
        self.by_ino.get(&ino).cloned()
    }

    fn intern(&mut self, path: String) -> u64 {
        if let Some(ino) = self.by_path.get(&path) {
            return *ino;
        }
        let ino = self.next;
        self.next += 1;
        self.by_ino.insert(ino, path.clone());
        self.by_path.insert(path, ino);
        ino
    }

    fn forget_path(&mut self, path: &str) {
        if let Some(ino) = self.by_path.remove(path) {
            self.by_ino.remove(&ino);
        }
    }

    fn rename_path(&mut self, from: &str, to: &str) {
        let Some(ino) = self.by_path.remove(from) else {
            return;
        };
        if let Some(old) = self.by_path.remove(to) {
            self.by_ino.remove(&old);
        }
        self.by_ino.insert(ino, to.to_string());
        self.by_path.insert(to.to_string(), ino);

        let prefix = format!("{from}/");
        let children: Vec<(u64, String)> = self
            .by_ino
            .iter()
            .filter(|(_, path)| path.starts_with(&prefix))
            .map(|(ino, path)| (*ino, path.clone()))
            .collect();
        for (ino, path) in children {
            self.by_path.remove(&path);
            let renamed = format!("{to}/{}", &path[prefix.len()..]);
            self.by_ino.insert(ino, renamed.clone());
            self.by_path.insert(renamed, ino);
        }
    }
}

struct OpenFile {
    remote_handle: u64,
    write: bool,
}

struct RemoteFs {
    share: Arc<RemoteShare>,
    runtime: Handle,
    inodes: Mutex<InodeTable>,
    handles: Mutex<HashMap<u64, OpenFile>>,
    next_fh: AtomicU64,
}

impl RemoteFs {
    fn new(share: Arc<RemoteShare>) -> Self {
        Self {
            share,
            runtime: fs_runtime_handle(),
            inodes: Mutex::new(InodeTable::new()),
            handles: Mutex::new(HashMap::new()),
            next_fh: AtomicU64::new(1),
        }
    }

    fn block_on<T>(
        &self,
        fut: impl std::future::Future<Output = lount_core::Result<T>>,
    ) -> Result<T, Errno> {
        self.block_on_for(Duration::from_secs(25), fut)
    }

    fn block_on_for<T>(
        &self,
        timeout: Duration,
        fut: impl std::future::Future<Output = lount_core::Result<T>>,
    ) -> Result<T, Errno> {
        self.runtime
            .block_on(async {
                tokio::time::timeout(timeout, fut)
                    .await
                    .map_err(|_| CoreError::protocol(ErrorCode::Io, "远程访问超时"))?
            })
            .map_err(to_errno)
    }

    fn path_of(&self, ino: INodeNo) -> Result<String, Errno> {
        self.inodes
            .lock()
            .expect("inode mutex")
            .path(ino.0)
            .ok_or_else(|| Errno::from_i32(libc::ENOENT))
    }

    fn child_path(&self, parent: INodeNo, name: &OsStr) -> Result<String, Errno> {
        let name = name.to_str().ok_or_else(|| Errno::from_i32(libc::EINVAL))?;
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err(Errno::from_i32(libc::EINVAL));
        }
        let parent = self.path_of(parent)?;
        if parent.is_empty() {
            Ok(name.to_string())
        } else {
            Ok(format!("{parent}/{name}"))
        }
    }

    fn intern(&self, path: String) -> u64 {
        self.inodes.lock().expect("inode mutex").intern(path)
    }

    fn remember_handle(&self, remote_handle: u64, write: bool) -> FileHandle {
        let fh = self.next_fh.fetch_add(1, Ordering::Relaxed);
        self.handles.lock().expect("handle mutex").insert(
            fh,
            OpenFile {
                remote_handle,
                write,
            },
        );
        FileHandle(fh)
    }

    fn take_handle(&self, fh: FileHandle) -> Option<OpenFile> {
        self.handles.lock().expect("handle mutex").remove(&fh.0)
    }

    fn attr_for(&self, req: &Request, ino: u64, entry: &DirEntry) -> FileAttr {
        attr_from_entry(req, ino, entry)
    }
}

impl Filesystem for RemoteFs {
    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> std::io::Result<()> {
        // 让内核把 POSIX / flock 锁交给本文件系统，才能转发到共享端。
        let _ = config.add_capabilities(InitFlags::FUSE_POSIX_LOCKS | InitFlags::FUSE_FLOCK_LOCKS);
        Ok(())
    }

    fn lookup(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let path = match self.child_path(parent, name) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        match self.block_on(self.share.stat(&path)) {
            Ok(entry) => {
                let ino = self.intern(path);
                reply.entry(&TTL, &self.attr_for(req, ino, &entry), GENERATION);
            }
            Err(err) => reply.error(err),
        }
    }

    fn getattr(&self, req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        let path = match self.path_of(ino) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        match self.block_on(self.share.stat(&path)) {
            Ok(entry) => reply.attr(&TTL, &self.attr_for(req, ino.0, &entry)),
            Err(err) => reply.error(err),
        }
    }

    fn setattr(
        &self,
        req: &Request,
        ino: INodeNo,
        changes: SetAttr,
        _fh: Option<FileHandle>,
        _kill_suid_gid: bool,
        reply: ReplyAttr,
    ) {
        let path = match self.path_of(ino) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        if let Some(size) = changes.size {
            if let Err(err) = self.block_on(self.share.truncate(&path, size)) {
                reply.error(err);
                return;
            }
        }
        match self.block_on(self.share.stat(&path)) {
            Ok(entry) => reply.attr(&TTL, &self.attr_for(req, ino.0, &entry)),
            Err(err) => reply.error(err),
        }
    }

    fn mkdir(
        &self,
        req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _mode: fuser::Mode,
        _umask: fuser::Mode,
        _owner: fuser::Owner,
        _security_contexts: &[fuser::SecurityContext<'_>],
        reply: ReplyEntry,
    ) {
        let path = match self.child_path(parent, name) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        match self.block_on(self.share.mkdir(&path)) {
            Ok(()) => match self.block_on(self.share.stat(&path)) {
                Ok(entry) => {
                    let ino = self.intern(path);
                    reply.entry(&TTL, &self.attr_for(req, ino, &entry), GENERATION);
                }
                Err(err) => reply.error(err),
            },
            Err(err) => reply.error(err),
        }
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        self.remove_child(parent, name, reply, false);
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        self.remove_child(parent, name, reply, true);
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        flags: fuser::RenameFlags,
        _owner: Option<fuser::Owner>,
        reply: ReplyEmpty,
    ) {
        let from = match self.child_path(parent, name) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        let to = match self.child_path(newparent, newname) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        let noreplace = fuser::RenameFlags::from_name("RENAME_NOREPLACE")
            .map(|flag| flags.contains(flag))
            .unwrap_or(false);
        match self.block_on(self.share.rename(&from, &to, !noreplace)) {
            Ok(()) => {
                self.inodes
                    .lock()
                    .expect("inode mutex")
                    .rename_path(&from, &to);
                reply.ok();
            }
            Err(err) => reply.error(err),
        }
    }

    fn open(
        &self,
        _req: &Request,
        ino: INodeNo,
        flags: fuser::OpenFlags,
        _kill: bool,
        reply: ReplyOpen,
    ) {
        let path = match self.path_of(ino) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        let write = wants_write(flags);
        match self.block_on(self.share.open(&path, write)) {
            Ok(handle) => reply.opened(self.remember_handle(handle, write), FopenFlags::empty()),
            Err(err) => reply.error(err),
        }
    }

    fn opendir(&self, _req: &Request, _ino: INodeNo, _flags: fuser::OpenFlags, reply: ReplyOpen) {
        reply.opened(FileHandle(0), FopenFlags::empty());
    }

    fn read(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: fuser::OpenFlags,
        _lock_owner: Option<fuser::LockOwner>,
        reply: ReplyData,
    ) {
        let path = match self.path_of(ino) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        match self.block_on(self.share.read_at(&path, offset, size)) {
            Ok(data) => reply.data(&data),
            Err(err) => reply.error(err),
        }
    }

    fn write(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: fuser::WriteFlags,
        _flags: fuser::OpenFlags,
        _lock_owner: Option<fuser::LockOwner>,
        reply: ReplyWrite,
    ) {
        let path = match self.path_of(ino) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        match self.block_on(self.share.write_at(&path, offset, data)) {
            Ok(written) => reply.written(written),
            Err(err) => reply.error(err),
        }
    }

    fn create(
        &self,
        req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _mode: fuser::Mode,
        _umask: fuser::Mode,
        _flags: fuser::OpenFlags,
        _kill_suid_gid: bool,
        _owner: fuser::Owner,
        _security_contexts: &[fuser::SecurityContext<'_>],
        reply: ReplyCreate,
    ) {
        let path = match self.child_path(parent, name) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        match self.block_on(self.share.create_file(&path)) {
            Ok(()) => match self.block_on(self.share.open(&path, true)) {
                Ok(handle) => match self.block_on(self.share.stat(&path)) {
                    Ok(entry) => {
                        let ino = self.intern(path);
                        reply.created(
                            &TTL,
                            &self.attr_for(req, ino, &entry),
                            GENERATION,
                            self.remember_handle(handle, true),
                            FopenFlags::empty(),
                        );
                    }
                    Err(err) => {
                        let _ = self.block_on(self.share.close(handle, true));
                        reply.error(err);
                    }
                },
                Err(err) => reply.error(err),
            },
            Err(err) => reply.error(err),
        }
    }

    fn readdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let path = match self.path_of(ino) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        let entries = match self.block_on(self.share.list(&path)) {
            Ok(entries) => entries,
            Err(err) => {
                reply.error(err);
                return;
            }
        };

        let mut listing = vec![
            (ino.0, FileType::Directory, ".".to_string()),
            (ino.0, FileType::Directory, "..".to_string()),
        ];
        for entry in entries {
            let child = if path.is_empty() {
                entry.name.clone()
            } else {
                format!("{path}/{}", entry.name)
            };
            let child_ino = self.intern(child);
            let kind = if entry.is_dir {
                FileType::Directory
            } else {
                FileType::RegularFile
            };
            listing.push((child_ino, kind, entry.name));
        }

        for (index, (child_ino, kind, name)) in
            listing.into_iter().enumerate().skip(offset as usize)
        {
            let next = (index + 1) as u64;
            if reply.add(INodeNo(child_ino), next, kind, name) {
                break;
            }
        }
        reply.ok();
    }

    fn flush(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        lock_owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        // POSIX 锁属于进程，任意一次 close 都要丢掉该主人在这个文件上的锁。
        if let Ok(path) = self.path_of(ino) {
            let _ = self.block_on(self.share.unlock_range(
                &path,
                lock_owner.0,
                0,
                WHOLE_FILE_END,
                false,
            ));
            // POSIX close 语义：把该句柄路径的写回缓冲落盘。
            let _ = self.block_on(self.share.flush(&path));
        }
        reply.ok();
    }

    fn release(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        _flags: fuser::OpenFlags,
        lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        if let Some(opened) = self.take_handle(fh) {
            let _ = self.block_on(self.share.close(opened.remote_handle, opened.write));
        }
        // flock 锁属于打开文件描述，最后一次关闭时由内核带上 lock_owner。
        if let (Ok(path), Some(owner)) = (self.path_of(ino), lock_owner) {
            let _ = self.block_on(
                self.share
                    .unlock_range(&path, owner.0, 0, WHOLE_FILE_END, true),
            );
        }
        reply.ok();
    }

    fn releasedir(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _flags: fuser::OpenFlags,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn fsync(
        &self,
        _req: &Request,
        _ino: INodeNo,
        _fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        reply.ok();
    }

    fn access(&self, _req: &Request, ino: INodeNo, _mask: fuser::AccessFlags, reply: ReplyEmpty) {
        match self.path_of(ino) {
            Ok(_) => reply.ok(),
            Err(err) => reply.error(err),
        }
    }

    fn statfs(&self, _req: &Request, _ino: INodeNo, reply: ReplyStatfs) {
        match self.block_on(self.share.stat_fs()) {
            Ok(volume) => {
                let bsize = u64::from(volume.block_size.max(512));
                reply.statfs(
                    volume.total_bytes / bsize,
                    volume.free_bytes / bsize,
                    volume.available_bytes / bsize,
                    1_000_000,
                    500_000,
                    bsize as u32,
                    255,
                    bsize as u32,
                );
            }
            Err(err) => reply.error(err),
        }
    }

    fn getlk(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        lock_owner: LockOwner,
        start: u64,
        end: u64,
        lock_type: LockType,
        reply: ReplyLock,
    ) {
        let path = match self.path_of(ino) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        let exclusive = matches!(lock_type, LockType::Write);
        match self.block_on(
            self.share
                .test_lock(&path, lock_owner.0, start, end, exclusive, false),
        ) {
            Ok(Some(conflict)) => reply.locked(
                conflict.start,
                conflict.end,
                if conflict.exclusive {
                    LockType::Write
                } else {
                    LockType::Read
                },
                conflict.pid,
            ),
            Ok(None) => reply.locked(start, end, LockType::Unlock, 0),
            Err(err) => reply.error(err),
        }
    }

    fn setlk(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        lock_owner: LockOwner,
        start: u64,
        end: u64,
        lock_type: LockType,
        pid: u32,
        sleep: bool,
        reply: ReplyEmpty,
    ) {
        self.apply_lock(
            ino, lock_owner, start, end, lock_type, pid, sleep, false, reply,
        );
    }

    fn flock(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        lock_owner: LockOwner,
        lock_type: LockType,
        pid: u32,
        sleep: bool,
        reply: ReplyEmpty,
    ) {
        self.apply_lock(
            ino,
            lock_owner,
            0,
            WHOLE_FILE_END,
            lock_type,
            pid,
            sleep,
            true,
            reply,
        );
    }
}

impl RemoteFs {
    fn remove_child(&self, parent: INodeNo, name: &OsStr, reply: ReplyEmpty, expect_dir: bool) {
        let path = match self.child_path(parent, name) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        match self.block_on(self.share.stat(&path)) {
            Ok(entry) if expect_dir && !entry.is_dir => {
                reply.error(Errno::from_i32(libc::ENOTDIR));
                return;
            }
            Ok(entry) if !expect_dir && entry.is_dir => {
                reply.error(Errno::from_i32(libc::EISDIR));
                return;
            }
            Ok(_) => {}
            Err(err) => {
                reply.error(err);
                return;
            }
        }
        match self.block_on(self.share.unlink(&path)) {
            Ok(()) => {
                self.inodes.lock().expect("inode mutex").forget_path(&path);
                reply.ok();
            }
            Err(err) => reply.error(err),
        }
    }

    fn apply_lock(
        &self,
        ino: INodeNo,
        lock_owner: LockOwner,
        start: u64,
        end: u64,
        lock_type: LockType,
        pid: u32,
        sleep: bool,
        flock: bool,
        reply: ReplyEmpty,
    ) {
        let path = match self.path_of(ino) {
            Ok(path) => path,
            Err(err) => {
                reply.error(err);
                return;
            }
        };
        let timeout = if sleep {
            LOCK_WAIT_TIMEOUT
        } else {
            Duration::from_secs(15)
        };
        let result = match lock_type {
            LockType::Unlock => self.block_on_for(
                timeout,
                self.share
                    .unlock_range(&path, lock_owner.0, start, end, flock),
            ),
            LockType::Read | LockType::Write => self.block_on_for(
                timeout,
                self.share.lock_range(
                    &path,
                    lock_owner.0,
                    start,
                    end,
                    matches!(lock_type, LockType::Write),
                    sleep,
                    pid,
                    flock,
                ),
            ),
        };
        match result {
            Ok(()) => reply.ok(),
            Err(err) => reply.error(err),
        }
    }
}

fn attr_from_entry(req: &Request, ino: u64, entry: &DirEntry) -> FileAttr {
    let time = UNIX_EPOCH + Duration::from_millis(entry.modified_unix_ms);
    let kind = if entry.is_dir {
        FileType::Directory
    } else {
        FileType::RegularFile
    };
    FileAttr {
        ino: INodeNo(ino),
        size: entry.size,
        blocks: entry.size.div_ceil(512),
        atime: time,
        mtime: time,
        ctime: time,
        crtime: time,
        kind,
        perm: if entry.is_dir { 0o755 } else { 0o644 },
        nlink: if entry.is_dir { 2 } else { 1 },
        uid: req.uid().unwrap_or(0),
        gid: req.gid().unwrap_or(0),
        rdev: 0,
        blksize: 4096,
        flags: 0,
    }
}

fn to_errno(err: CoreError) -> Errno {
    Errno::from_i32(match err.code() {
        ErrorCode::NotFound => libc::ENOENT,
        ErrorCode::NotEmpty => libc::ENOTEMPTY,
        ErrorCode::AlreadyExists => libc::EEXIST,
        ErrorCode::IsADirectory => libc::EISDIR,
        ErrorCode::NotADirectory => libc::ENOTDIR,
        ErrorCode::Unauthorized | ErrorCode::ReadOnly => libc::EACCES,
        ErrorCode::InvalidPath | ErrorCode::InvalidRequest => libc::EINVAL,
        ErrorCode::Locked => libc::EBUSY,
        ErrorCode::Conflict => libc::ESTALE,
        ErrorCode::WouldBlock => libc::EAGAIN,
        ErrorCode::UnsupportedVersion | ErrorCode::Io => libc::EIO,
    })
}

fn wants_write(flags: fuser::OpenFlags) -> bool {
    !matches!(flags.acc_mode(), fuser::OpenAccMode::O_RDONLY)
}
