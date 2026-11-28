use anyhow::{Context as _, Result, ensure};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use vapoursynth::{prelude::*, vsscript::Environment};

pub(crate) const PROBE_ARG: &str = "--vside-test-runtime";

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Profile {
    pub environment: Option<PathBuf>,
    pub library: Option<PathBuf>,
    pub modules: Vec<PathBuf>,
    pub plugins: Vec<PathBuf>,
}

fn path() -> Result<PathBuf> {
    Ok(crate::settings::settings_path()?.with_file_name("vapoursynth.json"))
}

impl Profile {
    pub(crate) fn load() -> Result<Self> {
        let file = match fs::File::open(path()?) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        let data: Value = serde_json::from_reader(file.take(64 * 1024))?;
        ensure!(data.is_object(), "Invalid VapourSynth settings");
        Ok(Self {
            environment: serde_json::from_value(data["environment"].clone())?,
            library: serde_json::from_value(data["library"].clone())?,
            modules: data
                .get("modules")
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default(),
            plugins: data
                .get("plugins")
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default(),
        })
    }

    pub(crate) fn save(&self) -> Result<()> {
        self.resolve()?;
        let path = path()?;
        let parent = path.parent().context("Missing preferences directory")?;
        fs::create_dir_all(parent)?;
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(
            &mut staged,
            &json!({
                "environment": self.environment, "library": self.library,
                "modules": self.modules, "plugins": self.plugins,
            }),
        )?;
        staged.persist(path)?;
        Ok(())
    }

    pub(crate) fn validate(&self) -> Result<()> {
        self.resolve().map(|_| ())
    }

    fn resolve(&self) -> Result<(Option<PathBuf>, Vec<PathBuf>)> {
        for directory in self.modules.iter().chain(&self.plugins) {
            ensure!(
                directory.is_absolute() && directory.is_dir(),
                "Folder not found: {}",
                directory.display()
            );
        }
        let site = self.environment.as_deref().map(site_packages).transpose()?;
        let library = if let Some(library) = &self.library {
            ensure!(
                library.is_absolute() && library.is_file(),
                "VSScript library not found: {}",
                library.display()
            );
            Some(library.clone())
        } else {
            site.as_deref().and_then(wheel_library)
        };
        let modules = self.modules.iter().cloned().chain(site).collect();
        Ok((library, modules))
    }

    pub(super) fn configure(&self, command: &mut Command) -> Result<bool> {
        let (library, modules) = self.resolve()?;
        let library = library.or_else(super::automatic_library);
        let changed = library.is_some()
            || !modules.is_empty()
            || !self.plugins.is_empty()
            || env::var_os(super::PREPARED).is_some();
        for key in super::KEYS {
            if let Some(value) = super::inherited(key) {
                command.env(key, value);
            } else {
                command.env_remove(key);
            }
        }
        if let Some(library) = library {
            command.env("VSSCRIPT_PATH", library);
        }
        for (key, paths) in [
            ("PYTHONPATH", modules.as_slice()),
            ("VAPOURSYNTH_EXTRA_PLUGIN_PATH", self.plugins.as_slice()),
        ] {
            if !paths.is_empty() {
                let inherited = super::inherited(key);
                let mut combined = paths.to_vec();
                if let Some(inherited) = inherited {
                    for path in env::split_paths(&inherited).filter(|p| !p.as_os_str().is_empty()) {
                        if !combined.contains(&path) {
                            combined.push(path);
                        }
                    }
                }
                command.env(key, env::join_paths(combined)?);
            }
        }
        Ok(changed)
    }

    pub(crate) fn test(&self) -> Result<String> {
        let mut command = Command::new(env::current_exe()?);
        self.configure(&mut command)?;
        let mut log = tempfile::tempfile()?;
        let mut child = command
            .arg(PROBE_ARG)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log.try_clone()?)
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(15);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(25))
                }
                result => {
                    _ = child.kill();
                    _ = child.wait();
                    result?;
                    anyhow::bail!("VapourSynth setup test timed out after 15 seconds");
                }
            }
        };
        use std::io::{Seek, SeekFrom};
        log.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        log.take(16 * 1024).read_to_end(&mut bytes)?;
        let output = String::from_utf8_lossy(&bytes);
        let output = output.trim();
        ensure!(
            status.success(),
            "VapourSynth test failed ({status}): {output}"
        );
        Ok(output.to_owned())
    }
}

fn site_packages(root: &Path) -> Result<PathBuf> {
    ensure!(
        root.is_absolute() && root.join("pyvenv.cfg").is_file(),
        "Not a Python virtual environment: {}",
        root.display()
    );
    let mut sites: Vec<_> = ["lib", "lib64"]
        .into_iter()
        .flat_map(|dir| fs::read_dir(root.join(dir)).into_iter().flatten())
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("python3."))
        .map(|entry| entry.path().join("site-packages"))
        .filter(|path| path.is_dir())
        .collect();
    sites.sort();
    sites.dedup_by(|a, b| a.canonicalize().ok() == b.canonicalize().ok());
    ensure!(
        sites.len() == 1,
        "Expected one Python site-packages folder in {}",
        root.display()
    );
    Ok(sites.remove(0))
}

fn wheel_library(site: &Path) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(target_os = "macos") {
        &["libvsscript.dylib", "libvapoursynth-script.dylib"]
    } else {
        &[
            "libvsscript.so",
            "libvapoursynth-script.so",
            "libvapoursynth-script.so.0",
        ]
    };
    names
        .iter()
        .map(|name| site.join("vapoursynth").join(name))
        .find(|path| path.is_file())
}

pub(crate) fn probe() -> Result<String> {
    let library = env::var("VSSCRIPT_PATH").unwrap_or_else(|_| "System loader (automatic)".into());
    let api = API::get().with_context(|| {
        format!(
            "Cannot load VSScript ({library}). Check the library and Python architecture ({})",
            env::consts::ARCH
        )
    })?;
    let mut script = Environment::new().context("Could not initialize embedded Python")?;
    script.eval_script(r#"
import sys
import vapoursynth as vs
vs.core.std.BlankClip(width=16, height=16, length=1).set_output()
_vside_probe = f'Python {sys.version.split()[0]}\nPython module: {vs.__file__}\nPlugins: ' + ', '.join(sorted(p.namespace for p in vs.core.plugins()))
"#).context("Could not import VapourSynth or create a test clip; check the Python environment")?;
    let (node, _) = script.get_output(0)?;
    node.get_frame(0)
        .map_err(|error| anyhow::anyhow!("Could not render test frame: {error}"))?;
    let mut map = OwnedMap::new(api);
    script.get_variable("_vside_probe", &mut map)?;
    let details = std::str::from_utf8(map.get_data("_vside_probe")?)?;
    Ok(format!(
        "Test frame rendered.\nVSScript: {library}\n{details}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_wheel_in_venv_without_running_its_python() {
        let root = tempfile::tempdir().unwrap();
        let site = root.path().join("lib/python3.15/site-packages");
        fs::create_dir_all(site.join("vapoursynth")).unwrap();
        fs::write(root.path().join("pyvenv.cfg"), "").unwrap();
        let profile = Profile {
            environment: Some(root.path().into()),
            ..Profile::default()
        };
        assert_eq!(profile.resolve().unwrap(), (None, vec![site.clone()]));
        let library = site.join("vapoursynth").join(if cfg!(target_os = "macos") {
            "libvsscript.dylib"
        } else {
            "libvsscript.so"
        });
        fs::write(&library, "").unwrap();
        assert_eq!(profile.resolve().unwrap(), (Some(library), vec![site]));
    }
}
