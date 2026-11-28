//! Compiled directly by xtask as AppRun. No shell or extra runtime required.
use std::{env, process::Command};

fn launch() -> Result<(), Box<dyn std::error::Error>> {
    // Resolve our own location; don't trust an inherited APPDIR from another image.
    let executable = env::current_exe()?;
    let appdir = executable
        .parent()
        .ok_or("AppRun has no parent directory")?;
    let mut libraries = vec![appdir.join("usr/lib"), appdir.join("usr/lib64")];
    if let Some(existing) = env::var_os("LD_LIBRARY_PATH") {
        libraries.extend(env::split_paths(&existing).filter(|path| !path.as_os_str().is_empty()));
    }
    let mut command = Command::new(appdir.join("usr/bin/vside"));
    command
        .args(env::args_os().skip(1))
        .env("APPDIR", appdir)
        .env("LD_LIBRARY_PATH", env::join_paths(libraries)?);
    // Preserve access to host Python/VapourSynth and user scripts. In particular,
    // don't change cwd, PYTHONHOME, PYTHONPATH, or plugin discovery variables.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(command.exec().into())
    }
    #[cfg(not(unix))]
    {
        let _ = command;
        Err("AppRun requires Linux".into())
    }
}

fn main() {
    if let Err(error) = launch() {
        eprintln!("vside AppRun: {error}");
        std::process::exit(1);
    }
}
