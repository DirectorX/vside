use crate::{Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

// Open handle pins inode identity through renames and prevents inode reuse.
struct Handle(File);

impl Handle {
    fn from_path(path: &Path) -> Result<Self> {
        Ok(Self(File::open(path)?))
    }
}

impl PartialEq for Handle {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            self.0
                .metadata()
                .ok()
                .zip(other.0.metadata().ok())
                .is_some_and(|(a, b)| a.dev() == b.dev() && a.ino() == b.ino())
        }
        #[cfg(not(unix))]
        {
            let _ = (&self.0, &other.0);
            false
        }
    }
}

pub struct TempDir {
    path: PathBuf,
    kept: bool,
}

impl TempDir {
    pub fn new_in(parent: &Path, prefix: &str) -> Result<Self> {
        use std::{
            sync::atomic::{AtomicUsize, Ordering},
            time::{SystemTime, UNIX_EPOCH},
        };

        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        for _ in 0..100 {
            let name = format!(
                ".{prefix}.{}.{:x}.{}",
                std::process::id(),
                SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            );

            let path = parent.join(name);
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&path) {
                Ok(()) => return Ok(Self { path, kept: false }),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err("Could not allocate unique staging directory".into())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn keep(mut self) -> PathBuf {
        self.kept = true;
        self.path.clone()
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        if !self.kept
            && let Err(error) = fs::remove_dir_all(&self.path)
        {
            eprintln!("Could not clean {}: {error}", self.path.display());
        }
    }
}

pub fn exists(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("Inspecting {}: {error}", path.display()).into()),
    }
}

pub fn vacant(path: &Path) -> Result<()> {
    ensure(
        !exists(path)?,
        format!("Refusing to replace existing package: {}", path.display()),
    )?;
    Ok(())
}

pub fn replaceable_bundle(path: &Path) -> Result<()> {
    if exists(path)? {
        let meta = path.symlink_metadata()?;
        ensure(
            meta.is_dir() && !meta.file_type().is_symlink(),
            format!(
                "Refusing to replace non-directory or symlink bundle: {}",
                path.display()
            ),
        )?;
    }
    Ok(())
}

pub struct OutputLock {
    path: PathBuf,
    file: File,
}

impl OutputLock {
    pub fn acquire(directory: &Path) -> Result<Self> {
        let path = directory.join(".vside-package.lock");
        let file = OpenOptions::new().write(true).create_new(true).open(&path)
            .map_err(|error| format!("Locking {}: {error}. Remove stale lock only after confirming no packaging task is running", path.display()))?;
        let mut lock = Self { path, file };
        writeln!(lock.file, "{}", std::process::id())?;
        Ok(lock)
    }
}

impl Drop for OutputLock {
    fn drop(&mut self) {
        _ = fs::remove_file(&self.path);
    }
}

/// Keeps the prior app until every output has been published. Owns its staging
/// directory so failed rollback cannot accidentally delete the only old copy.
pub struct BundleSwap {
    work: Option<TempDir>,
    destination: PathBuf,
    identity: Handle,
    old_moved: bool,
    new_moved: bool,
    committed: bool,
}

impl BundleSwap {
    pub fn install(work: TempDir, destination: &Path) -> Result<Self> {
        let source = work.path().join("vside.app");
        let identity = Handle::from_path(&source)?;
        replaceable_bundle(destination)?;
        let mut swap = Self {
            work: Some(work),
            destination: destination.to_owned(),
            identity,
            old_moved: false,
            new_moved: false,
            committed: false,
        };

        if exists(destination)? {
            fs::rename(
                destination,
                swap.work.as_ref().unwrap().path().join("previous.app"),
            )?;
            swap.old_moved = true;
        }

        fs::rename(&source, destination)?;
        swap.new_moved = true;
        Ok(swap)
    }

    pub fn commit(mut self) {
        self.committed = true;
    }

    fn rollback(&self) -> Result<()> {
        if self.new_moved && exists(&self.destination)? {
            ensure(
                Handle::from_path(&self.destination)? == self.identity,
                "Bundle destination changed during rollback",
            )?;
            fs::remove_dir_all(&self.destination)?;
        }

        if self.old_moved {
            vacant(&self.destination)?;
            fs::rename(
                self.work.as_ref().unwrap().path().join("previous.app"),
                &self.destination,
            )?;
        }

        Ok(())
    }
}

impl Drop for BundleSwap {
    fn drop(&mut self) {
        if !self.committed
            && let Err(error) = self.rollback()
        {
            let preserved = self.work.take().unwrap().keep();
            eprintln!(
                "Could not restore previous bundle: {error:#}. Preserved work: {}",
                preserved.display()
            );
        }
    }
}

/// Hard links never overwrite raced-in destinations. Undo only links that still
/// refer to our inode, not files another process has replaced in the meantime.
#[derive(Default)]
pub struct PublishedFiles {
    links: Vec<(PathBuf, Handle)>,
    committed: bool,
}

impl PublishedFiles {
    pub fn link(&mut self, source: &Path, destination: &Path) -> Result<()> {
        let identity = Handle::from_path(source)?;
        fs::hard_link(source, destination).map_err(|error| {
            format!(
                "Publishing {} without overwriting: {error}",
                destination.display()
            )
        })?;
        self.links.push((destination.to_owned(), identity));
        Ok(())
    }

    pub fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for PublishedFiles {
    fn drop(&mut self) {
        if !self.committed {
            for (path, identity) in &self.links {
                if Handle::from_path(path).is_ok_and(|current| current == *identity)
                    && let Err(error) = fs::remove_file(path)
                {
                    eprintln!("Could not roll back {}: {error}", path.display());
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    fn tempdir() -> TempDir {
        TempDir::new_in(&std::env::temp_dir(), "vside-xtask-test").unwrap()
    }

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let dir = tempdir();
        let lock = OutputLock::acquire(dir.path()).unwrap();
        assert!(OutputLock::acquire(dir.path()).is_err());
        drop(lock);
        assert!(OutputLock::acquire(dir.path()).is_ok());
    }

    #[test]
    fn failed_publication_removes_only_our_partial_links() {
        let dir = tempdir();
        let source = dir.path().join("source");
        let image = dir.path().join("image");
        let sum = dir.path().join("sum");
        fs::write(&source, "new").unwrap();
        fs::write(&sum, "raced-in").unwrap();
        {
            let mut links = PublishedFiles::default();
            links.link(&source, &image).unwrap();
            assert!(links.link(&source, &sum).is_err());
        }
        assert!(!image.exists());
        assert_eq!(fs::read_to_string(&sum).unwrap(), "raced-in");
        let mut links = PublishedFiles::default();
        links.link(&source, &image).unwrap();
        fs::remove_file(&image).unwrap();
        fs::write(&image, "other process").unwrap();
        drop(links);
        assert_eq!(fs::read_to_string(image).unwrap(), "other process");
    }

    fn staged(parent: &Path) -> TempDir {
        let stage = TempDir::new_in(parent, "vside-stage-test").unwrap();
        fs::create_dir(stage.path().join("vside.app")).unwrap();
        fs::write(stage.path().join("vside.app/value"), "new").unwrap();
        stage
    }

    #[test]
    fn bundle_rollback_restores_old_and_commit_keeps_new() {
        let dir = tempdir();
        let destination = dir.path().join("vside.app");
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join("value"), "old").unwrap();
        drop(BundleSwap::install(staged(dir.path()), &destination).unwrap());
        assert_eq!(
            fs::read_to_string(destination.join("value")).unwrap(),
            "old"
        );
        BundleSwap::install(staged(dir.path()), &destination)
            .unwrap()
            .commit();
        assert_eq!(
            fs::read_to_string(destination.join("value")).unwrap(),
            "new"
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn bundle_rollback_does_not_delete_a_replaced_destination() {
        let dir = tempdir();
        let destination = dir.path().join("vside.app");
        let swap = BundleSwap::install(staged(dir.path()), &destination).unwrap();
        let preserved = swap.work.as_ref().unwrap().path().to_owned();
        fs::rename(&destination, dir.path().join("moved.app")).unwrap();
        fs::create_dir(&destination).unwrap();
        drop(swap);
        assert!(destination.is_dir());
        assert!(preserved.is_dir());
        fs::remove_dir_all(preserved).unwrap();
    }

    #[test]
    fn rejects_non_bundle_destination() {
        let dir = tempdir();
        let path = dir.path().join("vside.app");
        fs::write(&path, "user file").unwrap();
        assert!(replaceable_bundle(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "user file");
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlinks_are_occupied_and_not_replaceable() {
        let dir = tempdir();
        let path = dir.path().join("link");
        std::os::unix::fs::symlink("missing", &path).unwrap();
        assert!(vacant(&path).is_err());
        assert!(replaceable_bundle(&path).is_err());
    }
}
