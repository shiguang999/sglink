// SPDX-License-Identifier: AGPL-3.0-or-later
//! Integration tests for CRUD, search, grouping and ordering.

use std::error::Error;

use sglink_devices::{DeviceError, DeviceRecord, DeviceStore, DeviceUpdate};

fn ids(records: Vec<&DeviceRecord>) -> Vec<String> {
    records
        .into_iter()
        .map(|record| record.id.clone())
        .collect()
}

// ---------------------------------------------------------------------------
// CRUD, search, grouping and ordering
// ---------------------------------------------------------------------------

#[test]
fn add_get_contains_len_and_remove() -> Result<(), Box<dyn Error>> {
    let mut store = DeviceStore::new();
    assert!(store.is_empty());
    assert_eq!(store.len(), 0);

    let added = store.add(
        DeviceRecord::new(" 621 359 144 ", " 我的手机 ")
            .with_group(" 办公 ")
            .with_trusted(true)
            .with_last_connected(100)
            .with_fingerprint(" sha256:abc ")
            .with_note(" 备用机 "),
    )?;
    assert_eq!(added.id, "621359144");
    assert_eq!(added.name, "我的手机");
    assert_eq!(added.group, "办公");
    assert!(added.trusted);
    assert_eq!(added.last_connected, Some(100));
    assert_eq!(added.fingerprint.as_deref(), Some("sha256:abc"));
    assert_eq!(added.note, "备用机");
    assert!(added.created_at.is_some());
    assert!(added.updated_at.is_some());

    assert_eq!(store.len(), 1);
    assert!(!store.is_empty());
    assert!(store.contains("621 359 144"));
    assert!(store.contains("621359144"));
    assert!(!store.contains("000000000"));
    assert_eq!(
        store.get("621 359 144").map(|record| record.name.as_str()),
        Some("我的手机")
    );
    assert!(store.get("missing").is_none());

    let removed = store.remove("621 359 144")?;
    assert_eq!(removed.id, "621359144");
    assert!(store.is_empty());
    assert!(store.get("621359144").is_none());
    Ok(())
}

#[test]
fn add_rejects_duplicates_empty_ids_and_unknown_updates() -> Result<(), Box<dyn Error>> {
    let mut store = DeviceStore::new();
    store.add(DeviceRecord::new("621359144", "原名字"))?;

    let duplicate = store.add(DeviceRecord::new("621 359 144", "新名字"));
    assert!(
        matches!(duplicate, Err(DeviceError::AlreadyExists(ref id)) if id == "621359144"),
        "unexpected: {duplicate:?}"
    );
    assert_eq!(store.len(), 1);
    assert_eq!(
        store.get("621359144").map(|record| record.name.as_str()),
        Some("原名字")
    );

    let empty = store.add(DeviceRecord::new("   ", "空 ID"));
    assert!(matches!(empty, Err(DeviceError::InvalidId)));
    assert_eq!(store.len(), 1);

    assert!(matches!(
        store.remove("nope"),
        Err(DeviceError::NotFound(id)) if id == "nope"
    ));
    assert!(matches!(
        store.update("nope", DeviceUpdate::new().trusted(true)),
        Err(DeviceError::NotFound(id)) if id == "nope"
    ));
    assert!(matches!(
        store.rename("nope", "x"),
        Err(DeviceError::NotFound(_))
    ));
    assert!(matches!(
        store.set_group("nope", "x"),
        Err(DeviceError::NotFound(_))
    ));
    assert!(matches!(
        store.set_trusted("nope", true),
        Err(DeviceError::NotFound(_))
    ));
    assert!(matches!(
        store.set_note("nope", "x"),
        Err(DeviceError::NotFound(_))
    ));
    assert!(matches!(
        store.set_fingerprint("nope", Some("x")),
        Err(DeviceError::NotFound(_))
    ));
    assert!(matches!(
        store.record_connection("   ", 1),
        Err(DeviceError::InvalidId)
    ));
    Ok(())
}

#[test]
fn upsert_inserts_replaces_and_preserves_created_at() -> Result<(), Box<dyn Error>> {
    let mut store = DeviceStore::new();
    let first = store.upsert(
        DeviceRecord::new("621 359 144", "手机")
            .with_group("办公")
            .with_trusted(true)
            .with_last_connected(10)
            .with_created_at(5)
            .with_updated_at(6),
    )?;
    assert_eq!(first.created_at, Some(5));
    assert_eq!(first.updated_at, Some(6));

    let replaced = store.upsert(
        DeviceRecord::new("621359144", "新手机")
            .with_group("家里")
            .with_last_connected(20),
    )?;
    assert_eq!(replaced.name, "新手机");
    assert_eq!(replaced.group, "家里");
    assert!(!replaced.trusted);
    assert_eq!(replaced.last_connected, Some(20));
    assert_eq!(
        replaced.created_at,
        Some(5),
        "created_at should survive a full replacement"
    );
    assert!(replaced.updated_at.is_some());
    assert_eq!(store.len(), 1);

    let inserted = store.upsert(DeviceRecord::new("870123456", "办公室"))?;
    assert!(inserted.created_at.is_some());
    assert!(inserted.updated_at.is_some());
    assert_eq!(store.len(), 2);

    let empty = store.upsert(DeviceRecord::new("", "空"));
    assert!(matches!(empty, Err(DeviceError::InvalidId)));
    Ok(())
}

#[test]
fn update_patch_renames_regroups_trusts_and_clears() -> Result<(), Box<dyn Error>> {
    let mut store = DeviceStore::new();
    store.add(
        DeviceRecord::new("621359144", "旧名字")
            .with_group("办公")
            .with_note("旧备注")
            .with_fingerprint("sha256:old")
            .with_created_at(10)
            .with_updated_at(10),
    )?;

    let updated = store.update(
        "621 359 144",
        DeviceUpdate::new()
            .name("新名字")
            .group("家里")
            .trusted(true)
            .note("新备注")
            .fingerprint("sha256:new")
            .last_connected(1234),
    )?;
    assert_eq!(updated.name, "新名字");
    assert_eq!(updated.group, "家里");
    assert!(updated.trusted);
    assert_eq!(updated.note, "新备注");
    assert_eq!(updated.fingerprint.as_deref(), Some("sha256:new"));
    assert_eq!(updated.last_connected, Some(1234));
    assert_eq!(updated.created_at, Some(10));
    assert_ne!(updated.updated_at, Some(10));

    // Blank optional strings clear them; a blank name resets to the device ID.
    let cleared = store.update(
        "621359144",
        DeviceUpdate::new()
            .name("  ")
            .group(" ")
            .note("")
            .fingerprint(""),
    )?;
    assert_eq!(cleared.name, "621359144");
    assert_eq!(cleared.group, "");
    assert_eq!(cleared.note, "");
    assert_eq!(cleared.fingerprint, None);
    assert!(cleared.trusted, "unset patch fields keep their value");

    // An empty patch is a no-op and does not bump updated_at.
    let before = cleared.updated_at;
    let unchanged = store.update("621359144", DeviceUpdate::new())?;
    assert_eq!(unchanged.updated_at, before);
    Ok(())
}

#[test]
fn convenience_mutators_and_record_connection() -> Result<(), Box<dyn Error>> {
    let mut store = DeviceStore::new();
    store.add(DeviceRecord::new("621359144", "手机"))?;

    assert_eq!(store.rename("621 359 144", "我的手机")?.name, "我的手机");
    assert_eq!(store.set_group("621359144", " 办公 ")?.group, "办公");
    assert!(store.set_trusted("621359144", true)?.trusted);
    assert!(!store.set_trusted("621359144", false)?.trusted);
    assert_eq!(store.set_note("621359144", " 备注 ")?.note, "备注");
    assert_eq!(
        store
            .set_fingerprint("621359144", Some(" sha256:abc "))?
            .fingerprint
            .as_deref(),
        Some("sha256:abc")
    );
    assert_eq!(store.set_fingerprint("621359144", None)?.fingerprint, None);

    // Updating an existing record keeps its other fields.
    let connected = store.record_connection("621 359 144", 1_700_000_000)?;
    assert_eq!(connected.name, "我的手机");
    assert_eq!(connected.group, "办公");
    assert_eq!(connected.last_connected, Some(1_700_000_000));
    assert!(connected.created_at.is_some());
    assert!(connected.updated_at.is_some());
    assert_eq!(store.len(), 1);

    // A device seen for the first time gets a minimal record.
    let fresh = store.record_connection("870 123 456", 1_700_000_100)?;
    assert_eq!(fresh.id, "870123456");
    assert_eq!(fresh.name, "870123456");
    assert_eq!(fresh.last_connected, Some(1_700_000_100));
    assert!(!fresh.trusted);
    assert_eq!(store.len(), 2);
    Ok(())
}

#[test]
fn search_matches_name_and_id_with_normalization() -> Result<(), Box<dyn Error>> {
    let mut store = DeviceStore::new();
    store.add(
        DeviceRecord::new("621 359 144", "我的手机 · Pixel 8")
            .with_group("办公")
            .with_last_connected(300),
    )?;
    store.add(
        DeviceRecord::new("870123456", "办公室电脑")
            .with_group("办公")
            .with_last_connected(200),
    )?;
    store.add(
        DeviceRecord::new("246813579", "MacBook Pro")
            .with_group("家里")
            .with_last_connected(100),
    )?;

    assert_eq!(ids(store.search("pixel")), vec!["621359144"]);
    assert_eq!(ids(store.search("PIXEL   8")), vec!["621359144"]);
    assert_eq!(ids(store.search("我的 手机")), vec!["621359144"]);
    assert_eq!(ids(store.search("621 359 144")), vec!["621359144"]);
    assert_eq!(ids(store.search("621359144")), vec!["621359144"]);
    assert_eq!(ids(store.search("macbook")), vec!["246813579"]);
    assert_eq!(ids(store.search("办公")), vec!["870123456"]);
    assert_eq!(ids(store.search("不存在")), Vec::<String>::new());
    assert_eq!(
        ids(store.search("   ")),
        vec!["621359144", "870123456", "246813579"],
        "blank query matches everything in list order"
    );
    assert_eq!(store.search("").len(), 3);

    // Group and note text are not part of the name/ID search.
    store.set_note("246813579", "家里备用机")?;
    assert!(store.search("备用机").is_empty());
    assert!(store.search("家里").is_empty());
    Ok(())
}

#[test]
fn filter_by_group_groups_and_counts() -> Result<(), Box<dyn Error>> {
    let mut store = DeviceStore::new();
    store.add(
        DeviceRecord::new("621359144", "我的手机")
            .with_group(" 办公 ")
            .with_trusted(true)
            .with_last_connected(300),
    )?;
    store.add(
        DeviceRecord::new("870123456", "办公室电脑")
            .with_group("办公")
            .with_trusted(true)
            .with_last_connected(200),
    )?;
    store.add(
        DeviceRecord::new("246813579", "MacBook Pro")
            .with_group("家里")
            .with_last_connected(100),
    )?;
    store.add(DeviceRecord::new("512908337", "客厅平板").with_trusted(true))?;

    assert_eq!(
        ids(store.filter_by_group("办公")),
        vec!["621359144", "870123456"]
    );
    assert_eq!(
        ids(store.filter_by_group(" 办公 ")),
        vec!["621359144", "870123456"]
    );
    assert_eq!(ids(store.filter_by_group("家里")), vec!["246813579"]);
    assert_eq!(ids(store.filter_by_group("")), vec!["512908337"]);
    assert_eq!(ids(store.filter_by_group("   ")), vec!["512908337"]);
    assert!(store.filter_by_group("不存在").is_empty());

    assert_eq!(store.groups(), vec!["办公".to_owned(), "家里".to_owned()]);
    assert_eq!(store.group_counts().get("办公"), Some(&2));
    assert_eq!(store.group_counts().get("家里"), Some(&1));
    assert_eq!(store.group_counts().len(), 2);
    assert_eq!(store.ungrouped_count(), 1);
    assert_eq!(store.trusted_count(), 3);
    assert_eq!(
        ids(store.trusted()),
        vec!["621359144", "870123456", "512908337"]
    );

    // Combined filter: text + group + trust.
    assert_eq!(
        ids(store.filter("手机", Some("办公"), Some(true))),
        vec!["621359144"]
    );
    assert_eq!(
        ids(store.filter("", Some("办公"), Some(false))),
        Vec::<String>::new()
    );
    assert_eq!(ids(store.filter("", None, Some(false))), vec!["246813579"]);
    assert_eq!(
        ids(store.filter("", None, None)),
        vec!["621359144", "870123456", "246813579", "512908337"]
    );
    assert_eq!(
        ids(store.filter("pixel", Some("家里"), None)),
        Vec::<String>::new()
    );
    Ok(())
}

#[test]
fn list_orders_by_last_connected_then_name() -> Result<(), Box<dyn Error>> {
    let mut store = DeviceStore::new();
    store.add(DeviceRecord::new("111111111", "Zeta").with_last_connected(100))?;
    store.add(DeviceRecord::new("222222222", "alpha").with_last_connected(300))?;
    store.add(DeviceRecord::new("333333333", "Beta").with_last_connected(300))?;
    store.add(DeviceRecord::new("444444444", "Gamma"))?;
    store.add(DeviceRecord::new("555555555", "delta"))?;

    assert_eq!(
        ids(store.list()),
        vec![
            "222222222",
            "333333333",
            "111111111",
            "555555555",
            "444444444"
        ]
    );

    // A newer connection moves a record to the top.
    store.record_connection("444444444", 400)?;
    assert_eq!(
        ids(store.list()),
        vec![
            "444444444",
            "222222222",
            "333333333",
            "111111111",
            "555555555"
        ]
    );

    store.record_connection("555555555", 500)?;
    assert_eq!(
        ids(store.list()),
        vec![
            "555555555",
            "444444444",
            "222222222",
            "333333333",
            "111111111"
        ]
    );
    Ok(())
}
