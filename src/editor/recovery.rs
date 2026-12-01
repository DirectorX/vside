//! Private session snapshots. File locking excludes other app instances; generation
//! checks and a serialized publisher prevent stale background writes after close.
use crate::editor::document::DiskState;
use anyhow::{Context, Result, bail, ensure};
use gpui_kit::Global;
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

const MAX_SNAPSHOT_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Tab {
    pub path: Option<PathBuf>,
    /// Symlinked path the file was opened through (`Document::alias`).
    pub alias: Option<PathBuf>,
    pub untitled: usize,
    // None means reopen the file from disk after a successful normal Quit.
    pub source: Option<String>,
    pub saved: String,
    pub disk: Option<DiskState>,
    pub unavailable: bool,
    pub selection: std::ops::Range<usize>,
    pub reversed: bool,
    pub scroll: [f32; 2],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub active: usize,
    pub tabs: Vec<Tab>,
}

pub struct Recovery {
    pub store: Arc<Store>,
    pub pending: Option<Snapshot>,
}
impl Global for Recovery {}
pub struct StartupIssue(pub String);
impl Global for StartupIssue {}

pub struct Store {
    directory: PathBuf,
    lease: File,
    generation: AtomicU64,
    publisher: Mutex<()>,
    pub startup_warning: Option<String>,
}

impl Drop for Store {
    fn drop(&mut self) {
        // A concurrently spawned child can retain this open file description
        // until exec. Closing only our FD would leave its flock held in the child.
        if let Err(error) = self.lease.unlock() {
            eprintln!("Could not release session storage lock: {error}");
        }
    }
}

impl Store {
    pub fn open(directory: PathBuf) -> Result<(Arc<Self>, Option<Snapshot>)> {
        std::fs::create_dir_all(&directory)?;
        ensure!(
            !directory.symlink_metadata()?.file_type().is_symlink(),
            "Recovery directory is a symlink"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
        }
        let lease_path = directory.join("session.lock");
        if let Ok(metadata) = lease_path.symlink_metadata() {
            ensure!(
                metadata.is_file() && !metadata.file_type().is_symlink(),
                "Unsafe recovery lock"
            );
        }
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lease = options.open(lease_path)?;
        lease
            .try_lock()
            .context("Session storage is already in use by another vside process")?;
        let mut store = Self {
            directory,
            lease,
            generation: AtomicU64::new(0),
            publisher: Mutex::new(()),
            startup_warning: None,
        };
        let path = store.path();
        let snapshot = match path.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
            Ok(metadata) => {
                ensure!(
                    metadata.is_file() && !metadata.file_type().is_symlink(),
                    "Unsafe recovery snapshot"
                );
                let decoded = (|| {
                    ensure!(
                        metadata.len() <= MAX_SNAPSHOT_BYTES,
                        "Recovery snapshot exceeds 256 MiB"
                    );
                    use std::io::Read;
                    let mut bytes = Vec::new();
                    File::open(&path)?
                        .take(MAX_SNAPSHOT_BYTES + 1)
                        .read_to_end(&mut bytes)?;
                    ensure!(
                        bytes.len() as u64 <= MAX_SNAPSHOT_BYTES,
                        "Recovery snapshot exceeds 256 MiB"
                    );
                    Snapshot::decode(&bytes)
                })();
                match decoded {
                    Ok(snapshot) => Some(snapshot),
                    Err(error) => {
                        // Never silently overwrite an unreadable or unknown-version session.
                        let backup = tempfile::Builder::new()
                            .prefix("session-unreadable-")
                            .suffix(".json")
                            .tempfile_in(&store.directory)?;
                        std::fs::rename(&path, backup.path())?;
                        let (_, backup_path) = backup.keep()?;
                        let warning = format!(
                            "Could not restore session: {error}; preserved at {}",
                            backup_path.display()
                        );
                        eprintln!("{warning}");
                        store.startup_warning = Some(warning);
                        None
                    }
                }
            }
        };
        // Only our staging files are disposable, and only while holding the lease.
        for entry in std::fs::read_dir(&store.directory)? {
            let entry = entry?;
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("session-stage-")
                && entry.file_type()?.is_file()
            {
                std::fs::remove_file(entry.path())?;
            }
        }
        Ok((Arc::new(store), snapshot))
    }

    fn path(&self) -> PathBuf {
        self.directory.join("session.json")
    }

    pub fn reserve(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn publish(&self, generation: u64, snapshot: &Snapshot) -> Result<()> {
        let _guard = self
            .publisher
            .lock()
            .map_err(|_| anyhow::anyhow!("Recovery publisher failed"))?;
        if generation != self.generation.load(Ordering::SeqCst) {
            return Ok(());
        }
        let text_bytes = snapshot
            .tabs
            .iter()
            .try_fold(0_u64, |size, tab| {
                size.checked_add(tab.source.as_ref().map_or(0, |text| text.len() as u64))
                    .and_then(|size| size.checked_add(tab.saved.len() as u64))
                    .and_then(|size| {
                        size.checked_add(match &tab.disk {
                            Some(DiskState::Present(bytes)) => bytes.len() as u64,
                            _ => 0,
                        })
                    })
            })
            .context("Recovery snapshot is too large")?;
        ensure!(
            text_bytes <= MAX_SNAPSHOT_BYTES,
            "Recovery snapshot exceeds 256 MiB; save scripts to disk"
        );
        let mut staged = tempfile::Builder::new()
            .prefix("session-stage-")
            .tempfile_in(&self.directory)?;
        serde_json::to_writer(
            LimitedWriter {
                file: staged.as_file_mut(),
                remaining: MAX_SNAPSHOT_BYTES,
            },
            &snapshot.encode(),
        )?;
        ensure!(
            staged.as_file().metadata()?.len() <= MAX_SNAPSHOT_BYTES,
            "Recovery snapshot exceeds 256 MiB; save scripts to disk"
        );
        staged.flush()?;
        staged.as_file().sync_all()?;
        if generation != self.generation.load(Ordering::SeqCst) {
            return Ok(());
        }
        staged.persist(self.path()).map_err(|error| error.error)?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}

struct LimitedWriter<'a> {
    file: &'a mut File,
    remaining: u64,
}
impl Write for LimitedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() as u64 > self.remaining {
            return Err(std::io::Error::other(
                "Recovery snapshot exceeds 256 MiB; save scripts to disk",
            ));
        }
        let count = self.file.write(bytes)?;
        self.remaining -= count as u64;
        Ok(count)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

pub fn directory() -> Result<PathBuf> {
    if let Some(directory) = std::env::var_os("VSIDE_RECOVERY_DIR") {
        let directory = PathBuf::from(directory);
        ensure!(
            directory.is_absolute(),
            "VSIDE_RECOVERY_DIR must be absolute"
        );
        return Ok(directory);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is unavailable")?;
    ensure!(home.is_absolute(), "HOME must be absolute");
    #[cfg(target_os = "macos")]
    return Ok(home.join("Library/Application Support/vside/recovery"));
    #[cfg(not(target_os = "macos"))]
    Ok(std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| home.join(".local/state"))
        .join("vside/recovery"))
}

fn bytes(value: &Value) -> Result<Vec<u8>> {
    if let Some(text) = value.as_str() {
        return Ok(text.as_bytes().to_vec());
    }
    let hex = value["hex"].as_str().context("Expected bytes")?.as_bytes();
    ensure!(hex.len().is_multiple_of(2), "Invalid hex bytes");
    let digit = |byte: u8| -> Result<u8> {
        match byte {
            b'0'..=b'9' => Ok(byte - b'0'),
            b'a'..=b'f' => Ok(byte - b'a' + 10),
            _ => bail!("Invalid hex digit"),
        }
    };
    hex.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok(digit(pair[0])? * 16 + digit(pair[1])?))
        .collect()
}
fn encoded_bytes(bytes: &[u8]) -> Value {
    match std::str::from_utf8(bytes) {
        Ok(text) => json!(text),
        Err(_) => {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let mut hex = String::with_capacity(bytes.len() * 2);
            for &byte in bytes {
                hex.push(HEX[(byte >> 4) as usize] as char);
                hex.push(HEX[(byte & 15) as usize] as char);
            }
            json!({"hex": hex})
        }
    }
}
fn encode_path(path: &Path) -> Value {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        encoded_bytes(path.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    {
        json!(path.to_str())
    }
}
fn decode_path(value: &Value) -> Result<Option<PathBuf>> {
    if value.is_null() {
        return Ok(None);
    }
    #[cfg(unix)]
    let path = {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(bytes(value)?))
    };
    #[cfg(not(unix))]
    let path = PathBuf::from(value.as_str().context("Invalid path")?);
    ensure!(path.is_absolute(), "Relative recovery path");
    Ok(Some(path))
}
fn encode_disk(disk: &Option<DiskState>) -> Value {
    match disk {
        None => Value::Null,
        Some(DiskState::Missing) => json!({"kind": "missing"}),
        Some(DiskState::Unavailable(reason)) => json!({"kind": "unavailable", "reason": reason}),
        Some(DiskState::Present(data)) => json!({"kind": "present", "data": encoded_bytes(data)}),
    }
}
fn decode_disk(value: &Value) -> Result<Option<DiskState>> {
    if value.is_null() {
        return Ok(None);
    }
    Ok(Some(match value["kind"].as_str() {
        Some("missing") => DiskState::Missing,
        Some("unavailable") => {
            DiskState::Unavailable(value["reason"].as_str().context("Missing reason")?.into())
        }
        Some("present") => DiskState::Present(bytes(&value["data"])?.into()),
        _ => bail!("Invalid disk baseline"),
    }))
}
fn number(value: &Value) -> Result<usize> {
    usize::try_from(value.as_u64().context("Missing index")?).context("Invalid index")
}
impl Snapshot {
    fn encode(&self) -> Value {
        json!({ "version": 1, "active": self.active, "tabs": self.tabs.iter().map(|tab| {
            json!({ "path": tab.path.as_deref().map(encode_path),
                "alias": tab.alias.as_deref().map(encode_path), "untitled": tab.untitled,
                "source": tab.source, "saved": tab.saved, "disk": encode_disk(&tab.disk),
                "unavailable": tab.unavailable, "selection": [tab.selection.start, tab.selection.end],
                "reversed": tab.reversed, "scroll": tab.scroll })
        }).collect::<Vec<_>>() })
    }
    fn decode(data: &[u8]) -> Result<Self> {
        let value: Value = serde_json::from_slice(data)?;
        ensure!(
            value["version"].as_u64() == Some(1),
            "Unknown recovery version"
        );
        let entries = value["tabs"].as_array().context("Missing tabs")?;
        ensure!(entries.len() <= 4096, "Too many recovered tabs");
        let mut tabs = Vec::with_capacity(entries.len());
        let mut paths = std::collections::HashSet::new();
        let mut untitled = std::collections::HashSet::new();
        for entry in entries {
            let path = decode_path(&entry["path"])?;
            // Optional: sessions written before aliases existed have no key.
            let alias = entry.get("alias").map_or(Ok(None), decode_path)?;
            ensure!(
                path.is_some() || alias.is_none(),
                "Untitled tab has an alias"
            );
            let index = number(&entry["untitled"])?;
            ensure!(index < usize::MAX, "Invalid untitled counter");
            if let Some(path) = &path {
                ensure!(paths.insert(path.clone()), "Duplicate recovered path");
            } else {
                ensure!(
                    index > 0 && index < usize::MAX && untitled.insert(index),
                    "Invalid untitled identity"
                );
            }
            let source = match &entry["source"] {
                Value::Null if path.is_some() => None,
                Value::String(text) => Some(text.clone()),
                _ => bail!("Missing recovered source"),
            };
            let disk = decode_disk(&entry["disk"])?;
            ensure!(
                path.is_some() || disk.is_none(),
                "Untitled tab has a file baseline"
            );
            ensure!(
                source.is_none() || path.is_none() || disk.is_some(),
                "Missing named disk baseline"
            );
            let selection = number(&entry["selection"][0])?..number(&entry["selection"][1])?;
            ensure!(selection.start <= selection.end, "Invalid selection");
            let mut scroll = [0.; 2];
            for (i, offset) in scroll.iter_mut().enumerate() {
                *offset = entry["scroll"][i].as_f64().context("Invalid scroll")? as f32;
                ensure!(offset.is_finite(), "Invalid scroll");
            }
            tabs.push(Tab {
                path,
                alias,
                untitled: index,
                source,
                saved: entry["saved"]
                    .as_str()
                    .context("Missing saved baseline")?
                    .into(),
                disk,
                unavailable: entry["unavailable"]
                    .as_bool()
                    .context("Missing availability")?,
                selection,
                reversed: entry["reversed"].as_bool().context("Missing direction")?,
                scroll,
            });
        }
        let active = number(&value["active"])?;
        ensure!(active < tabs.len().max(1), "Invalid active tab");
        Ok(Self { tabs, active })
    }
}

#[cfg(test)]
mod tests;
