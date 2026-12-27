//! SYSTEM-owned runtime snapshots. User files are opened under impersonation;
//! the privileged core never uses a user-writable working directory or loader path.
use super::{
    Request,
    security::{self, Handle, wide},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::File,
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    os::windows::io::FromRawHandle,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation},
    Security::{
        ImpersonateLoggedOnUser, RevertToSelf, TOKEN_DUPLICATE, TOKEN_IMPERSONATE, TOKEN_QUERY,
    },
    Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject,
        },
        Pipes::{CreatePipe, ImpersonateNamedPipeClient},
        SystemInformation::GetWindowsDirectoryW,
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
            GetCurrentThread, GetExitCodeProcess, OpenThreadToken, PROCESS_INFORMATION,
            ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess,
            WaitForSingleObject,
        },
    },
};

const FILE_LIMIT: u64 = 128 * 1024 * 1024;
const TOTAL_LIMIT: u64 = 512 * 1024 * 1024;
pub struct Impersonation;
impl Impersonation {
    pub fn pipe(pipe: HANDLE) -> Result<Self> {
        ensure!(
            unsafe { ImpersonateNamedPipeClient(pipe) } != 0,
            "无法确认调用用户的文件权限"
        );
        Ok(Self)
    }
    pub fn token(token: &Handle) -> Result<Self> {
        ensure!(
            unsafe { ImpersonateLoggedOnUser(token.raw()) } != 0,
            "无法恢复用户缓存权限"
        );
        Ok(Self)
    }
}
impl Drop for Impersonation {
    fn drop(&mut self) {
        unsafe {
            RevertToSelf();
        }
    }
}

pub struct Snapshot {
    pub directory: tempfile::TempDir,
    original: PathBuf,
    token: Handle,
}

fn host_geo_state(relative: &Path) -> bool {
    let Some(name) = relative
        .components()
        .next()
        .and_then(|name| name.as_os_str().to_str())
    else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    name == "geo-transaction.json"
        || [".geo-backup-", ".geo-download-", ".geo-recovery-"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

fn collect(
    root: &Path,
    relative: &Path,
    files: &mut Vec<(PathBuf, File, u64)>,
    total: &mut u64,
    visited: &mut usize,
) -> Result<()> {
    ensure!(relative.components().count() <= 16, "内核运行目录嵌套过深");
    for entry in std::fs::read_dir(root.join(relative))? {
        *visited += 1;
        ensure!(*visited <= 4096, "内核运行目录项目过多");
        let entry = entry?;
        let child = relative.join(entry.file_name());
        if child.starts_with("temp") || host_geo_state(&child) {
            continue;
        }
        let metadata = std::fs::symlink_metadata(entry.path())?;
        ensure!(
            metadata.file_attributes() & 0x400 == 0,
            "内核运行目录不能包含链接"
        );
        if metadata.is_dir() {
            collect(root, &child, files, total, visited)?;
            continue;
        }
        ensure!(
            metadata.is_file() && metadata.len() <= FILE_LIMIT && files.len() < 4096,
            "内核运行数据超出限制"
        );
        let extension = child
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        ensure!(
            !matches!(
                extension.as_str(),
                "exe" | "dll" | "com" | "bat" | "cmd" | "ps1" | "vbs" | "lnk"
            ),
            "运行目录中不能放置可执行程序"
        );
        let file = File::open(entry.path())?;
        let size = file.metadata()?.len();
        *total = total.checked_add(size).context("内核文件大小无效")?;
        ensure!(*total <= TOTAL_LIMIT, "内核运行数据超过 512 MiB");
        files.push((child, file, size));
    }
    Ok(())
}

pub fn snapshot(pipe: HANDLE, request: &Request) -> Result<Snapshot> {
    let root = security::installed_directory()?.join("runtime");
    std::fs::create_dir_all(&root)?;
    security::protect(&root, false)?;
    let directory = tempfile::Builder::new().prefix("core-").tempdir_in(&root)?;
    let impersonation = Impersonation::pipe(pipe)?;
    let mut token = std::ptr::null_mut();
    ensure!(
        unsafe {
            OpenThreadToken(
                GetCurrentThread(),
                TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE,
                1,
                &mut token,
            )
        } != 0,
        "无法保留用户文件权限"
    );
    let token = Handle::new(token)?;
    let original = request.directory.canonicalize()?;
    ensure!(
        original.is_dir() && request.config.canonicalize()? == original.join("config.yaml"),
        "内核配置路径无效"
    );
    let mut files = Vec::new();
    collect(&original, Path::new(""), &mut files, &mut 0, &mut 0)?;
    drop(impersonation);
    // Geo databases dominate the snapshot (~37 MiB). Copying files in
    // parallel keeps antivirus/disk latency from serializing every TUN
    // entry; contents and limits are unchanged.
    let root = directory.path().to_path_buf();
    let mut queue = files.into_iter();
    std::thread::scope(|scope| -> Result<()> {
        let mut workers = Vec::new();
        loop {
            let batch: Vec<_> = queue.by_ref().take(4).collect();
            if batch.is_empty() {
                break;
            }
            for (relative, source, size) in batch {
                let root = &root;
                workers.push(scope.spawn(move || -> Result<()> {
                    let destination = root.join(&relative);
                    std::fs::create_dir_all(
                        destination.parent().context("运行文件路径无效")?,
                    )?;
                    let mut destination = File::create(destination)?;
                    let count = std::io::copy(&mut source.take(size + 1), &mut destination)?;
                    ensure!(count == size, "复制时内核数据发生变化，请重试");
                    Ok(())
                }));
            }
            for worker in workers.drain(..) {
                worker.join().map_err(|_| anyhow::anyhow!("复制 TUN 快照失败"))??;
            }
        }
        Ok(())
    })?;
    let config_file = directory.path().join("config.yaml");
    ensure!(
        std::fs::metadata(&config_file)?.len() <= 32 * 1024 * 1024,
        "内核配置过大"
    );
    let bytes = std::fs::read(config_file)?;
    ensure!(bytes.len() <= 32 * 1024 * 1024, "内核配置过大");
    let mut config: yaml_serde::Mapping = yaml_serde::from_slice(&bytes)?;
    clash_client_core::config::ingress::privileged(&mut config)?;
    clash_client_core::config::ingress::provider_paths(&mut config, &original)?;
    std::fs::write(
        directory.path().join("config.yaml"),
        yaml_serde::to_string(&config)?,
    )?;
    std::fs::create_dir(directory.path().join("temp"))?;
    Ok(Snapshot {
        directory,
        original,
        token,
    })
}

/// Remove a snapshot directory, retrying briefly: antivirus scans and a
/// just-killed core can hold files open for a moment after TUN stops.
fn remove_dir_all_retry(path: &Path, attempts: u32) -> std::io::Result<()> {
    let mut delay = std::time::Duration::from_millis(100);
    let mut last = None;
    for attempt in 0..attempts.max(1) {
        match std::fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => last = Some(error),
        }
        if attempt + 1 < attempts {
            std::thread::sleep(delay);
            delay *= 2;
        }
    }
    Err(last.expect("at least one attempt"))
}

/// Snapshot directories are `core-<random suffix>` from `tempfile`.
fn is_snapshot_name(name: &str) -> bool {
    name.strip_prefix("core-").is_some_and(|suffix| {
        !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// Delete stale `core-*` snapshots under `root`. The caller must hold the
/// service core mutex (see `lease`), so no snapshot here can be active:
/// the previous lease has ended and its core is stopped. Failures are
/// recorded and left for the next sweep instead of failing the lease.
fn sweep_stale_snapshots_in(root: &Path) {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            eprintln!("无法枚举 TUN 快照目录 {}：{error}", root.display());
            return;
        }
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_str().is_some_and(is_snapshot_name) {
            continue;
        }
        let path = entry.path();
        // Never follow links: only plain directories are snapshots.
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
            continue;
        }
        if let Err(error) = remove_dir_all_retry(&path, 3) {
            eprintln!("清理旧 TUN 快照 {} 失败：{error}", path.display());
        }
    }
}

pub fn sweep_stale_snapshots() {
    match security::installed_directory() {
        Ok(root) => sweep_stale_snapshots_in(&root.join("runtime")),
        Err(error) => eprintln!("无法定位 TUN 快照目录：{error:#}"),
    }
}

impl Snapshot {
    /// Explicitly delete the snapshot with retries instead of relying on
    /// `TempDir` drop, which silently ignores removal failures.
    pub fn close(self) {
        let path = self.directory.path().to_path_buf();
        if let Err(error) = self.directory.close()
            && let Err(retry) = remove_dir_all_retry(&path, 4)
        {
            eprintln!(
                "删除 TUN 快照 {} 失败：{error}；重试后仍失败：{retry}",
                path.display()
            );
        }
    }

    pub fn save_cache(&self) -> Result<()> {
        // Geo/config sources remain owned by the GUI. Mutable provider caches
        // and node selections must survive the transition back to a user core.
        let files = cache_files(self.directory.path())?;
        let _impersonation = Impersonation::token(&self.token)?;
        restore_cache(&self.original, files)
    }
}

fn cache_files(directory: &Path) -> Result<Vec<(PathBuf, File, u64)>> {
    let mut files = Vec::new();
    collect(directory, Path::new(""), &mut files, &mut 0, &mut 0)?;
    files.retain(|(path, _, _)| {
        path.components().count() > 1
            || !matches!(
                path.to_str().map(str::to_ascii_lowercase).as_deref(),
                Some(
                    "config.yaml"
                        | "candidate.yaml"
                        | "geoip.dat"
                        | "geosite.dat"
                        | "country.mmdb"
                        | "asn.mmdb"
                        | "geodata.json"
                )
            )
    });
    Ok(files)
}

fn restore_cache(original: &Path, files: Vec<(PathBuf, File, u64)>) -> Result<()> {
    for (relative, source, size) in files {
        let path = original.join(relative);
        std::fs::create_dir_all(path.parent().context("缓存路径无效")?)?;
        let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        ensure!(
            std::io::copy(&mut source.take(size + 1), &mut staged)? == size,
            "缓存数据发生变化"
        );
        staged.as_file().sync_all()?;
        staged.persist(path).map_err(|e| e.error)?;
    }
    Ok(())
}

pub fn verify_core(root: &Path) -> Result<File> {
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("core.json"))?)?;
    let expected = manifest["exe_sha256"]
        .as_str()
        .context("内核校验信息缺失")?
        .to_owned();
    let path = root.join("mihomo.exe");
    let locked = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&path)?;
    // The service verified this exact file (same length and mtime, in an
    // administrator-only directory, replaced only while the service is
    // stopped) at startup; hashing 60+ MiB again on every TUN lease only
    // adds antivirus-bound latency. Any metadata change re-verifies.
    static VERIFIED: std::sync::Mutex<Option<(PathBuf, u64, Option<std::time::SystemTime>, String)>> =
        std::sync::Mutex::new(None);
    let metadata = locked.metadata()?;
    let identity = (
        path.clone(),
        metadata.len(),
        metadata.modified().ok(),
        expected.clone(),
    );
    if VERIFIED.lock().is_ok_and(|cache| cache.as_ref() == Some(&identity)) {
        return Ok(locked);
    }
    ensure!(
        crate::file_hash::hash_file(&path)?.0 == expected,
        "Windows 服务内核校验失败，请修复安装"
    );
    if let Ok(mut cache) = VERIFIED.lock() {
        *cache = Some(identity);
    }
    Ok(locked)
}

pub struct Core {
    process: Handle,
    job: Handle,
    pub stdout: Option<File>,
    pub stderr: Option<File>,
    _image_lock: File,
}
impl Core {
    pub fn start(snapshot: &Snapshot) -> Result<Self> {
        let root = security::installed_directory()?;
        let image_lock = verify_core(&root)?;
        let job = Handle::new(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) })?;
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        ensure!(
            unsafe {
                SetInformationJobObject(
                    job.raw(),
                    JobObjectExtendedLimitInformation,
                    (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                    std::mem::size_of_val(&limits) as u32,
                )
            } != 0,
            "无法创建内核生命周期隔离"
        );
        let attributes = windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>()
                as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1,
        };
        fn output(
            attributes: &windows_sys::Win32::Security::SECURITY_ATTRIBUTES,
        ) -> Result<(File, Handle)> {
            let (mut read, mut write) = (std::ptr::null_mut(), std::ptr::null_mut());
            ensure!(
                unsafe { CreatePipe(&mut read, &mut write, attributes, 4096) } != 0,
                "无法创建内核日志通道"
            );
            let read = Handle::new(read)?;
            let write = Handle::new(write)?;
            ensure!(
                unsafe { SetHandleInformation(read.raw(), HANDLE_FLAG_INHERIT, 0) } != 0,
                "无法隔离日志通道"
            );
            use std::os::windows::io::IntoRawHandle;
            Ok((
                unsafe { File::from_raw_handle(read.0.into_raw_handle()) },
                write,
            ))
        }
        let (stdout, stdout_write) = output(&attributes)?;
        let (stderr, stderr_write) = output(&attributes)?;
        let input = Handle::new(unsafe {
            CreateFileW(
                wide("NUL").as_ptr(),
                0x80000000,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &attributes,
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        })?;
        let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
        startup.cb = std::mem::size_of_val(&startup) as u32;
        startup.dwFlags = STARTF_USESTDHANDLES;
        startup.hStdInput = input.raw();
        startup.hStdOutput = stdout_write.raw();
        startup.hStdError = stderr_write.raw();
        let directory = snapshot.directory.path();
        let mut command = wide(format!(
            "\"{}\" -d \"{}\" -f \"{}\"",
            root.join("mihomo.exe").display(),
            directory.display(),
            directory.join("config.yaml").display()
        ));
        let mut system = vec![0u16; 32768];
        let length =
            unsafe { GetWindowsDirectoryW(system.as_mut_ptr(), system.len() as u32) } as usize;
        ensure!(length > 0 && length < system.len(), "无法定位系统目录");
        let system = PathBuf::from(String::from_utf16(&system[..length])?);
        let mut environment = Vec::new();
        for (key, value) in [
            ("PATH", system.join("System32")),
            ("SystemRoot", system.clone()),
            ("TEMP", directory.join("temp")),
            ("TMP", directory.join("temp")),
            ("USERPROFILE", directory.to_owned()),
            ("WINDIR", system),
        ] {
            environment.extend(wide(format!("{key}={}", value.display())));
        }
        environment.push(0);
        let mut information: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        ensure!(
            unsafe {
                CreateProcessW(
                    wide(root.join("mihomo.exe")).as_ptr(),
                    command.as_mut_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1,
                    CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                    environment.as_ptr().cast(),
                    wide(&root).as_ptr(),
                    &startup,
                    &mut information,
                )
            } != 0,
            "服务启动内核失败：{}",
            std::io::Error::last_os_error()
        );
        let process = Handle::new(information.hProcess)?;
        let thread = Handle::new(information.hThread)?;
        if unsafe { AssignProcessToJobObject(job.raw(), process.raw()) } == 0
            || unsafe { ResumeThread(thread.raw()) } == u32::MAX
        {
            unsafe {
                TerminateProcess(process.raw(), 1);
            }
            bail!("无法将内核放入受控生命周期");
        }
        Ok(Self {
            process,
            job,
            stdout: Some(stdout),
            stderr: Some(stderr),
            _image_lock: image_lock,
        })
    }
    pub fn exit(&self) -> Option<i32> {
        if unsafe { WaitForSingleObject(self.process.raw(), 0) } != 0 {
            return None;
        }
        let mut code = 1;
        unsafe {
            GetExitCodeProcess(self.process.raw(), &mut code);
        }
        Some(code as i32)
    }
    pub fn stop(&self) {
        unsafe {
            TerminateJobObject(self.job.raw(), 0);
            WaitForSingleObject(self.process.raw(), 5000);
        }
    }
}
impl Drop for Core {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(directory: &Path, relative: &str, contents: &[u8]) {
        let path = directory.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    #[test]
    fn service_snapshots_skip_geo_transactions_and_staging_before_opening_files() {
        let temporary = tempfile::tempdir().unwrap();
        let directory = temporary.path();
        for relative in [
            "GEO-TRANSACTION.JSON",
            ".geo-backup-old/GeoIP.dat",
            ".geo-backup-old.committed",
            ".geo-download-old/rejected.exe",
            ".geo-recovery-old/geo-transaction.json",
        ] {
            fixture(directory, relative, b"host-owned");
        }
        for relative in [
            "GeoIP.dat",
            "cache.db",
            "providers/subscription.yaml",
            "providers/.geo-backup-provider/cache.yaml",
        ] {
            fixture(directory, relative, b"core-input");
        }
        let mut files = Vec::new();
        collect(directory, Path::new(""), &mut files, &mut 0, &mut 0).unwrap();
        let names: Vec<_> = files.into_iter().map(|(name, _, _)| name).collect();
        assert_eq!(names.len(), 4);
        assert!(names.contains(&PathBuf::from("GeoIP.dat")));
        assert!(names.contains(&PathBuf::from("providers/subscription.yaml")));
        assert!(!names.iter().any(|name| host_geo_state(name)));
        assert!(directory.join(".geo-download-old/rejected.exe").exists());
    }

    #[test]
    fn sweep_removes_only_stale_core_snapshot_directories() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        for stale in ["core-BKyt55", "core-XXXX"] {
            fixture(root, &format!("{stale}/GeoIP.dat"), b"stale");
            fixture(root, &format!("{stale}/providers/cache.yaml"), b"stale");
        }
        // Anything that is not a plain `core-<suffix>` directory stays.
        fixture(root, "other/GeoIP.dat", b"keep");
        fixture(root, "core-/GeoIP.dat", b"keep");
        fixture(root, "core-has-dash/GeoIP.dat", b"keep");
        fixture(root, "sync-core-abc123/GeoIP.dat", b"keep");
        std::fs::write(root.join("core-file"), b"keep").unwrap();
        sweep_stale_snapshots_in(root);
        assert!(!root.join("core-BKyt55").exists());
        assert!(!root.join("core-XXXX").exists());
        for kept in ["other", "core-", "core-has-dash", "sync-core-abc123"] {
            assert!(root.join(kept).join("GeoIP.dat").exists(), "{kept}");
        }
        assert!(root.join("core-file").is_file());
        // A missing runtime directory is not an error.
        sweep_stale_snapshots_in(&root.join("missing"));
    }

    #[test]
    fn snapshot_name_and_removal_retry_are_conservative() {
        assert!(is_snapshot_name("core-abc123"));
        assert!(!is_snapshot_name("core-"));
        assert!(!is_snapshot_name("core-has-dash"));
        assert!(!is_snapshot_name("sync-core-abc123"));
        assert!(!is_snapshot_name("runtime"));
        // Already-gone directories count as removed.
        remove_dir_all_retry(Path::new("core-definitely-missing"), 3).unwrap();
    }

    #[test]
    fn restoring_a_stale_service_snapshot_cannot_resurrect_or_replace_geo_state() {
        for pending in [false, true] {
            let temporary = tempfile::tempdir().unwrap();
            let original = temporary.path().join("user");
            let snapshot = temporary.path().join("service");
            for relative in [
                "config.yaml",
                "candidate.yaml",
                "GeoIP.dat",
                "GeoSite.dat",
                "Country.mmdb",
                "ASN.mmdb",
                "geodata.json",
            ] {
                fixture(&original, relative, b"current");
                fixture(&snapshot, relative, b"stale");
            }
            for relative in [
                "geo-transaction.json",
                ".geo-backup-old/GeoIP.dat",
                ".geo-backup-old.committed",
                ".geo-download-old/GeoSite.dat",
                ".geo-recovery-old/geo-transaction.json",
            ] {
                fixture(&snapshot, relative, b"stale");
            }
            fixture(&original, ".geo-backup-current/GeoIP.dat", b"current");
            if pending {
                fixture(&original, "geo-transaction.json", b"newer-transaction");
            }
            fixture(&snapshot, "cache.db", b"updated-cache");
            fixture(
                &snapshot,
                "providers/subscription.yaml",
                b"updated-provider",
            );
            restore_cache(&original, cache_files(&snapshot).unwrap()).unwrap();
            for relative in [
                "config.yaml",
                "candidate.yaml",
                "GeoIP.dat",
                "GeoSite.dat",
                "Country.mmdb",
                "ASN.mmdb",
                "geodata.json",
                ".geo-backup-current/GeoIP.dat",
            ] {
                assert_eq!(std::fs::read(original.join(relative)).unwrap(), b"current");
            }
            if pending {
                assert_eq!(
                    std::fs::read(original.join("geo-transaction.json")).unwrap(),
                    b"newer-transaction"
                );
            } else {
                assert!(!original.join("geo-transaction.json").exists());
            }
            for relative in [
                ".geo-backup-old",
                ".geo-backup-old.committed",
                ".geo-download-old",
                ".geo-recovery-old",
            ] {
                assert!(!original.join(relative).exists());
            }
            assert_eq!(
                std::fs::read(original.join("cache.db")).unwrap(),
                b"updated-cache"
            );
            assert_eq!(
                std::fs::read(original.join("providers/subscription.yaml")).unwrap(),
                b"updated-provider"
            );
            assert!(snapshot.join("geo-transaction.json").exists());
        }
    }
}
