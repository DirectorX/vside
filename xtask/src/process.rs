use crate::{Result, ensure};
use std::{
    io::Read,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

static CANCELLED: AtomicBool = AtomicBool::new(false);

pub fn install_signal_handler() -> Result {
    #[cfg(unix)]
    {
        // POSIX libc is already linked by std. Handler only performs a lock-free
        // atomic store; cleanup runs on the main thread, never inside a signal.
        unsafe extern "C" {
            fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
        }

        extern "C" fn cancelled(_: i32) {
            CANCELLED.store(true, Ordering::Relaxed);
        }

        for number in [1, 2, 15] {
            // SAFETY: valid POSIX signals and a process-lifetime C handler.
            ensure(
                unsafe { signal(number, cancelled) } != usize::MAX,
                "Could not install signal handler",
            )?;
        }
    }

    Ok(())
}

pub fn check_cancelled() -> Result {
    ensure(!CANCELLED.load(Ordering::Relaxed), "Task interrupted")
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            _ = self.0.kill();
            _ = self.0.wait();
        }
    }
}

pub fn run(command: &mut Command) -> Result {
    execute(command, false).map(|_| ())
}

pub fn capture(command: &mut Command) -> Result<String> {
    Ok(String::from_utf8(execute(command, true)?)?)
}

fn execute(command: &mut Command, capture: bool) -> Result<Vec<u8>> {
    check_cancelled()?;

    let description = format!("{command:?}");

    eprintln!("+ {description}");
    command.stderr(Stdio::inherit()).stdout(if capture {
        Stdio::piped()
    } else {
        Stdio::inherit()
    });

    let mut running = Running(
        command
            .spawn()
            .map_err(|error| format!("Starting {description}: {error}"))?,
    );

    let reader = running.0.stdout.take().map(|mut stdout| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes).map(|_| bytes)
        })
    });

    let status = loop {
        check_cancelled()?;
        if let Some(status) = running.0.try_wait()? {
            break status;
        }
        thread::sleep(Duration::from_millis(20));
    };

    let output = match reader {
        Some(reader) => reader.join().map_err(|_| "stdout reader panicked")??,
        None => Vec::new(),
    };

    ensure(
        status.success(),
        format!("{description} exited with {status}"),
    )?;

    Ok(output)
}
