use chrononode_cli::index::sqlite::SqliteIndex;
use tempfile::TempDir;

async fn setup_index(tmp: &TempDir) -> SqliteIndex {
    let db_path = tmp.path().join("test_merge.db");
    SqliteIndex::open(&db_path).await.unwrap()
}

#[tokio::test]
async fn merge_link_insert_and_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let index = setup_index(&tmp).await;

    index
        .insert_merge_link(
            "trellis",
            42,
            "abc123",
            "luckylode",
            Some(100),
            "def456",
            "root789",
            2,
            "[\"aaa\",\"bbb\"]",
            "auxpow",
            true,
            "linked",
        )
        .await
        .unwrap();

    let rows = index.get_merge_links_by_child("trellis", 42).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, "trellis");
    assert_eq!(rows[0].1, 42);
    assert_eq!(rows[0].3, "luckylode");
    assert_eq!(rows[0].4, Some(100));
    assert_eq!(rows[0].10, 1); // parent_on_chain
    assert_eq!(rows[0].11, "linked");

    // parent_on_chain=false recorded as valid evidence (re-mark, not delete)
    index
        .mark_merge_link_parent_on_chain("trellis", 42, "luckylode", false)
        .await
        .unwrap();
    let rows = index.get_merge_links_by_child("trellis", 42).await.unwrap();
    assert_eq!(rows[0].10, 0);

    // status update
    index
        .update_merge_link_status("trellis", 42, "luckylode", "orphaned")
        .await
        .unwrap();
    let rows = index.get_merge_links_by_child("trellis", 42).await.unwrap();
    assert_eq!(rows[0].11, "orphaned");
}

#[tokio::test]
async fn merge_link_list_and_parent_lookup() {
    let tmp = TempDir::new().unwrap();
    let index = setup_index(&tmp).await;

    index
        .insert_merge_link(
            "trellis",
            7,
            "h1",
            "luckylode",
            Some(50),
            "h2",
            "root",
            1,
            "[]",
            "auxpow",
            false,
            "parsed",
        )
        .await
        .unwrap();

    let by_parent = index
        .get_merge_links_by_parent("luckylode", 50)
        .await
        .unwrap();
    assert_eq!(by_parent.len(), 1);

    let listed = index.list_merge_links(10, 0).await.unwrap();
    assert_eq!(listed.len(), 1);
}
