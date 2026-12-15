//! Tests of the `catalog` commands (see `src/commands/catalog.rs`).

use std::collections::BTreeMap;

use serde_json::{json, Value};
use skopos_core::catalog::folders::{CatalogFolder, CatalogFolders};

use super::cluster::{alpha_connected, audit_lines, call_ok};
use crate::support::Setup;

fn folder(id: &str, name: &str, parent: Option<&str>) -> CatalogFolder {
    CatalogFolder {
        id: id.to_string(),
        name: name.to_string(),
        parent: parent.map(str::to_string),
    }
}

/// `catalog_folders`'s answer, its folders sorted by id.
fn tree(answer: Value) -> CatalogFolders {
    let mut tree: CatalogFolders = serde_json::from_value(answer).expect("a folder tree");
    tree.folders.sort_by(|a, b| a.id.cmp(&b.id));
    tree
}

#[tokio::test]
async fn the_folder_tree_is_the_callers_own() {
    let (server, _kube, alice, _record, _socket) = alpha_connected(Setup::new()).await;

    let team = call_ok(
        &server,
        &alice,
        "catalog_folder_create",
        json!({ "parent": null, "name": "Team" }),
    )
    .await;
    let team: CatalogFolder = serde_json::from_value(team).expect("a folder");
    assert_eq!(team, folder("folder-1", "Team", None));
    let ops = call_ok(
        &server,
        &alice,
        "catalog_folder_create",
        json!({ "parent": null, "name": "Ops" }),
    )
    .await;
    assert_eq!(ops["id"], json!("folder-2"), "{ops}");
    for (command, body) in [
        (
            "catalog_folder_rename",
            json!({ "id": "folder-1", "name": "Platform" }),
        ),
        (
            "catalog_folder_move",
            json!({ "id": "folder-2", "parent": "folder-1" }),
        ),
        (
            "catalog_cluster_place",
            json!({ "cluster": "alpha", "folder": "folder-2" }),
        ),
    ] {
        assert_eq!(
            call_ok(&server, &alice, command, body).await,
            Value::Null,
            "{command}"
        );
    }
    let placed = BTreeMap::from([("alpha".to_string(), "folder-2".to_string())]);
    assert_eq!(
        tree(call_ok(&server, &alice, "catalog_folders", json!({})).await),
        CatalogFolders {
            folders: vec![
                folder("folder-1", "Platform", None),
                folder("folder-2", "Ops", Some("folder-1")),
            ],
            placements: placed.clone(),
        }
    );

    // A deleted folder's subfolders and clusters move to its parent.
    assert_eq!(
        call_ok(
            &server,
            &alice,
            "catalog_folder_delete",
            json!({ "id": "folder-1" })
        )
        .await,
        Value::Null
    );
    assert_eq!(
        tree(call_ok(&server, &alice, "catalog_folders", json!({})).await),
        CatalogFolders {
            folders: vec![folder("folder-2", "Ops", None)],
            placements: placed,
        }
    );

    // Another person of the same group has their own tree.
    let (bob, _) = server.create_session("bob", &["team-a"]).await;
    assert_eq!(
        tree(call_ok(&server, &bob, "catalog_folders", json!({})).await),
        CatalogFolders::default()
    );
    assert!(
        audit_lines(&server, "command")
            .iter()
            .all(|line| line["command"] == json!("cluster_connect")),
        "a folder change writes no audit line"
    );
}

#[tokio::test]
async fn a_registry_list_has_no_sync_warnings() {
    let (server, _kube, alice, _record, _socket) = alpha_connected(Setup::new()).await;
    assert_eq!(
        call_ok(&server, &alice, "catalog_warnings", json!({})).await,
        json!([])
    );
}

#[test]
fn every_desktop_command_is_registered_or_left_out() {
    super::cluster::assert_complete(
        "catalog",
        include_str!("../../../../skopos-app/src/commands/catalog.rs"),
        skopos_server::commands::catalog::register,
        skopos_server::commands::catalog::LEFT_OUT,
    );
}
