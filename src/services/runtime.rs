mod profile;
pub(crate) use profile::{PROBE_ARG, Profile, probe};

const PREPARED: &str = "VSIDE_RUNTIME_PREPARED_PID";
const KEYS: [&str; 3] = [
    "VSSCRIPT_PATH",
    "PYTHONPATH",
    "VAPOURSYNTH_EXTRA_PLUGIN_PATH",
];

fn inherited(key: &str) -> Option<std::ffi::OsString> {
    if std::env::var_os(PREPARED).is_some() {
        std::env::var_os(format!("VSIDE_ORIGINAL_{key}"))
    } else {
        std::env::var_os(key)
    }
}

/// Resolve runtime environment before GUI, worker, or Python initialization.
pub fn prepare_launch() -> anyhow::Result<()> {
    match relaunch_command()? {
        Some(command) => relaunch(command),
        None => Ok(()),
    }
}

/// Replace this process in place. `exec` keeps the PID, which is what marks
/// the relaunched process as already prepared.
#[cfg(unix)]
fn relaunch(mut command: std::process::Command) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    Err(command.exec().into())
}

/// No in-place exec here. A spawned child gets a new PID, so the PID-based
/// prepared marker would relaunch forever; keep the launch environment instead.
#[cfg(not(unix))]
fn relaunch(_: std::process::Command) -> anyhow::Result<()> {
    anyhow::bail!(
        "saved VapourSynth runtime settings are not supported on this platform yet; using the launch environment"
    )
}

/// The command that relaunches vside with the saved runtime profile applied,
/// or `None` when the current process environment can be used as is.
fn relaunch_command() -> anyhow::Result<Option<std::process::Command>> {
    use std::{env, process::Command};
    let pid = std::process::id().to_string();
    if env::var(PREPARED).as_deref() == Ok(pid.as_str()) {
        return Ok(None);
    }
    let mut command = Command::new(env::current_exe()?);
    let profile =
        if env::var_os("VSIDE_USE_LAUNCH_ENV").as_deref() == Some(std::ffi::OsStr::new("1")) {
            Profile::default()
        } else {
            Profile::load()?
        };
    if !profile.configure(&mut command)? {
        return Ok(None);
    }
    for key in KEYS {
        let original = format!("VSIDE_ORIGINAL_{key}");
        if let Some(value) = inherited(key) {
            command.env(original, value);
        } else {
            command.env_remove(original);
        }
    }
    command.args(env::args_os().skip(1)).env(PREPARED, pid);
    Ok(Some(command))
}

fn automatic_library() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "macos")]
    if inherited("VSSCRIPT_PATH").is_none() {
        return macos::discover(std::env::var_os("PATH").as_deref(), macos::current_cpu());
    }
    None
}

#[cfg(any(target_os = "macos", test))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod macos {
    use std::{
        collections::HashSet,
        ffi::OsStr,
        fs::File,
        io::Read,
        path::{Path, PathBuf},
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    const ARM64: u32 = 0x0100_000c;
    const X86_64: u32 = 0x0100_0007;

    pub(super) fn current_cpu() -> u32 {
        if cfg!(target_arch = "aarch64") {
            ARM64
        } else {
            X86_64
        }
    }

    pub(super) fn discover(path: Option<&OsStr>, cpu: u32) -> Option<PathBuf> {
        let prefixes = if cpu == ARM64 {
            ["/opt/homebrew", "/usr/local"]
        } else {
            ["/usr/local", "/opt/homebrew"]
        };
        let mut commands = Vec::new();
        if let Some(path) = path {
            commands.extend(
                std::env::split_paths(path)
                    .filter(|directory| directory.is_absolute())
                    .map(|directory| directory.join("vapoursynth")),
            );
        }
        commands.extend(
            prefixes
                .iter()
                .map(|prefix| Path::new(prefix).join("bin/vapoursynth")),
        );
        let mut seen = HashSet::new();
        for command in commands {
            if command.is_file()
                && seen.insert(command.clone())
                && let Some(library) = query_cli(&command)
                && compatible(&library, cpu)
            {
                return Some(library);
            }
        }
        // Older installations have no CLI. New Homebrew wheels keep VSScript
        // inside a Python site-package, behind the stable opt symlink.
        for prefix in prefixes {
            let mut libraries = vec![
                Path::new(prefix).join("lib/libvsscript.dylib"),
                Path::new(prefix).join("lib/libvapoursynth-script.dylib"),
                Path::new(prefix).join("opt/vapoursynth/lib/libvsscript.dylib"),
                Path::new(prefix).join("opt/vapoursynth/lib/libvapoursynth-script.dylib"),
            ];
            for root in [
                Path::new(prefix).join("opt/vapoursynth/libexec/lib"),
                Path::new(prefix).join("lib"),
            ] {
                libraries.extend(python_libraries(&root));
            }
            if let Some(library) = libraries
                .into_iter()
                .find(|library| compatible(library, cpu))
            {
                return Some(library);
            }
        }
        None
    }

    fn python_libraries(root: &Path) -> Vec<PathBuf> {
        let mut directories: Vec<_> = std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("python3"))
            .map(|entry| entry.path())
            .collect();
        directories.sort();
        directories.reverse();
        directories
            .into_iter()
            .map(|directory| directory.join("site-packages/vapoursynth/libvsscript.dylib"))
            .collect()
    }

    fn query_cli(command: &Path) -> Option<PathBuf> {
        let mut child = Command::new(command)
            .arg("get-vsscript")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        return None;
                    }
                    let mut output = String::new();
                    child
                        .stdout
                        .take()?
                        .take(8192)
                        .read_to_string(&mut output)
                        .ok()?;
                    let library = PathBuf::from(output.trim());
                    return (library.is_absolute() && library.is_file()).then_some(library);
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10))
                }
                _ => {
                    _ = child.kill();
                    _ = child.wait();
                    return None;
                }
            }
        }
    }

    fn compatible(path: &Path, cpu: u32) -> bool {
        let Ok(file) = File::open(path) else {
            return false;
        };
        let mut bytes = Vec::new();
        file.take(8192).read_to_end(&mut bytes).is_ok() && supports_cpu(&bytes, cpu)
    }

    fn word(bytes: &[u8], offset: usize, little: bool) -> Option<u32> {
        let value = bytes.get(offset..offset + 4)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(value)
        } else {
            u32::from_be_bytes(value)
        })
    }

    // Inspect headers only; discovery never loads incompatible native code and
    // needs no Xcode/lipo installation on the user's machine.
    fn supports_cpu(bytes: &[u8], cpu: u32) -> bool {
        let Some(magic) = word(bytes, 0, false) else {
            return false;
        };
        match magic {
            0xfeed_face | 0xfeed_facf => word(bytes, 4, false) == Some(cpu),
            0xcefa_edfe | 0xcffa_edfe => word(bytes, 4, true) == Some(cpu),
            0xcafe_babe | 0xcafe_babf | 0xbeba_feca | 0xbfba_feca => {
                let little = matches!(magic, 0xbeba_feca | 0xbfba_feca);
                let stride = if matches!(magic, 0xcafe_babf | 0xbfba_feca) {
                    32
                } else {
                    20
                };
                let count = word(bytes, 4, little).unwrap_or(0);
                count <= 128
                    && (0..count as usize)
                        .any(|index| word(bytes, 8 + index * stride, little) == Some(cpu))
            }
            _ => false,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn thin_headers_require_matching_architecture() {
            for cpu in [ARM64, X86_64] {
                let mut header = 0xfeed_facf_u32.to_le_bytes().to_vec();
                header.extend(cpu.to_le_bytes());
                assert!(supports_cpu(&header, cpu));
                assert!(!supports_cpu(
                    &header,
                    if cpu == ARM64 { X86_64 } else { ARM64 }
                ));
            }
            assert!(!supports_cpu(b"invalid", ARM64));
        }

        #[test]
        fn universal_and_swapped_headers_are_supported() {
            for (magic, little, stride) in [
                (0xcafe_babe_u32, false, 20),
                (0xcafe_babf, false, 32),
                (0xbeba_feca, true, 20),
                (0xbfba_feca, true, 32),
            ] {
                let mut bytes = magic.to_be_bytes().to_vec();
                bytes.extend(if little {
                    2_u32.to_le_bytes()
                } else {
                    2_u32.to_be_bytes()
                });
                for cpu in [X86_64, ARM64] {
                    bytes.extend(if little {
                        cpu.to_le_bytes()
                    } else {
                        cpu.to_be_bytes()
                    });
                    bytes.resize(bytes.len() + stride - 4, 0);
                }
                assert!(supports_cpu(&bytes, ARM64));
                assert!(supports_cpu(&bytes, X86_64));
                assert!(!supports_cpu(&bytes, 7));
            }
        }

        #[test]
        fn wheel_layout_uses_stable_prefix_without_version_assumptions() {
            let directory = tempfile::tempdir().unwrap();
            let package = directory
                .path()
                .join("python3.15/site-packages/vapoursynth");
            std::fs::create_dir_all(&package).unwrap();
            let library = package.join("libvsscript.dylib");
            let mut header = 0xfeed_facf_u32.to_le_bytes().to_vec();
            header.extend(ARM64.to_le_bytes());
            std::fs::write(&library, header).unwrap();
            assert_eq!(python_libraries(directory.path()), vec![library.clone()]);
            assert!(compatible(&library, ARM64));
            assert!(!compatible(&library, X86_64));
        }
    }
}
