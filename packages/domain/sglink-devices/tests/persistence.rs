// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for persistence, corrupt input, versions and atomic writes.

mod common;

use std::error::Error;
use std::fs;
use std::io;
use std::path::Path;

use common::TempDir;
use sglink_devices::{
    DEVICES_FILE_NAME, DeviceError, DeviceRecord, DeviceStore, STORE_VERSION, devices_path,
};

fn directory_names(dir: &Path) -> Result<Vec<String>, Box<dyn Error>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 file name"))?;
        names.push(name);
    }
    names.sort();
    Ok(names)
}

#[test]
fn missing_file_loads_as_empty_and_save_creates_parent_directories() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("missing")?;
    let config_dir = dir.join("nested").join("config");
    let path = devices_path(&config_dir);
    assert_eq!(
        path.file_name().and_then(|name| name.to_str()),
        Some(DEVICES_FILE_NAME)
    );
    assert!(!path.exists());

    let mut store = DeviceStore::load_from_dir(&config_dir)?;
    assert!(store.is_empty());
    assert_eq!(store.path(), Some(path.as_path()));

    store.add(DeviceRecord::new("621 359 144", "我的手机"))?;
    store.save()?;
    assert!(
        path.exists(),
        "save should create missing parent directories"
    );

    let reloaded = DeviceStore::load(&path)?;
    assert_eq!(reloaded.len(), 1);
    assert_eq!(
        reloaded.get("621359144").map(|record| record.name.as_str()),
        Some("我的手机")
    );
    assert_eq!(reloaded.path(), Some(path.as_path()));
    Ok(())
}

#[test]
fn save_and_load_round_trip_preserves_all_fields() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("roundtrip")?;
    let path = dir.join("devices.json");

    let mut store = DeviceStore::new();
    store.add(
        DeviceRecord::new("621 359 144", "我的手机 · Pixel 8")
            .with_group("办公")
            .with_trusted(true)
            .with_last_connected(1_766_000_300)
            .with_fingerprint("sha256:deadbeef")
            .with_note("主力机")
            .with_created_at(1_700_000_000)
            .with_updated_at(1_766_000_300),
    )?;
    store.add(
        DeviceRecord::new("870123456", "办公室电脑")
            .with_group("办公")
            .with_trusted(true)
            .with_last_connected(1_766_000_200),
    )?;
    store.add(DeviceRecord::new("246813579", "MacBook Pro").with_last_connected(1_766_000_100))?;
    store.add(DeviceRecord::new("512908337", "客厅平板"))?;

    store.save_to(&path)?;
    assert_eq!(
        store.path(),
        None,
        "save_to must not rebind an unbound store"
    );
    assert!(path.exists());

    let raw = fs::read_to_string(&path)?;
    let json: serde_json::Value = serde_json::from_str(&raw)?;
    assert_eq!(json["version"].as_u64(), Some(u64::from(STORE_VERSION)));
    let devices = json["devices"]
        .as_array()
        .ok_or("devices must be an array")?;
    assert_eq!(devices.len(), 4);
    let stored_ids: Vec<&str> = devices
        .iter()
        .filter_map(|device| device["id"].as_str())
        .collect();
    assert_eq!(
        stored_ids,
        vec!["246813579", "512908337", "621359144", "870123456"],
        "records are written in canonical ID order"
    );
    let phone = devices
        .iter()
        .find(|device| device["id"] == "621359144")
        .ok_or("phone record missing from file")?;
    assert_eq!(phone["name"], "我的手机 · Pixel 8");
    assert_eq!(phone["group"], "办公");
    assert_eq!(phone["trusted"], true);
    assert_eq!(phone["last_connected"], 1_766_000_300);
    assert_eq!(phone["fingerprint"], "sha256:deadbeef");
    assert_eq!(phone["note"], "主力机");
    assert_eq!(phone["created_at"], 1_700_000_000);
    assert_eq!(phone["updated_at"], 1_766_000_300);

    let reloaded = DeviceStore::load(&path)?;
    assert_eq!(reloaded.len(), 4);
    assert_eq!(reloaded.path(), Some(path.as_path()));
    let original: Vec<DeviceRecord> = store.list().into_iter().cloned().collect();
    let loaded: Vec<DeviceRecord> = reloaded.list().into_iter().cloned().collect();
    assert_eq!(loaded, original);
    assert_eq!(reloaded.groups(), vec!["办公".to_owned()]);
    assert_eq!(reloaded.trusted_count(), 2);
    assert_eq!(reloaded.ungrouped_count(), 2);

    // A second save via the bound path produces the same document.
    reloaded.save()?;
    assert_eq!(fs::read_to_string(&path)?, raw);
    Ok(())
}

#[test]
fn load_accepts_missing_version_legacy_aliases_and_normalizes() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("legacy")?;
    let path = dir.join("devices.json");
    let legacy = r#"{
        "devices": [
            {
                "device_id": " BD9 360 3B6 ",
                "alias": " 旧电脑 ",
                "group": " 办公 ",
                "trusted": true,
                "last_seen": 1700000000,
                "fingerprint": "  ",
                "note": " 旧备注 ",
                "future_field": {"kept": false}
            },
            {"id": "621 359 144", "name": "   "}
        ]
    }"#;
    fs::write(&path, legacy)?;
    let store = DeviceStore::load(&path)?;
    assert_eq!(store.len(), 2);

    let legacy_record = store.get("BD9 360 3B6").ok_or("legacy record missing")?;
    assert_eq!(legacy_record.id, "bd93603b6");
    assert_eq!(legacy_record.name, "旧电脑");
    assert_eq!(legacy_record.group, "办公");
    assert!(legacy_record.trusted);
    assert_eq!(legacy_record.last_connected, Some(1_700_000_000));
    assert_eq!(legacy_record.fingerprint, None);
    assert_eq!(legacy_record.note, "旧备注");

    let unnamed = store.get("621359144").ok_or("unnamed record missing")?;
    assert_eq!(unnamed.name, "621359144");

    // Unknown fields are ignored; saving writes the canonical schema.
    store.save()?;
    let raw = fs::read_to_string(&path)?;
    assert!(!raw.contains("future_field"));
    assert!(raw.contains("\"version\": 1"));
    Ok(())
}

#[test]
fn corrupt_json_is_reported_and_left_untouched() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("corrupt")?;
    let path = dir.join("devices.json");

    for (label, contents) in [
        ("truncated json", "{\"version\": 1, \"devices\": ["),
        ("empty file", ""),
        ("wrong top-level shape", "[]"),
        ("devices not an array", "{\"version\": 1, \"devices\": {}}"),
        (
            "version wrong type",
            "{\"version\": \"1\", \"devices\": []}",
        ),
    ] {
        fs::write(&path, contents)?;
        let error = DeviceStore::load(&path)
            .err()
            .ok_or_else(|| format!("{label}: expected an error"))?;
        assert!(
            matches!(error, DeviceError::Corrupt { .. }),
            "{label}: unexpected error: {error:?}"
        );
        assert_eq!(
            fs::read_to_string(&path)?,
            contents,
            "{label}: load must not modify the file"
        );
    }
    Ok(())
}

#[test]
fn invalid_records_and_duplicate_ids_are_rejected() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("invalid")?;
    let path = dir.join("devices.json");

    fs::write(&path, r#"{"version":1,"devices":[{"name":"没有 ID"}]}"#)?;
    let error = DeviceStore::load(&path)
        .err()
        .ok_or("missing id should fail")?;
    assert!(
        matches!(error, DeviceError::InvalidRecord { index: 1, .. }),
        "unexpected: {error:?}"
    );

    fs::write(
        &path,
        r#"{"version":1,"devices":[{"id":"621 359 144"},{"id":"621359144"}]}"#,
    )?;
    let error = DeviceStore::load(&path)
        .err()
        .ok_or("duplicate ids should fail")?;
    assert!(
        matches!(error, DeviceError::DuplicateId(ref id) if id == "621359144"),
        "unexpected: {error:?}"
    );
    Ok(())
}

#[test]
fn newer_version_is_rejected_before_records_are_interpreted() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("version")?;
    let path = dir.join("devices.json");

    fs::write(
        &path,
        r#"{"version": 2, "devices": [{"id": "621359144", "future_shape": true}]}"#,
    )?;
    let error = DeviceStore::load(&path)
        .err()
        .ok_or("version 2 should fail")?;
    assert!(
        matches!(
            error,
            DeviceError::UnsupportedVersion {
                found: 2,
                supported: STORE_VERSION,
                ..
            }
        ),
        "unexpected: {error:?}"
    );

    fs::write(&path, r#"{"version": 0, "devices": []}"#)?;
    let error = DeviceStore::load(&path)
        .err()
        .ok_or("version 0 should fail")?;
    assert!(
        matches!(error, DeviceError::UnsupportedVersion { found: 0, .. }),
        "unexpected: {error:?}"
    );

    // Missing version is treated as the current version for hand-written files.
    fs::write(&path, r#"{"devices": []}"#)?;
    let store = DeviceStore::load(&path)?;
    assert!(store.is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// Atomic writes and path binding
// ---------------------------------------------------------------------------

#[test]
fn atomic_save_leaves_no_temp_files_and_replaces_existing_file() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("atomic")?;
    let path = dir.join("devices.json");

    let mut store = DeviceStore::new();
    store.add(DeviceRecord::new("621359144", "第一版"))?;
    store.save_to(&path)?;

    assert_eq!(
        directory_names(dir.path())?,
        vec!["devices.json".to_owned()],
        "save must not leave temporary files"
    );
    let first_raw = fs::read_to_string(&path)?;
    assert!(first_raw.contains("第一版"));

    store.rename("621359144", "第二版")?;
    store.add(DeviceRecord::new("870123456", "新设备"))?;
    store.save_to(&path)?;

    assert_eq!(
        directory_names(dir.path())?,
        vec!["devices.json".to_owned()],
        "overwriting must not leave temporary files"
    );
    let second_raw = fs::read_to_string(&path)?;
    assert!(second_raw.contains("第二版"));
    assert!(second_raw.contains("870123456"));

    let reloaded = DeviceStore::load(&path)?;
    assert_eq!(reloaded.len(), 2);
    assert_eq!(
        reloaded.get("621359144").map(|record| record.name.as_str()),
        Some("第二版")
    );
    assert_eq!(
        reloaded.get("870123456").map(|record| record.name.as_str()),
        Some("新设备")
    );
    Ok(())
}

#[test]
fn failed_save_removes_temp_file_and_keeps_existing_target_state() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("failed")?;
    let target = dir.join("devices.json");
    // Make the destination a non-empty directory so the final rename fails.
    fs::create_dir(&target)?;
    fs::write(target.join("sentinel"), b"keep")?;

    let mut store = DeviceStore::new();
    store.add(DeviceRecord::new("621359144", "手机"))?;
    let error = store
        .save_to(&target)
        .err()
        .ok_or("saving over a directory should fail")?;
    assert!(
        matches!(error, DeviceError::Io { .. }),
        "unexpected error: {error:?}"
    );
    assert!(
        target.join("sentinel").exists(),
        "existing destination must be untouched"
    );
    assert_eq!(fs::read(target.join("sentinel"))?, b"keep");
    assert_eq!(
        directory_names(dir.path())?,
        vec!["devices.json".to_owned()],
        "failed save must clean up its temporary file"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn failed_save_keeps_previous_file_intact() -> Result<(), Box<dyn Error>> {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new("readonly")?;
    let path = dir.join("devices.json");
    let mut store = DeviceStore::new();
    store.add(DeviceRecord::new("621359144", "手机"))?;
    store.save_to(&path)?;
    let before = fs::read(&path)?;

    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555))?;
    let mut updated = DeviceStore::load(&path)?;
    updated.rename("621359144", "改名")?;
    let save_result = updated.save();

    // Root (or a filesystem that ignores mode bits) can still write; detect
    // that case and skip the failure assertions instead of failing spuriously.
    let probe_written = fs::write(dir.join("probe"), b"x").is_ok();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755))?;

    if probe_written {
        let _ = fs::remove_file(dir.join("probe"));
        save_result?;
        assert!(fs::read_to_string(&path)?.contains("改名"));
    } else {
        let error = save_result
            .err()
            .ok_or("read-only directory should reject the save")?;
        assert!(
            matches!(error, DeviceError::Io { .. }),
            "unexpected error: {error:?}"
        );
        assert_eq!(
            fs::read(&path)?,
            before,
            "previous archive must remain intact"
        );
        assert!(!dir.join("probe").exists());
    }
    Ok(())
}

#[test]
fn unbound_save_errors_and_set_path_binds() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("bind")?;
    let path = dir.join("devices.json");
    let mut store = DeviceStore::new();
    assert_eq!(store.path(), None);

    let error = store.save().err().ok_or("unbound save should fail")?;
    assert!(
        matches!(error, DeviceError::NoPath),
        "unexpected: {error:?}"
    );

    store.set_path(path.clone());
    assert_eq!(store.path(), Some(path.as_path()));
    store.add(DeviceRecord::new("621359144", "手机"))?;
    store.save()?;
    assert!(path.exists());
    Ok(())
}

#[test]
fn empty_store_saves_valid_empty_document() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("empty")?;
    let path = dir.join("devices.json");
    let store = DeviceStore::new();
    store.save_to(&path)?;

    let raw = fs::read_to_string(&path)?;
    let json: serde_json::Value = serde_json::from_str(&raw)?;
    assert_eq!(json["version"].as_u64(), Some(u64::from(STORE_VERSION)));
    assert_eq!(json["devices"].as_array().map(Vec::len), Some(0));
    assert!(DeviceStore::load(&path)?.is_empty());
    Ok(())
}

#[test]
fn utf8_bom_is_accepted() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("bom")?;
    let path = dir.join("devices.json");
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(
        r#"{"version":1,"devices":[{"id":"621359144","name":"手机"}]}"#.as_bytes(),
    );
    fs::write(&path, bytes)?;
    let store = DeviceStore::load(&path)?;
    assert_eq!(store.len(), 1);
    Ok(())
}

#[test]
fn save_to_dir_uses_devices_json_and_load_from_dir_reads_it() -> Result<(), Box<dyn Error>> {
    let dir = TempDir::new("dir")?;
    let config_dir = dir.join("config");
    let mut store = DeviceStore::new();
    store.add(DeviceRecord::new("621359144", "手机"))?;
    store.save_to_dir(&config_dir)?;

    let path = devices_path(&config_dir);
    assert_eq!(
        path.file_name().and_then(|name| name.to_str()),
        Some(DEVICES_FILE_NAME)
    );
    assert!(path.exists());
    assert_eq!(store.path(), None, "save_to_dir must not rebind the store");

    let reloaded = DeviceStore::load_from_dir(&config_dir)?;
    assert_eq!(reloaded.len(), 1);
    assert_eq!(reloaded.path(), Some(path.as_path()));
    Ok(())
}
