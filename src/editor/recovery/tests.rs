use super::*;

fn sample() -> Snapshot {
    Snapshot {
        active: 0,
        tabs: vec![Tab {
            path: None,
            alias: None,
            untitled: 3,
            source: Some("π = 2\n".into()),
            saved: "π = 1\n".into(),
            disk: None,
            unavailable: false,
            selection: 0..2,
            reversed: true,
            scroll: [0., -20.],
        }],
    }
}

#[test]
fn snapshot_round_trip_preserves_dirty_baselines_and_raw_bytes() {
    let mut snapshot = sample();
    snapshot.tabs.push(Tab {
        path: Some(std::env::temp_dir().join("test.vpy")),
        alias: Some(std::env::temp_dir().join("link.vpy")),
        disk: Some(DiskState::Present(Arc::from(&b"\xff\0"[..]))),
        unavailable: true,
        ..snapshot.tabs[0].clone()
    });
    let decoded = Snapshot::decode(&serde_json::to_vec(&snapshot.encode()).unwrap()).unwrap();
    assert_eq!(snapshot, decoded);
}

#[test]
fn sessions_without_aliases_still_restore() {
    let mut snapshot = sample();
    snapshot.tabs[0].path = Some(std::env::temp_dir().join("test.vpy"));
    snapshot.tabs[0].disk = Some(DiskState::Missing);
    let mut encoded = snapshot.encode();
    encoded["tabs"][0].as_object_mut().unwrap().remove("alias");
    let decoded = Snapshot::decode(&serde_json::to_vec(&encoded).unwrap()).unwrap();
    assert_eq!(decoded, snapshot);
}

#[test]
fn untitled_tabs_cannot_carry_an_alias() {
    let mut snapshot = sample();
    snapshot.tabs[0].alias = Some(std::env::temp_dir().join("link.vpy"));
    assert!(Snapshot::decode(&serde_json::to_vec(&snapshot.encode()).unwrap()).is_err());
}

#[test]
fn lock_excludes_other_instances_and_releases_on_drop() {
    let directory = tempfile::tempdir().unwrap();
    let (store, _) = Store::open(directory.path().into()).unwrap();
    assert!(Store::open(directory.path().into()).is_err());
    drop(store);
    assert!(Store::open(directory.path().into()).is_ok());
}

#[cfg(unix)]
#[test]
fn lease_releases_even_when_an_inherited_handle_stays_open() {
    let directory = tempfile::tempdir().unwrap();
    let (store, _) = Store::open(directory.path().into()).unwrap();
    // flock belongs to the open file description. A duplicate models the FD
    // retained by a concurrently forked child before close-on-exec takes effect.
    let inherited = store.lease.try_clone().unwrap();
    assert!(Store::open(directory.path().into()).is_err());
    drop(store);
    let (replacement, _) = Store::open(directory.path().into()).unwrap();
    drop(inherited);
    assert!(Store::open(directory.path().into()).is_err());
    drop(replacement);
    assert!(Store::open(directory.path().into()).is_ok());
}

#[test]
fn older_tasks_cannot_resurrect_a_closed_session() {
    let directory = tempfile::tempdir().unwrap();
    let (store, _) = Store::open(directory.path().into()).unwrap();
    let old = store.reserve();
    let final_generation = store.reserve();
    store
        .publish(final_generation, &Snapshot::default())
        .unwrap();
    store.publish(old, &sample()).unwrap();
    drop(store);
    let (_, snapshot) = Store::open(directory.path().into()).unwrap();
    assert_eq!(snapshot.unwrap(), Snapshot::default());
}

#[test]
fn snapshots_survive_reopening_and_are_private() {
    let directory = tempfile::tempdir().unwrap();
    let (store, _) = Store::open(directory.path().into()).unwrap();
    store.publish(store.reserve(), &sample()).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            store.path().metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            directory.path().metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    drop(store);
    let (_, snapshot) = Store::open(directory.path().into()).unwrap();
    assert_eq!(snapshot.unwrap(), sample());
}

#[test]
fn unknown_versions_are_preserved_instead_of_overwritten() {
    let directory = tempfile::tempdir().unwrap();
    let data = br#"{"version":999,"tabs":[]}"#;
    std::fs::write(directory.path().join("session.json"), data).unwrap();
    let (_store, snapshot) = Store::open(directory.path().into()).unwrap();
    assert!(snapshot.is_none());
    assert!(_store.startup_warning.is_some());
    let backup = std::fs::read_dir(directory.path())
        .unwrap()
        .filter_map(Result::ok)
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("session-unreadable-")
        })
        .unwrap();
    assert_eq!(std::fs::read(backup.path()).unwrap(), data);
}

#[test]
fn invalid_indices_duplicates_and_missing_baselines_are_rejected() {
    let mut value = sample().encode();
    value["active"] = json!(2);
    assert!(Snapshot::decode(&serde_json::to_vec(&value).unwrap()).is_err());
    let mut snapshot = sample();
    snapshot.tabs.push(snapshot.tabs[0].clone());
    assert!(Snapshot::decode(&serde_json::to_vec(&snapshot.encode()).unwrap()).is_err());
    let mut snapshot = sample();
    snapshot.tabs[0].path = Some(std::env::temp_dir().join("named.vpy"));
    assert!(Snapshot::decode(&serde_json::to_vec(&snapshot.encode()).unwrap()).is_err());
}

#[test]
fn escaped_output_is_bounded_and_only_our_orphan_stages_are_removed() {
    let directory = tempfile::tempdir().unwrap();
    let mut file = tempfile::tempfile().unwrap();
    let result = serde_json::to_writer(
        LimitedWriter {
            file: &mut file,
            remaining: 4,
        },
        "\0\0",
    );
    assert!(result.is_err());
    assert!(file.metadata().unwrap().len() <= 4);
    let stage = directory.path().join("session-stage-abandoned");
    let other = directory.path().join("user-file");
    std::fs::write(&stage, "incomplete").unwrap();
    std::fs::write(&other, "keep").unwrap();
    let (_store, _) = Store::open(directory.path().into()).unwrap();
    assert!(!stage.exists());
    assert_eq!(std::fs::read_to_string(other).unwrap(), "keep");
}

#[cfg(unix)]
#[test]
fn non_utf8_paths_round_trip_and_symlink_snapshots_are_rejected() {
    use std::os::unix::{ffi::OsStringExt, fs::symlink};
    let path = std::env::temp_dir().join(std::ffi::OsString::from_vec(b"script-\xff.vpy".to_vec()));
    assert_eq!(decode_path(&encode_path(&path)).unwrap(), Some(path));
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("target");
    std::fs::write(&target, "private").unwrap();
    symlink(&target, directory.path().join("session.json")).unwrap();
    assert!(Store::open(directory.path().into()).is_err());
    assert_eq!(std::fs::read_to_string(target).unwrap(), "private");
}
