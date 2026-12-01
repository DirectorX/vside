use anyhow::{Context, Result};
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

pub type DocumentId = u64;
const DEFAULT_DISK_READ_LIMIT: u64 = 32 * 1024 * 1024;

/// Called on a background worker. Bound allocation and reject pipes/devices,
/// including a leaf replaced between the path check and opening it.
pub fn read_source(path: &Path) -> Result<String> {
    anyhow::ensure!(
        path.symlink_metadata()?.is_file(),
        "Path is not a regular file"
    );
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(metadata.is_file(), "Path is not a regular file");
    anyhow::ensure!(
        metadata.len() <= DEFAULT_DISK_READ_LIMIT,
        "Script exceeds 32 MiB limit"
    );
    let mut bytes = Vec::new();
    file.take(DEFAULT_DISK_READ_LIMIT + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(
        bytes.len() as u64 <= DEFAULT_DISK_READ_LIMIT,
        "Script exceeds 32 MiB limit"
    );
    String::from_utf8(bytes).context("Script contains invalid UTF-8")
}

/// Resolve and read a script for a new tab, off the UI thread: the resolved
/// path, the symlinked path it was opened through (if any), and its source.
pub fn load_script(path: &Path) -> Result<(PathBuf, Option<PathBuf>, String)> {
    let resolved = path.canonicalize()?;
    let alias = opened_alias(path, &resolved);
    let source = read_source(&resolved)?;
    Ok((resolved, alias, source))
}

/// The opened path to keep as a document's identity when it reaches the file
/// through a symlink. Paths with `.` or `..` are not kept: `link/..` names a
/// different directory before and after the link is resolved.
pub fn opened_alias(requested: &Path, resolved: &Path) -> Option<PathBuf> {
    use std::path::Component;
    (requested.is_absolute()
        && requested != resolved
        && !requested
            .components()
            .any(|part| matches!(part, Component::CurDir | Component::ParentDir)))
    .then(|| requested.to_path_buf())
}

/// Exact bytes, not timestamps: same-size edits and atomic replacements count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiskState {
    Present(Arc<[u8]>),
    Missing,
    Unavailable(String),
}

impl DiskState {
    pub fn read(path: &Path) -> Self {
        Self::read_limited(path, DEFAULT_DISK_READ_LIMIT)
    }

    pub fn read_limit(&self) -> u64 {
        match self {
            Self::Present(bytes) => {
                DEFAULT_DISK_READ_LIMIT.max((bytes.len() as u64).saturating_mul(2))
            }
            _ => DEFAULT_DISK_READ_LIMIT,
        }
    }

    pub fn read_limited(path: &Path, limit: u64) -> Self {
        let read = || -> std::io::Result<Self> {
            let metadata = path.symlink_metadata()?;
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                return Ok(Self::Unavailable(
                    "Path is not a regular file (possibly replaced by a symlink)".into(),
                ));
            }
            let mut bytes = Vec::new();
            std::fs::File::open(path)?
                .take(limit.saturating_add(1))
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > limit {
                return Ok(Self::Unavailable(format!(
                    "File exceeds safe monitoring read limit ({limit} bytes)"
                )));
            }
            Ok(Self::Present(bytes.into()))
        };
        match read() {
            Ok(state) => state,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::Missing,
            Err(error) => Self::Unavailable(error.to_string()),
        }
    }
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Present(bytes) => std::str::from_utf8(bytes).ok(),
            _ => None,
        }
    }
    pub fn description(&self) -> &'static str {
        match self {
            Self::Present(_) if self.text().is_none() => {
                "File contains invalid UTF-8; editor copy retained"
            }
            Self::Present(_) => "File changed on disk",
            Self::Missing => "File removed or moved; editor copy retained",
            Self::Unavailable(_) => "Cannot read file safely; editor copy retained",
        }
    }
}

pub enum SaveOutcome {
    Written,
    Conflict(DiskState),
}

/// Identity and saved state are independent of tab order and editor focus.
pub struct Document {
    pub id: DocumentId,
    /// Resolved file location. All reads, change checks and saves use this.
    pub path: Option<PathBuf>,
    /// The path as the user opened it when that went through a symlink. Shown
    /// in the tab and used as the script's `__file__`; never used for file IO.
    pub alias: Option<PathBuf>,
    pub untitled: usize,
    pub(crate) saved_source: String,
    pub disk: Option<DiskState>,
    pub revision: u64,
    pub disk_unavailable: bool,
}

impl Document {
    pub fn new(id: DocumentId, untitled: usize, path: Option<PathBuf>, source: String) -> Self {
        let disk = path
            .as_ref()
            .map(|_| DiskState::Present(Arc::from(source.as_bytes())));
        Self {
            id,
            path,
            alias: None,
            disk,
            revision: 0,
            disk_unavailable: false,
            untitled,
            saved_source: source,
        }
    }

    /// Where the script believes it lives: the opened path, else the file path.
    pub fn script_path(&self) -> Option<&Path> {
        self.alias.as_deref().or(self.path.as_deref())
    }

    pub fn name(&self) -> String {
        self.script_path()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("Untitled-{}.vpy", self.untitled))
    }

    pub fn dirty(&self, source: &str) -> bool {
        self.disk_unavailable
            || match &self.disk {
                Some(DiskState::Present(bytes)) => source.as_bytes() != bytes.as_ref(),
                Some(_) => true,
                None => source != self.saved_source,
            }
    }

    pub fn did_save(&mut self, path: PathBuf, source: String) {
        // Save As to another file leaves the symlink behind.
        if self.path.as_ref() != Some(&path) {
            self.alias = None;
        }
        self.path = Some(path);
        self.disk = Some(DiskState::Present(Arc::from(source.as_bytes())));
        self.saved_source = source;
        self.disk_unavailable = false;
        self.revision += 1;
    }

    pub fn accept_disk(&mut self, state: DiskState) {
        self.disk = Some(state);
        self.disk_unavailable = false;
        self.revision += 1;
    }
}

/// Save through a sibling temporary file so a failed write cannot truncate the
/// existing document. Keep original permissions, group and extended attributes;
/// persist replaces atomically. Hard-linked files are rewritten in place
/// instead, because a rename would split them from their other names.
pub fn save_atomic(path: &Path, source: &str, expected: &DiskState) -> Result<SaveOutcome> {
    let current = DiskState::read_limited(path, expected.read_limit());
    if &current != expected || matches!(current, DiskState::Unavailable(_)) {
        return Ok(SaveOutcome::Conflict(current));
    }
    #[cfg(unix)]
    if let Ok(metadata) = path.symlink_metadata()
        && metadata.is_file()
        && std::os::unix::fs::MetadataExt::nlink(&metadata) > 1
    {
        return write_in_place(path, source, expected);
    }
    let parent = path.parent().context("Document path has no parent")?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    if let Ok(metadata) = path.metadata() {
        anyhow::ensure!(!metadata.permissions().readonly(), "Document is read-only");
        // Group first: changing it may clear setgid, which permissions restore.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        attributes::copy(path, file.as_file());
        file.as_file().set_permissions(metadata.permissions())?;
    }
    file.write_all(source.as_bytes())?;
    file.as_file().sync_all()?;
    persist_checked(file, path, expected)
}

fn persist_checked(
    file: tempfile::NamedTempFile,
    path: &Path,
    expected: &DiskState,
) -> Result<SaveOutcome> {
    if let Ok(metadata) = path.symlink_metadata()
        && metadata.is_file()
    {
        anyhow::ensure!(!metadata.permissions().readonly(), "Document is read-only");
        if file.as_file().metadata()?.permissions() != metadata.permissions() {
            file.as_file().set_permissions(metadata.permissions())?;
            file.as_file().sync_all()?;
        }
    }
    // Check again after staging/fsync, immediately before the atomic rename.
    // Portable filesystems do not provide a compare-and-swap rename; another
    // uncooperative writer can still race this final check.
    let current = DiskState::read_limited(path, expected.read_limit());
    if &current != expected || matches!(current, DiskState::Unavailable(_)) {
        return Ok(SaveOutcome::Conflict(current));
    }
    file.persist(path)
        .map_err(|error| error.error)
        .context("Could not replace document")?;
    // Make the rename itself durable. The new contents are already synced, so
    // a failure here is reported but does not undo a completed save.
    #[cfg(unix)]
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::File::open(parent).and_then(|directory| directory.sync_all())
    {
        eprintln!("Could not sync {}: {error}", parent.display());
    }
    Ok(SaveOutcome::Written)
}

/// Rewrite a hard-linked document through its existing inode so every name
/// keeps pointing at the saved contents. Not atomic: an interrupted write can
/// leave the file partial, which the recovery snapshot of the editor covers.
#[cfg(unix)]
fn write_in_place(path: &Path, source: &str, expected: &DiskState) -> Result<SaveOutcome> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("Could not open document for writing")?;
    let opened = file.metadata()?;
    anyhow::ensure!(opened.is_file(), "Path is not a regular file");
    anyhow::ensure!(!opened.permissions().readonly(), "Document is read-only");
    // Final check, against the same inode we are about to overwrite.
    let current = DiskState::read_limited(path, expected.read_limit());
    let unchanged = path
        .symlink_metadata()
        .is_ok_and(|now| now.dev() == opened.dev() && now.ino() == opened.ino());
    if !unchanged || &current != expected || matches!(current, DiskState::Unavailable(_)) {
        return Ok(SaveOutcome::Conflict(current));
    }
    file.set_len(0)?;
    file.write_all(source.as_bytes())?;
    file.sync_all()?;
    Ok(SaveOutcome::Written)
}

/// Best effort: a document's group and extended attributes (Finder tags and
/// other macOS metadata, Linux ACLs and user attributes) follow it onto the
/// replacement file. Nothing here can fail a save.
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod attributes {
    use libc::{c_char, c_int, c_void};
    use std::{
        ffi::CString,
        os::{
            fd::AsRawFd,
            unix::fs::{MetadataExt, OpenOptionsExt},
        },
        path::Path,
    };

    /// Per-call bound for the attribute name list and each attribute value.
    const LIMIT: usize = 1 << 20;

    pub(super) fn copy(original: &Path, replacement: &std::fs::File) {
        let Ok(source) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(original)
        else {
            return;
        };
        let (from, to) = (source.as_raw_fd(), replacement.as_raw_fd());
        if let (Ok(old), Ok(new)) = (source.metadata(), replacement.metadata())
            && old.gid() != new.gid()
        {
            // SAFETY: valid open descriptor; uid -1 leaves the owner unchanged.
            // Fails harmlessly unless we are a member of the group.
            unsafe { libc::fchown(to, libc::uid_t::MAX, old.gid()) };
        }
        let Some(names) = read(|buffer, size| {
            // SAFETY: buffer is null with size 0, or valid for `size` bytes.
            unsafe { list(from, buffer.cast(), size) }
        }) else {
            return;
        };
        for name in names
            .split(|&byte| byte == 0)
            .filter(|name| !name.is_empty())
        {
            let Ok(name) = CString::new(name) else {
                continue;
            };
            let Some(value) = read(|buffer, size| {
                // SAFETY: NUL-terminated name; buffer null with size 0 or valid.
                unsafe { get(from, name.as_ptr(), buffer.cast(), size) }
            }) else {
                continue;
            };
            // SAFETY: NUL-terminated name; value valid for its length.
            unsafe { set(to, name.as_ptr(), value.as_ptr().cast(), value.len()) };
        }
    }

    /// Size query, then fetch. A value that grows in between is skipped.
    fn read(call: impl Fn(*mut u8, usize) -> isize) -> Option<Vec<u8>> {
        let size = usize::try_from(call(std::ptr::null_mut(), 0)).ok()?;
        if size > LIMIT {
            return None;
        }
        let mut buffer = vec![0; size];
        let count = usize::try_from(call(buffer.as_mut_ptr(), size)).ok()?;
        buffer.truncate(count);
        Some(buffer)
    }

    #[cfg(target_os = "macos")]
    unsafe fn list(fd: c_int, names: *mut c_char, size: usize) -> isize {
        unsafe { libc::flistxattr(fd, names, size, 0) }
    }
    #[cfg(target_os = "macos")]
    unsafe fn get(fd: c_int, name: *const c_char, value: *mut c_void, size: usize) -> isize {
        unsafe { libc::fgetxattr(fd, name, value, size, 0, 0) }
    }
    #[cfg(target_os = "macos")]
    unsafe fn set(fd: c_int, name: *const c_char, value: *const c_void, size: usize) {
        unsafe { libc::fsetxattr(fd, name, value, size, 0, 0) };
    }
    #[cfg(target_os = "linux")]
    unsafe fn list(fd: c_int, names: *mut c_char, size: usize) -> isize {
        unsafe { libc::flistxattr(fd, names, size) }
    }
    #[cfg(target_os = "linux")]
    unsafe fn get(fd: c_int, name: *const c_char, value: *mut c_void, size: usize) -> isize {
        unsafe { libc::fgetxattr(fd, name, value, size) }
    }
    #[cfg(target_os = "linux")]
    unsafe fn set(fd: c_int, name: *const c_char, value: *const c_void, size: usize) {
        unsafe { libc::fsetxattr(fd, name, value, size, 0) };
    }

    #[cfg(test)]
    pub(super) fn set_for_test(file: &std::fs::File, name: &str, value: &[u8]) -> bool {
        let name = CString::new(name).unwrap();
        // SAFETY: NUL-terminated name; value valid for its length.
        unsafe {
            set(
                file.as_raw_fd(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
            )
        };
        get_for_test(file, name.to_str().unwrap()).as_deref() == Some(value)
    }

    #[cfg(test)]
    pub(super) fn get_for_test(file: &std::fs::File, name: &str) -> Option<Vec<u8>> {
        let name = CString::new(name).unwrap();
        read(|buffer, size| {
            // SAFETY: NUL-terminated name; buffer null with size 0 or valid.
            unsafe { get(file.as_raw_fd(), name.as_ptr(), buffer.cast(), size) }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_reads_are_bounded_utf8_regular_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("script.vpy");
        std::fs::write(&path, "π = 3\n").unwrap();
        assert_eq!(read_source(&path).unwrap(), "π = 3\n");
        std::fs::write(&path, [0xff]).unwrap();
        assert!(
            read_source(&path)
                .unwrap_err()
                .to_string()
                .contains("UTF-8")
        );
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(DEFAULT_DISK_READ_LIMIT + 1).unwrap();
        assert!(
            read_source(&path)
                .unwrap_err()
                .to_string()
                .contains("32 MiB")
        );
        assert!(read_source(directory.path()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn source_reads_reject_pipes_and_symlinks() {
        let directory = tempfile::tempdir().unwrap();
        let pipe = directory.path().join("pipe.vpy");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            read_source(&pipe)
                .unwrap_err()
                .to_string()
                .contains("regular file")
        );
        let link = directory.path().join("link.vpy");
        std::os::unix::fs::symlink(&pipe, &link).unwrap();
        assert!(read_source(&link).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn loading_scripts_keeps_the_link_and_refuses_pipes_and_oversized_files() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let target = root.join("target.vpy");
        std::fs::write(&target, "clip = 1\n").unwrap();
        let link = root.join("link.vpy");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let (resolved, alias, source) = load_script(&link).unwrap();
        assert_eq!(resolved, target);
        assert_eq!(alias, Some(link));
        assert_eq!(source, "clip = 1\n");
        assert_eq!(load_script(&target).unwrap().1, None);

        let pipe = root.join("pipe.vpy");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        let pipe_link = root.join("pipe-link.vpy");
        std::os::unix::fs::symlink(&pipe, &pipe_link).unwrap();
        // Would block forever with an unchecked read; must fail immediately.
        assert!(load_script(&pipe).is_err());
        assert!(load_script(&pipe_link).is_err());

        let large = root.join("large.vpy");
        std::fs::File::create(&large)
            .unwrap()
            .set_len(DEFAULT_DISK_READ_LIMIT + 1)
            .unwrap();
        assert!(
            load_script(&large)
                .unwrap_err()
                .to_string()
                .contains("32 MiB")
        );
    }

    #[test]
    fn edit_undo_and_save_baselines() {
        let mut document = Document::new(7, 1, None, "original".into());
        assert!(!document.dirty("original"));
        assert!(document.dirty("edited"));
        assert!(!document.dirty("original"));
        document.did_save(PathBuf::from("/tmp/a.vpy"), "edited".into());
        assert_eq!(document.name(), "a.vpy");
        assert!(!document.dirty("edited"));
        assert!(document.dirty("newer edits during save"));
    }

    #[test]
    fn atomic_save_replaces_contents_and_leaves_no_temporary_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("script.vpy");
        std::fs::write(&path, "old").unwrap();
        let expected = DiskState::read(&path);
        assert!(matches!(
            save_atomic(&path, "new", &expected).unwrap(),
            SaveOutcome::Written
        ));
        assert_eq!(std::fs::read_to_string(path).unwrap(), "new");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn checked_save_detects_same_size_edits_even_when_timestamp_is_preserved() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("script.vpy");
        std::fs::write(&path, "old = 1").unwrap();
        let modified = path.metadata().unwrap().modified().unwrap();
        let expected = DiskState::read(&path);
        std::fs::write(&path, "new = 2").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert!(matches!(
            save_atomic(&path, "mine = 3", &expected).unwrap(),
            SaveOutcome::Conflict(_)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new = 2");
        let accepted = DiskState::read(&path);
        assert!(matches!(
            save_atomic(&path, "mine = 3", &accepted).unwrap(),
            SaveOutcome::Written
        ));
    }

    #[test]
    fn final_check_preserves_changes_after_temporary_file_was_staged() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("script.vpy");
        std::fs::write(&path, "old").unwrap();
        let expected = DiskState::read(&path);
        let mut staged = tempfile::NamedTempFile::new_in(directory.path()).unwrap();
        staged.write_all(b"mine").unwrap();
        staged.as_file().sync_all().unwrap();
        std::fs::write(&path, "external").unwrap();
        assert!(matches!(
            persist_checked(staged, &path, &expected).unwrap(),
            SaveOutcome::Conflict(_)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "external");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn final_check_honors_readonly_permissions_changed_during_staging() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("script.vpy");
        std::fs::write(&path, "old").unwrap();
        let expected = DiskState::read(&path);
        let mut staged = tempfile::NamedTempFile::new_in(directory.path()).unwrap();
        staged.write_all(b"mine").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        assert!(persist_checked(staged, &path, &expected).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "old");
    }

    #[test]
    fn missing_files_require_acknowledgment_before_recreation() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("script.vpy");
        std::fs::write(&path, "old").unwrap();
        let expected = DiskState::read(&path);
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(
            save_atomic(&path, "mine", &expected).unwrap(),
            SaveOutcome::Conflict(DiskState::Missing)
        ));
        assert!(!path.exists());
        assert!(matches!(
            save_atomic(&path, "mine", &DiskState::Missing).unwrap(),
            SaveOutcome::Written
        ));
        let mut doc = Document::new(1, 1, Some(path), "mine".into());
        doc.accept_disk(DiskState::Missing);
        assert!(doc.dirty("mine"));
    }

    #[cfg(unix)]
    #[test]
    fn checked_save_never_follows_a_replacement_symlink() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("script.vpy");
        let other = directory.path().join("other.vpy");
        std::fs::write(&path, "old").unwrap();
        std::fs::write(&other, "other").unwrap();
        let expected = DiskState::read(&path);
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&other, &path).unwrap();
        assert!(matches!(
            save_atomic(&path, "mine", &expected).unwrap(),
            SaveOutcome::Conflict(DiskState::Unavailable(_))
        ));
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "other");
        assert!(path.symlink_metadata().unwrap().file_type().is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn hard_linked_saves_keep_every_name_on_the_same_file() {
        use std::os::unix::fs::MetadataExt;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("script.vpy");
        let other = directory.path().join("other-name.vpy");
        std::fs::write(&path, "old").unwrap();
        std::fs::hard_link(&path, &other).unwrap();
        let expected = DiskState::read(&path);
        assert!(matches!(
            save_atomic(&path, "new", &expected).unwrap(),
            SaveOutcome::Written
        ));
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "new");
        assert_eq!(path.metadata().unwrap().nlink(), 2);
        assert_eq!(
            path.metadata().unwrap().ino(),
            other.metadata().unwrap().ino()
        );
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn hard_linked_saves_still_detect_external_edits() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("script.vpy");
        std::fs::write(&path, "old").unwrap();
        std::fs::hard_link(&path, directory.path().join("other-name.vpy")).unwrap();
        let expected = DiskState::read(&path);
        std::fs::write(&path, "external").unwrap();
        assert!(matches!(
            save_atomic(&path, "mine", &expected).unwrap(),
            SaveOutcome::Conflict(_)
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "external");
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn atomic_saves_keep_extended_attributes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("script.vpy");
        std::fs::write(&path, "old").unwrap();
        let name = if cfg!(target_os = "macos") {
            "com.example.vside-test"
        } else {
            "user.vside-test"
        };
        if !attributes::set_for_test(&std::fs::File::open(&path).unwrap(), name, b"tag") {
            eprintln!("skipping: filesystem does not support extended attributes");
            return;
        }
        let expected = DiskState::read(&path);
        assert!(matches!(
            save_atomic(&path, "new", &expected).unwrap(),
            SaveOutcome::Written
        ));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(
            attributes::get_for_test(&std::fs::File::open(&path).unwrap(), name).as_deref(),
            Some(&b"tag"[..])
        );
    }

    #[cfg(unix)]
    #[test]
    fn atomic_saves_keep_permissions_and_group() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("script.vpy");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        let before = path.metadata().unwrap();
        let expected = DiskState::read(&path);
        assert!(matches!(
            save_atomic(&path, "new", &expected).unwrap(),
            SaveOutcome::Written
        ));
        let after = path.metadata().unwrap();
        assert_ne!(before.ino(), after.ino());
        assert_eq!(after.permissions().mode() & 0o7777, 0o640);
        assert_eq!(after.gid(), before.gid());
    }

    #[test]
    fn alias_names_the_tab_until_save_as_moves_the_document() {
        let mut document = Document::new(1, 1, Some("/real/target.vpy".into()), "a".into());
        document.alias = Some("/work/link.vpy".into());
        assert_eq!(document.name(), "link.vpy");
        assert_eq!(document.script_path(), Some(Path::new("/work/link.vpy")));
        document.did_save("/real/target.vpy".into(), "b".into());
        assert_eq!(document.alias.as_deref(), Some(Path::new("/work/link.vpy")));
        document.did_save("/elsewhere/copy.vpy".into(), "c".into());
        assert_eq!(document.alias, None);
        assert_eq!(document.name(), "copy.vpy");
    }

    #[test]
    fn failed_save_keeps_original_state() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("missing").join("a.vpy");
        assert!(save_atomic(&path, "new", &DiskState::Missing).is_err());
        let document = Document::new(1, 1, None, "old".into());
        assert!(document.dirty("new"));
        assert!(document.path.is_none());
    }
}
