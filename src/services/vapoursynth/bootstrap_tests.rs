use super::*;

#[test]
fn snapshot_bootstrap_requires_absolute_script_directory() {
    assert!(
        snapshot_bootstrap(&ScriptSnapshot {
            path: "relative.vpy".into(),
            source: "pass".into(),
        })
        .is_err()
    );
}

#[cfg(unix)]
#[test]
#[ignore = "requires installed VapourSynth/VSScript"]
fn read_only_directory_supports_real_vsscript_snapshot() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("read only π");
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(directory.join("snapshot_fixture.py"), "width = 96\n").unwrap();
    std::fs::write(directory.join("relative.txt"), "snapshot fixture").unwrap();
    let path = directory.join("source.vpy");
    let disk_source = "raise AssertionError('must evaluate the unsaved buffer')\n";
    std::fs::write(&path, disk_source).unwrap();
    let filename = serde_json::to_string(&path.to_string_lossy()).unwrap();
    let snapshot = ScriptSnapshot {
        path: path.clone(),
        source: format!(
            "import vapoursynth as vs\nimport snapshot_fixture\nassert __file__ == {filename}\nwith open('relative.txt') as f:\n    assert f.read() == 'snapshot fixture'\nvs.core.std.BlankClip(width=snapshot_fixture.width, height=64, length=1, format=vs.YUV420P8).set_output()\n"
        ),
    };
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = evaluate(&snapshot, || false);
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (environment, outputs) = result.unwrap();
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].width, 96);
    assert_eq!(
        decode_frame(&environment, 0, 0, DisplayMode::Auto)
            .unwrap()
            .width,
        96
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), disk_source);
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 3);
}

#[cfg(unix)]
#[test]
#[ignore = "requires installed VapourSynth/VSScript"]
fn symlinked_script_imports_modules_next_to_the_link() {
    let root = tempfile::tempdir().unwrap();
    let real = root.path().join("real");
    let work = root.path().join("work");
    std::fs::create_dir(&real).unwrap();
    std::fs::create_dir(&work).unwrap();
    std::fs::write(real.join("target.vpy"), "pass\n").unwrap();
    std::fs::write(work.join("symlink_neighbour.py"), "width = 80\n").unwrap();
    let link = work.join("link.vpy");
    std::os::unix::fs::symlink(real.join("target.vpy"), &link).unwrap();
    let filename = serde_json::to_string(&link.to_string_lossy()).unwrap();
    let snapshot = ScriptSnapshot {
        path: link,
        source: format!(
            "import vapoursynth as vs\nimport symlink_neighbour\nassert __file__ == {filename}\nvs.core.std.BlankClip(width=symlink_neighbour.width, height=64, length=1, format=vs.YUV420P8).set_output()\n"
        ),
    };
    let (_, outputs) = evaluate(&snapshot, || false).unwrap();
    assert_eq!(outputs[0].width, 80);
}

#[cfg(unix)]
#[test]
fn in_memory_snapshot_preserves_paths_and_restores_process_state_after_errors() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("read only \"π\"");
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(directory.join("snapshot_helper.py"), "value = 17\n").unwrap();
    std::fs::write(directory.join("relative.txt"), "from script directory").unwrap();
    let path = directory.join("source.vpy");
    std::fs::write(&path, "raise AssertionError('disk source must not run')").unwrap();
    let success = snapshot_bootstrap(&ScriptSnapshot {
        path: path.clone(),
        source: "import snapshot_helper\nassert snapshot_helper.value == 17\nwith open('relative.txt') as f:\n    assert f.read() == 'from script directory'\nseen_file = __file__\nos = None\nsys = None\n".into(),
    }).unwrap();
    let failure = snapshot_bootstrap(&ScriptSnapshot {
        path: path.clone(),
        source: "os = None\nsys = None\nraise RuntimeError('snapshot failure')\n".into(),
    })
    .unwrap();
    let test = format!(
        r#"import os as check_os
import sys as check_sys
import traceback as check_traceback
previous = check_os.getcwd()
previous_path = check_sys.path[:]
exec({success})
assert seen_file == {filename}
assert check_os.getcwd() == previous
assert check_sys.path == previous_path
assert '__vside_evaluate_snapshot' not in globals()
try:
    exec({failure})
except RuntimeError as error:
    assert str(error) == 'snapshot failure'
    frames = check_traceback.extract_tb(error.__traceback__)
    assert frames[-1].filename == {filename}
    assert frames[-1].lineno == 3
else:
    raise AssertionError('snapshot error missing')
assert check_os.getcwd() == previous
assert check_sys.path == previous_path
assert '__vside_evaluate_snapshot' not in globals()
"#,
        success = serde_json::to_string(&success).unwrap(),
        failure = serde_json::to_string(&failure).unwrap(),
        filename = serde_json::to_string(&path.to_string_lossy()).unwrap(),
    );
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = std::process::Command::new("python3")
        .args(["-I", "-B", "-c", &test])
        .output();
    std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o755)).unwrap();
    let output = match result {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Python bootstrap execution skipped: python3 not installed");
            return;
        }
        result => result.unwrap(),
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 3);
}
