//! Linux admission locks complement the SDK's shared WAL protocol.
//!
//! Main-file OFD read locks conflict with legacy whole-file writer locks and
//! survive the engine closing other descriptors. An exclusive `.tshm` lock
//! reserves the legacy read-only path when no native coordinator is active.
//! This also stops a future SDK writer from initializing coordination behind
//! a legacy reader. These are advisory locks, not protection against raw writes.
use std::{fs::File, path::Path};
use tursobench_core::{ErrorKind, Failure};

pub(crate) struct Admission {
    _main: HeldLock,
    _lifetime: Option<HeldLock>,
    pub(crate) reservation: Option<HeldLock>,
}

pub(crate) struct HeldLock(File);

impl Drop for HeldLock {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        {
            // Unlock before close: a fork/dup may still own the same description.
            let _ = flock(&self.0, libc::F_OFD_SETLK, libc::F_UNLCK, 0);
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{Admission, check_access, lock, reserve};
    use tursobench_core::ErrorKind;

    #[test]
    fn admission_releases_locks_even_with_inherited_descriptors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("admission.db");
        std::fs::write(&path, b"fixture").unwrap();
        let admission = Admission::acquire(&path).unwrap();
        // dup and fork share the same open file description. A concurrent
        // process spawn can retain these descriptors until its exec completes.
        let inherited_main = admission._main.0.try_clone().unwrap();
        let inherited_reservation = admission
            .reservation
            .as_ref()
            .unwrap()
            .0
            .try_clone()
            .unwrap();
        drop(admission);
        let main = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        assert!(
            lock(main, true).unwrap().is_some(),
            "main admission lock survived close"
        );
        assert!(
            reserve(&path).unwrap().is_some(),
            "reservation survived close"
        );
        drop((inherited_main, inherited_reservation));
    }
    #[test]
    fn unreadable_files_are_reported_as_io_failures() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unreadable.db");
        std::fs::write(&path, b"fixture").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        // A privileged user can still open it; there is nothing to report then.
        if std::fs::File::open(&path).is_err() {
            assert_eq!(check_access(&path).unwrap_err().kind, ErrorKind::Io);
        }
    }
}

fn io_failure(e: std::io::Error) -> Failure {
    Failure {
        kind: ErrorKind::Io,
        message: e.to_string(),
    }
}
/// The coordination sidecar beside a database file.
pub(crate) fn sidecar(path: &Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push("-tshm");
    name.into()
}
/// The write-ahead log and the MVCC log of a database file. The engine names
/// the second by replacing the file's extension, not by adding to its name.
pub(crate) fn logs(path: &Path) -> [std::path::PathBuf; 2] {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    [wal.into(), path.with_extension("db-log")]
}
/// Whether a database header selects MVCC, which the engine decides from the
/// main file alone.
pub(crate) fn selects_mvcc(mut file: &File) -> Result<bool, Failure> {
    use std::io::{Read, Seek, SeekFrom};
    const READ_VERSION: usize = 19;
    const MVCC: u8 = 255;
    let mut header = [0; READ_VERSION + 1];
    match file
        .seek(SeekFrom::Start(0))
        .and_then(|_| file.read_exact(&mut header))
    {
        Ok(()) => Ok(header.starts_with(b"SQLite format 3\0") && header[READ_VERSION] == MVCC),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(io_failure(e)),
    }
}
/// Refuses the MVCC database at `path` when another one beside it differs only
/// in extension: the engine would keep both logs in one file.
pub(crate) fn sole_log(path: &Path) -> Result<(), Failure> {
    let folder = path.parent().unwrap_or(Path::new("/"));
    for entry in std::fs::read_dir(folder).map_err(io_failure)? {
        let entry = entry.map_err(io_failure)?;
        let other = entry.path();
        if other != path
            && other.file_stem() == path.file_stem()
            && entry.file_type().is_ok_and(|t| t.is_file())
            && sibling_selects_mvcc(&other)
        {
            return Err(Failure::input(format!(
                "Turso would mix up this MVCC database with {}, because it names both logs {}. Rename one of the databases together with its logs, or move it to another folder.",
                other.display(),
                path.with_extension("db-log").display()
            )));
        }
    }
    Ok(())
}
/// A file that cannot be read is no database this application has written.
fn sibling_selects_mvcc(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(target_os = "linux")]
    let locked = owns_posix_lock(&metadata);
    #[cfg(not(target_os = "linux"))]
    let locked = false;
    let Ok(file) = File::open(path) else {
        return false;
    };
    let mvcc = selects_mvcc(&file).unwrap_or(false);
    if locked {
        // Closing this descriptor would release the lock of the session that
        // has the file open here.
        std::mem::forget(file);
    }
    mvcc
}
/// Creates, empty, whichever log files an MVCC database lacks, and returns
/// them. Opened read-only, the engine fails without its MVCC log and panics
/// without its write-ahead log.
pub(crate) fn supply_logs(path: &Path, main: &File) -> Result<Vec<std::path::PathBuf>, Failure> {
    let mut supplied = Vec::new();
    if !selects_mvcc(main)? {
        return Ok(supplied);
    }
    let permissions = main.metadata().map_err(io_failure)?.permissions();
    for log in logs(path) {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&log)
        {
            Ok(file) => file
                .set_permissions(permissions.clone())
                .map_err(io_failure)?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_failure(e)),
        }
        supplied.push(log);
    }
    Ok(supplied)
}
/// Hard-link aliases would use different WAL and coordination paths.
fn hard_linked(file: &File) -> Result<bool, Failure> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(file.metadata().map_err(io_failure)?.nlink() != 1)
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        Ok(false)
    }
}

/// Advisory, non-mutating preflight. Queries locks without acquiring them or
/// creating sidecars; Session::open still performs authoritative admission.
pub fn check_access(path: &Path) -> Result<(), Failure> {
    use std::io::Read;
    let path = std::fs::canonicalize(path).map_err(|e| Failure {
        kind: ErrorKind::Io,
        message: match e.kind() {
            std::io::ErrorKind::NotFound => "File not found.".into(),
            std::io::ErrorKind::PermissionDenied => {
                "Permission denied. Check file and folder access.".into()
            }
            _ => e.to_string(),
        },
    })?;
    let metadata = std::fs::metadata(&path).map_err(io_failure)?;
    if !metadata.is_file() {
        return Err(Failure::input("Choose a database file, not a folder."));
    }
    if path.to_str().is_none() {
        return Err(Failure::input("The database path must use UTF-8."));
    }
    #[cfg(target_os = "linux")]
    if owns_posix_lock(&metadata) {
        return Err(Failure {
            kind: ErrorKind::Busy,
            message: "Already in use by this application.".into(),
        });
    }
    let mut file = File::open(&path).map_err(io_failure)?;
    if hard_linked(&file)? {
        return Err(Failure::input(
            "Hard-linked database files are unsupported.",
        ));
    }
    let mut header = [0; 16];
    if metadata.len() < 100
        || file.read_exact(&mut header).is_err()
        || &header != b"SQLite format 3\0"
    {
        return Err(Failure::input(
            "No database header found. Choose a different file.",
        ));
    }
    #[cfg(target_os = "linux")]
    {
        lock_conflicts(&path, &file)
    }
    #[cfg(not(target_os = "linux"))]
    Err(Failure::input(
        "Database access is currently supported on Linux only.",
    ))
}
/// Refuses a file another connection writes or a read-only session reserves.
#[cfg(target_os = "linux")]
fn lock_conflicts(path: &Path, file: &File) -> Result<(), Failure> {
    if let Some(pid) = conflicting_reader(file, 0)? {
        let owner = if pid > 0 {
            process_name(pid as u32)
        } else {
            "Another connection".into()
        };
        return Err(Failure {
            kind: ErrorKind::Busy,
            message: format!(
                "{owner} holds a write lock. Close that connection to open this file."
            ),
        });
    }
    match File::open(sidecar(path)) {
        Ok(file) if conflicting_reader(&file, 1)?.is_some() => {
            return Err(Failure {
                kind: ErrorKind::Busy,
                message:
                    "Another read-only session has reserved this file. Close it before opening."
                        .into(),
            });
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_failure(e)),
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn owns_posix_lock(target: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    // Closing any newly opened descriptor would release this process's POSIX
    // locks on the inode. Inspect existing descriptors before opening the file.
    let Ok(fds) = std::fs::read_dir("/proc/self/fd") else {
        return false;
    };
    fds.flatten().any(|fd| {
        std::fs::metadata(fd.path())
            .is_ok_and(|m| m.dev() == target.dev() && m.ino() == target.ino())
            && std::fs::read_to_string(
                std::path::Path::new("/proc/self/fdinfo").join(fd.file_name()),
            )
            .is_ok_and(|s| {
                s.lines()
                    .any(|line| line.starts_with("lock:") && line.contains("POSIX"))
            })
    })
}

#[cfg(target_os = "linux")]
fn flock(
    file: &File,
    command: i32,
    mode: i32,
    length: libc::off_t,
) -> std::io::Result<libc::flock> {
    use std::os::fd::AsRawFd;
    let mut region = libc::flock {
        l_type: mode as _,
        l_whence: libc::SEEK_SET as _,
        l_start: 0,
        l_len: length,
        l_pid: 0,
    };
    loop {
        // SAFETY: file owns a valid descriptor, region is initialized, and
        // F_OFD_GETLK/F_OFD_SETLK do not retain its pointer after this call.
        if unsafe { libc::fcntl(file.as_raw_fd(), command, &mut region) } != -1 {
            return Ok(region);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
#[cfg(target_os = "linux")]
fn conflicting_reader(file: &File, length: libc::off_t) -> Result<Option<i32>, Failure> {
    let region = flock(file, libc::F_OFD_GETLK, libc::F_RDLCK, length).map_err(io_failure)?;
    Ok((region.l_type != libc::F_UNLCK as libc::c_short).then_some(region.l_pid))
}

#[cfg(target_os = "linux")]
fn process_name(pid: u32) -> String {
    let name = std::fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .or_else(|| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok())
        .unwrap_or_else(|| "Application".into());
    let name = name.trim().trim_start_matches('.');
    let name = name.strip_suffix("-wrapped").unwrap_or(name);
    let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
    format!("{name} ({pid})")
}

fn lock(file: File, exclusive: bool) -> Result<Option<HeldLock>, Failure> {
    lock_region(file, exclusive, 0)
}

#[cfg(target_os = "linux")]
fn lock_region(
    file: File,
    exclusive: bool,
    length: libc::off_t,
) -> Result<Option<HeldLock>, Failure> {
    let mode = if exclusive {
        libc::F_WRLCK
    } else {
        libc::F_RDLCK
    };
    match flock(&file, libc::F_OFD_SETLK, mode, length) {
        Ok(_) => Ok(Some(HeldLock(file))),
        Err(e) if matches!(e.raw_os_error(), Some(libc::EAGAIN | libc::EACCES)) => Ok(None),
        Err(e) => Err(io_failure(e)),
    }
}

#[cfg(not(target_os = "linux"))]
fn lock_region(_: File, _: bool, _: i64) -> Result<Option<HeldLock>, Failure> {
    Err(Failure::input(
        "Coordinated database access is currently supported on Linux only",
    ))
}

pub(crate) fn reserve(path: &Path) -> Result<Option<HeldLock>, Failure> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(sidecar(path))
        .map_err(io_failure)?;
    lock(file, true)
}

impl Admission {
    /// Whether the locked file is an MVCC database, giving it the log files it lacks.
    pub(crate) fn is_mvcc(&self, path: &Path) -> Result<bool, Failure> {
        if !selects_mvcc(&self._main.0)? {
            return Ok(false);
        }
        sole_log(path)?;
        supply_logs(path, &self._main.0)?;
        Ok(true)
    }
    /// Turns the shared main-file lock into an exclusive one, keeping the
    /// sidecar reservation, so no other process can open the file at all.
    pub(crate) fn exclude(&mut self, path: &Path) -> Result<(), Failure> {
        let busy = |message: &str| Failure {
            kind: ErrorKind::Busy,
            message: message.into(),
        };
        if self.reservation.is_none() {
            return Err(busy(
                "An MVCC database can be written by one application at a time, and another has it open. Close that connection first.",
            ));
        }
        // A write lock needs a writable descriptor, so the lock moves to a new
        // one. The reservation keeps coordinated writers out in between, and
        // the caller reads the file only after this returns.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(io_failure)?;
        flock(&self._main.0, libc::F_OFD_SETLK, libc::F_UNLCK, 0).map_err(io_failure)?;
        self._main = lock(file, true)?.ok_or_else(|| {
            busy("An MVCC database can be written by one application at a time, and another is reading it. Close that connection first.")
        })?;
        Ok(())
    }
    /// Holds the coordination sidecar exclusively, once the engine has closed.
    /// False when another connection still shares the database.
    pub(crate) fn reserve(&mut self, path: &Path) -> Result<bool, Failure> {
        if self.reservation.is_none() {
            self.reservation = reserve(path)?;
        }
        Ok(self.reservation.is_some())
    }
    pub(crate) fn joined(&mut self) {
        self._lifetime = None;
    }
    pub(crate) fn acquire(path: &Path) -> Result<Self, Failure> {
        if std::env::var_os("TURSO_DISABLE_FILE_LOCK").is_some()
            || std::env::var_os("LIMBO_DISABLE_FILE_LOCK").is_some()
        {
            return Err(Failure::input("Database file locking must be enabled"));
        }
        let main = File::open(path).map_err(io_failure)?;
        if hard_linked(&main)? {
            return Err(Failure::input(
                "Hard-linked databases cannot be shared safely because aliases use different WAL/coordination paths. Open a database with one file name.",
            ));
        }
        let Some(main) = lock(main, false)? else {
            return Err(Failure { kind: ErrorKind::Busy, message:
                "Database is locked by another application. Close its legacy connection or reopen it with compatible multiprocess WAL support.".into() });
        };
        let reservation = reserve(path)?;
        let lifetime = if reservation.is_none() {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(sidecar(path))
                .map_err(io_failure)?;
            let Some(file) = lock_region(file, false, 1)? else {
                return Err(Failure { kind: ErrorKind::Busy, message:
                    "Another read-only session is protecting this database. Close it before starting shared access.".into() });
            };
            Some(file)
        } else {
            None
        };
        Ok(Self {
            _main: main,
            _lifetime: lifetime,
            reservation,
        })
    }
}

/// Whether `process` holds a `targets` file open; `None` when its descriptors
/// cannot all be read before `deadline`.
#[cfg(target_os = "linux")]
fn holds(
    process: &Path,
    targets: &std::collections::HashSet<(u64, u64)>,
    deadline: std::time::Instant,
) -> Option<bool> {
    use std::os::unix::fs::MetadataExt;
    let fds = std::fs::read_dir(process.join("fd")).ok()?;
    for (i, fd) in fds.flatten().enumerate() {
        if i >= 4096 || std::time::Instant::now() > deadline {
            return None;
        }
        if std::fs::metadata(fd.path()).is_ok_and(|m| targets.contains(&(m.dev(), m.ino()))) {
            return Some(true);
        }
    }
    Some(false)
}

#[derive(Debug, Clone, Default)]
pub struct ProcessUsage {
    pub applications: Vec<String>,
    pub incomplete: bool,
}

/// Bounded, best-effort diagnostics. No matches must never imply exclusive use.
pub fn processes_using(path: &Path) -> ProcessUsage {
    #[cfg(target_os = "linux")]
    {
        use std::{
            collections::HashSet,
            os::unix::fs::MetadataExt,
            time::{Duration, Instant},
        };
        let mut report = ProcessUsage::default();
        let [wal, mvcc_log] = logs(path);
        let targets: HashSet<_> = [path.into(), wal, mvcc_log, sidecar(path)]
            .into_iter()
            .filter_map(|file| std::fs::metadata(file).ok())
            .map(|m| (m.dev(), m.ino()))
            .collect();
        let processes = std::fs::read_dir("/proc");
        let (false, Ok(processes)) = (targets.is_empty(), processes) else {
            report.incomplete = true;
            return report;
        };
        let deadline = Instant::now() + Duration::from_millis(200);
        for process in processes.take(8192).flatten() {
            if Instant::now() > deadline || report.applications.len() >= 16 {
                report.incomplete = true;
                break;
            }
            let pid = process.file_name().to_str().and_then(|s| s.parse().ok());
            let Some(pid) = pid.filter(|pid| *pid != std::process::id()) else {
                continue;
            };
            match holds(&process.path(), &targets, deadline) {
                Some(true) => report.applications.push(process_name(pid)),
                Some(false) => {}
                None => report.incomplete = true,
            }
        }
        report.applications.sort();
        report
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        ProcessUsage {
            applications: vec![],
            incomplete: true,
        }
    }
}
