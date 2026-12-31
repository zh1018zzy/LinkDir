//! Windows WinFsp 文件系统实现。
//!
//! WinFsp 会在任意线程回调，因此文件上下文只能通过共享引用访问。
//! 路径等可变状态放在 Mutex 里；真正的远程 IO 通过 Tokio Handle 阻塞等待。
//!
//! 当前 `winfsp` Rust 绑定没有暴露 Lock / Unlock 回调，Windows `LockFile`
//! 仍由 WinFsp 在本机处理，不会转发到共享端。跨设备范围锁走协议接口，
//! Linux / macOS 挂载通过 FUSE 接入。

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use lount_core::{CoreError, RemoteShare};
use lount_proto::{DirEntry, ErrorCode};
use tokio::runtime::{Handle, Runtime};
use winfsp::filesystem::{
    DirBuffer, DirInfo, DirMarker, FileInfo, FileSecurity, FileSystemContext, OpenFileInfo,
    VolumeInfo, WideNameInfo,
};
use winfsp::host::{FileSystemHost, VolumeParams};
use winfsp::{FspError, FspInit, U16CStr};

use crate::MountError;

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
const FILE_DIRECTORY_FILE: u32 = 0x0000_0001;
const FSP_CLEANUP_DELETE: u32 = 0x0000_0001;

const STATUS_OBJECT_NAME_NOT_FOUND: i32 = 0xC000_0034u32 as i32;
const STATUS_DIRECTORY_NOT_EMPTY: i32 = 0xC000_0101u32 as i32;
const STATUS_UNEXPECTED_IO_ERROR: i32 = 0xC000_00E9u32 as i32;
const STATUS_OBJECT_NAME_COLLISION: i32 = 0xC000_0035u32 as i32;
const STATUS_FILE_IS_A_DIRECTORY: i32 = 0xC000_00BAu32 as i32;
const STATUS_NOT_A_DIRECTORY: i32 = 0xC000_0103u32 as i32;
const STATUS_ACCESS_DENIED: i32 = 0xC000_0022u32 as i32;
const STATUS_INVALID_PARAMETER: i32 = 0xC000_000Du32 as i32;
const STATUS_SHARING_VIOLATION: i32 = 0xC000_0043u32 as i32;
const STATUS_LOCK_NOT_GRANTED: i32 = 0xC000_0054u32 as i32;
const FILE_WRITE_DATA: u32 = 0x0000_0002;
const FILE_APPEND_DATA: u32 = 0x0000_0004;
const FILE_WRITE_EA: u32 = 0x0000_0010;
const FILE_WRITE_ATTRIBUTES: u32 = 0x0000_0100;
const DELETE: u32 = 0x0001_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;

/// 已挂上的 Windows 盘符。
pub struct WindowsMount {
    host: FileSystemHost<MountFs>,
    _init: FspInit,
}

impl Drop for WindowsMount {
    fn drop(&mut self) {
        self.host.stop();
        self.host.unmount();
    }
}

/// WinFsp 回调跑在驱动线程上，不能占用界面或 CLI 的 Tokio 工作线程。
/// 单独准备一套运行时，避免 `block_on` 把桌面端卡死。
fn fs_runtime_handle() -> Handle {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(4)
                .enable_all()
                .thread_name("lount-winfsp")
                .build()
                .expect("无法启动挂载运行时")
        })
        .handle()
        .clone()
}

#[link(name = "kernel32")]
extern "system" {
    fn SetDllDirectoryW(lp_path_name: *const u16) -> i32;
}

/// 安装后系统 PATH 通常不包含 WinFsp。延迟加载发生在首次挂载，必须先告诉加载器去官方 bin 目录找 DLL。
pub fn prepare_winfsp_dll_path() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let Some(bin) = find_winfsp_bin() else {
            return;
        };
        let wide: Vec<u16> = bin
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SetDllDirectory 会把该目录加入后续 LoadLibrary 的搜索路径。
        unsafe {
            SetDllDirectoryW(wide.as_ptr());
        }
        let current = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = std::env::split_paths(&current).collect::<Vec<_>>();
        if paths.iter().any(|path| path == &bin) {
            return;
        }
        paths.insert(0, bin);
        if let Ok(joined) = std::env::join_paths(paths) {
            std::env::set_var("PATH", joined);
        }
    });
}

fn find_winfsp_bin() -> Option<PathBuf> {
    [
        PathBuf::from(r"C:\Program Files (x86)\WinFsp\bin"),
        PathBuf::from(r"C:\Program Files\WinFsp\bin"),
    ]
    .into_iter()
    .find(|path| path.is_dir())
}

/// 启动 WinFsp 并挂载到指定盘符。
pub fn mount_windows(
    share: Arc<RemoteShare>,
    mountpoint: &str,
) -> Result<WindowsMount, MountError> {
    prepare_winfsp_dll_path();
    let init = winfsp::winfsp_init()
        .map_err(|err| MountError::Message(format!("winfsp_init_failed:{err}")))?;

    let mut params = VolumeParams::new();
    params
        .sector_size(512)
        .sectors_per_allocation_unit(8)
        .max_component_length(255)
        .file_info_timeout(1000)
        .case_sensitive_search(false)
        .case_preserved_names(true)
        .unicode_on_disk(true)
        .persistent_acls(false)
        .read_only_volume(!share.writable)
        .filesystem_name("Lount");

    let context = MountFs {
        share,
        runtime: fs_runtime_handle(),
    };
    let mut host: FileSystemHost<MountFs> = FileSystemHost::new(params, context)
        .map_err(|err| MountError::Message(format!("fs_create_failed:{err}")))?;
    host.mount(mountpoint.to_string())
        .map_err(|err| MountError::Message(format!("drive_mount_failed:{mountpoint}: {err}")))?;
    host.start()
        .map_err(|err| MountError::Message(format!("mount_service_failed:{err}")))?;
    Ok(WindowsMount { host, _init: init })
}

struct MountFs {
    share: Arc<RemoteShare>,
    runtime: Handle,
}

/// 每个打开句柄一份上下文。路径在重命名后会更新。
pub struct MountFile {
    path: Mutex<String>,
    /// 打开/刷新时看到的元数据。写回调用本地推算的 size 回报 WinFsp，
    /// 避免每次 64 KiB 写都额外发一次 stat。
    info: Mutex<DirEntry>,
    is_dir: bool,
    write: bool,
    handle: Option<u64>,
    dir_buffer: DirBuffer,
}

impl MountFile {
    fn new(path: String, entry: DirEntry, write: bool, handle: Option<u64>) -> Self {
        let is_dir = entry.is_dir;
        Self {
            path: Mutex::new(path),
            info: Mutex::new(entry),
            is_dir,
            write,
            handle,
            dir_buffer: DirBuffer::new(),
        }
    }

    fn path(&self) -> String {
        self.path.lock().expect("path mutex").clone()
    }
}

impl MountFs {
    fn block_on<T>(
        &self,
        fut: impl std::future::Future<Output = lount_core::Result<T>>,
    ) -> winfsp::Result<T> {
        // 远程 IO 必须有上限，避免回调永不返回，把资源管理器乃至整机拖死。
        self.runtime
            .block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(25), fut)
                    .await
                    .map_err(|_| {
                        lount_core::CoreError::protocol(
                            lount_proto::ErrorCode::Io,
                            "远程访问超时",
                        )
                    })?
            })
            .map_err(to_fsp)
    }

    fn fill_from_entry(info: &mut FileInfo, entry: &DirEntry) {
        info.file_attributes = if entry.is_dir {
            FILE_ATTRIBUTE_DIRECTORY
        } else {
            FILE_ATTRIBUTE_NORMAL
        };
        info.reparse_tag = 0;
        info.file_size = entry.size;
        info.allocation_size = entry.size.div_ceil(4096) * 4096;
        let ts = unix_ms_to_filetime(entry.modified_unix_ms);
        info.creation_time = ts;
        info.last_access_time = ts;
        info.last_write_time = ts;
        info.change_time = ts;
        info.index_number = 0;
        info.hard_links = 0;
        info.ea_size = 0;
    }
}

impl FileSystemContext for MountFs {
    type FileContext = MountFile;

    fn get_security_by_name(
        &self,
        file_name: &U16CStr,
        _security_descriptor: Option<&mut [std::ffi::c_void]>,
        _resolver: impl FnOnce(&U16CStr) -> Option<FileSecurity>,
    ) -> winfsp::Result<FileSecurity> {
        let path = win_path_to_rel(file_name);
        let entry = self.block_on(self.share.stat(&path))?;
        Ok(FileSecurity {
            reparse: false,
            sz_security_descriptor: 0,
            attributes: if entry.is_dir {
                FILE_ATTRIBUTE_DIRECTORY
            } else {
                FILE_ATTRIBUTE_NORMAL
            },
        })
    }

    fn open(
        &self,
        file_name: &U16CStr,
        create_options: u32,
        granted_access: u32,
        file_info: &mut OpenFileInfo,
    ) -> winfsp::Result<Self::FileContext> {
        let path = win_path_to_rel(file_name);
        let entry = self.block_on(self.share.stat(&path))?;
        if create_options & FILE_DIRECTORY_FILE != 0 && !entry.is_dir {
            return Err(FspError::NTSTATUS(STATUS_NOT_A_DIRECTORY));
        }
        let write = self.share.writable && !entry.is_dir && wants_write(granted_access);
        let handle = if entry.is_dir {
            None
        } else {
            Some(self.block_on(self.share.open(&path, write))?)
        };
        Self::fill_from_entry(file_info.as_mut(), &entry);
        Ok(MountFile::new(path, entry, write, handle))
    }

    fn close(&self, context: Self::FileContext) {
        if let Some(handle) = context.handle {
            let _ = self.block_on(self.share.close(handle, context.write));
        }
    }

    fn create(
        &self,
        file_name: &U16CStr,
        create_options: u32,
        _granted_access: u32,
        _file_attributes: u32,
        _security_descriptor: Option<&[std::ffi::c_void]>,
        allocation_size: u64,
        _extra_buffer: Option<&[u8]>,
        _extra_buffer_is_reparse_point: bool,
        file_info: &mut OpenFileInfo,
    ) -> winfsp::Result<Self::FileContext> {
        let path = win_path_to_rel(file_name);
        let is_dir = create_options & FILE_DIRECTORY_FILE != 0;
        if is_dir {
            self.block_on(self.share.mkdir(&path))?;
        } else {
            self.block_on(self.share.create_file(&path))?;
        }
        let handle = if is_dir {
            None
        } else {
            Some(self.block_on(self.share.open(&path, true))?)
        };
        if !is_dir && allocation_size > 0 {
            if let Err(err) = self.block_on(self.share.truncate(&path, allocation_size)) {
                if let Some(handle) = handle {
                    let _ = self.block_on(self.share.close(handle, true));
                }
                return Err(err);
            }
        }
        let entry = match self.block_on(self.share.stat(&path)) {
            Ok(entry) => entry,
            Err(err) => {
                if let Some(handle) = handle {
                    let _ = self.block_on(self.share.close(handle, true));
                }
                return Err(err);
            }
        };
        Self::fill_from_entry(file_info.as_mut(), &entry);
        Ok(MountFile::new(path, entry, !is_dir, handle))
    }

    fn get_file_info(
        &self,
        context: &Self::FileContext,
        file_info: &mut FileInfo,
    ) -> winfsp::Result<()> {
        let entry = self.block_on(self.share.stat(&context.path()))?;
        *context.info.lock().expect("info mutex") = entry.clone();
        Self::fill_from_entry(file_info, &entry);
        Ok(())
    }

    fn read(
        &self,
        context: &Self::FileContext,
        buffer: &mut [u8],
        offset: u64,
    ) -> winfsp::Result<u32> {
        if context.is_dir {
            return Err(FspError::NTSTATUS(STATUS_FILE_IS_A_DIRECTORY));
        }
        let data = self.block_on(self.share.read_at(
            &context.path(),
            offset,
            buffer.len() as u32,
        ))?;
        let n = data.len().min(buffer.len());
        buffer[..n].copy_from_slice(&data[..n]);
        Ok(n as u32)
    }

    fn write(
        &self,
        context: &Self::FileContext,
        buffer: &[u8],
        offset: u64,
        write_to_eof: bool,
        constrained_io: bool,
        file_info: &mut FileInfo,
    ) -> winfsp::Result<u32> {
        if context.is_dir {
            return Err(FspError::NTSTATUS(STATUS_FILE_IS_A_DIRECTORY));
        }
        let path = context.path();
        let mut entry = context.info.lock().expect("info mutex").clone();
        let offset = if write_to_eof { entry.size } else { offset };
        let mut data = buffer;
        if constrained_io {
            if offset >= entry.size {
                Self::fill_from_entry(file_info, &entry);
                return Ok(0);
            }
            let max = (entry.size - offset) as usize;
            if data.len() > max {
                data = &data[..max];
            }
        }
        if !constrained_io && offset > entry.size {
            // 空洞写入前先把文件伸到 offset，中间填 0。
            self.block_on(self.share.truncate(&path, offset))?;
        }
        let written = if data.is_empty() {
            0
        } else {
            self.block_on(self.share.write_at(&path, offset, data))?
        };
        // 写回缓冲可能尚未落盘，用本地推算的 size 回报 WinFsp，省掉尾部 stat。
        entry.size = entry.size.max(offset.saturating_add(written as u64));
        *context.info.lock().expect("info mutex") = entry.clone();
        Self::fill_from_entry(file_info, &entry);
        Ok(written)
    }

    fn overwrite(
        &self,
        context: &Self::FileContext,
        _file_attributes: u32,
        _replace_file_attributes: bool,
        allocation_size: u64,
        _extra_buffer: Option<&[u8]>,
        file_info: &mut FileInfo,
    ) -> winfsp::Result<()> {
        let path = context.path();
        self.block_on(self.share.truncate(&path, 0))?;
        if allocation_size > 0 {
            self.block_on(self.share.truncate(&path, allocation_size))?;
        }
        let entry = self.block_on(self.share.stat(&path))?;
        *context.info.lock().expect("info mutex") = entry.clone();
        Self::fill_from_entry(file_info, &entry);
        Ok(())
    }

    fn set_file_size(
        &self,
        context: &Self::FileContext,
        new_size: u64,
        set_allocation_size: bool,
        file_info: &mut FileInfo,
    ) -> winfsp::Result<()> {
        if set_allocation_size {
            let entry = self.block_on(self.share.stat(&context.path()))?;
            *context.info.lock().expect("info mutex") = entry.clone();
            Self::fill_from_entry(file_info, &entry);
            return Ok(());
        }
        let path = context.path();
        self.block_on(self.share.truncate(&path, new_size))?;
        let entry = self.block_on(self.share.stat(&path))?;
        *context.info.lock().expect("info mutex") = entry.clone();
        Self::fill_from_entry(file_info, &entry);
        Ok(())
    }

    fn read_directory(
        &self,
        context: &Self::FileContext,
        _pattern: Option<&U16CStr>,
        marker: DirMarker,
        buffer: &mut [u8],
    ) -> winfsp::Result<u32> {
        if let Ok(lock) = context.dir_buffer.acquire(marker.is_none(), None) {
            let entries = self.block_on(self.share.list(&context.path()))?;
            for entry in entries {
                let mut info: DirInfo<255> = DirInfo::new();
                info.set_name(&entry.name)
                    .map_err(|_| FspError::NTSTATUS(STATUS_UNEXPECTED_IO_ERROR))?;
                Self::fill_from_entry(info.file_info_mut(), &entry);
                lock.write(&mut info)?;
            }
        }
        Ok(context.dir_buffer.read(marker, buffer))
    }

    fn rename(
        &self,
        context: &Self::FileContext,
        _file_name: &U16CStr,
        new_file_name: &U16CStr,
        replace_if_exists: bool,
    ) -> winfsp::Result<()> {
        let from = context.path();
        let to = win_path_to_rel(new_file_name);
        self.block_on(self.share.rename(&from, &to, replace_if_exists))?;
        *context.path.lock().expect("path mutex") = to;
        Ok(())
    }

    fn set_delete(
        &self,
        _context: &Self::FileContext,
        _file_name: &U16CStr,
        _delete_file: bool,
    ) -> winfsp::Result<()> {
        Ok(())
    }

    fn cleanup(&self, context: &Self::FileContext, _file_name: Option<&U16CStr>, flags: u32) {
        if flags & FSP_CLEANUP_DELETE == 0 {
            return;
        }
        let path = context.path();
        if path.is_empty() {
            return;
        }
        let _ = self.runtime.block_on(self.share.unlink(&path));
    }

    fn flush(
        &self,
        context: Option<&Self::FileContext>,
        file_info: &mut FileInfo,
    ) -> winfsp::Result<()> {
        if let Some(context) = context {
            // FlushFileBuffers / CloseHandle 把写回缓冲强制落盘，再回读真实元数据。
            self.block_on(self.share.flush(&context.path()))?;
            let entry = self.block_on(self.share.stat(&context.path()))?;
            *context.info.lock().expect("info mutex") = entry.clone();
            Self::fill_from_entry(file_info, &entry);
        }
        Ok(())
    }

    fn get_volume_info(&self, out_volume_info: &mut VolumeInfo) -> winfsp::Result<()> {
        let volume = self.block_on(self.share.stat_fs())?;
        out_volume_info.total_size = volume.total_bytes;
        out_volume_info.free_size = volume.available_bytes;
        out_volume_info.set_volume_label(&self.share.share_name);
        Ok(())
    }

    fn set_basic_info(
        &self,
        context: &Self::FileContext,
        _file_attributes: u32,
        _creation_time: u64,
        _last_access_time: u64,
        _last_write_time: u64,
        _last_change_time: u64,
        file_info: &mut FileInfo,
    ) -> winfsp::Result<()> {
        let entry = self.block_on(self.share.stat(&context.path()))?;
        *context.info.lock().expect("info mutex") = entry.clone();
        Self::fill_from_entry(file_info, &entry);
        Ok(())
    }
}

fn win_path_to_rel(file_name: &U16CStr) -> String {
    file_name
        .to_string_lossy()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string()
}

fn unix_ms_to_filetime(unix_ms: u64) -> u64 {
    const EPOCH_DIFF_MS: u64 = 11_644_473_600_000;
    unix_ms.saturating_add(EPOCH_DIFF_MS).saturating_mul(10_000)
}

fn to_fsp(err: CoreError) -> FspError {
    FspError::NTSTATUS(match err.code() {
        ErrorCode::NotFound => STATUS_OBJECT_NAME_NOT_FOUND,
        ErrorCode::NotEmpty => STATUS_DIRECTORY_NOT_EMPTY,
        ErrorCode::AlreadyExists => STATUS_OBJECT_NAME_COLLISION,
        ErrorCode::IsADirectory => STATUS_FILE_IS_A_DIRECTORY,
        ErrorCode::NotADirectory => STATUS_NOT_A_DIRECTORY,
        ErrorCode::Unauthorized | ErrorCode::ReadOnly => STATUS_ACCESS_DENIED,
        ErrorCode::InvalidPath | ErrorCode::InvalidRequest => STATUS_INVALID_PARAMETER,
        ErrorCode::Locked | ErrorCode::Conflict => STATUS_SHARING_VIOLATION,
        ErrorCode::WouldBlock => STATUS_LOCK_NOT_GRANTED,
        ErrorCode::UnsupportedVersion | ErrorCode::Io => STATUS_UNEXPECTED_IO_ERROR,
    })
}

fn wants_write(granted_access: u32) -> bool {
    granted_access
        & (FILE_WRITE_DATA
            | FILE_APPEND_DATA
            | FILE_WRITE_EA
            | FILE_WRITE_ATTRIBUTES
            | DELETE
            | GENERIC_WRITE)
        != 0
}
