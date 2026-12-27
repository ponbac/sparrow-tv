use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::Arc,
};

use sparrow_installed_catalog::{InstalledCatalog, LoggedChannel, OnAir, ViewingLine};
use tempfile::tempdir;

const FIRST: &str = concat!(
    r#"{"start":1000,"seconds":10,"channel":{"id":"ch1_1","name":"Coast \"One\"\nHD","group":"Coast"}}"#,
    "\n"
);
const LONGER: &str = "{\"start\":1000,\"seconds\":300}\n";

#[tokio::test]
async fn a_half_written_line_costs_no_other_line() {
    let directory = tempdir().unwrap();
    let catalog = open(directory.path()).await;
    let file = log_file(&catalog);
    catalog.log_viewing(begins()).await.unwrap();
    catalog.log_viewing(goes_on()).await.unwrap();
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        format!("{FIRST}{LONGER}")
    );
    let mode = fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    drop(catalog);

    // A power cut can also leave zeros where the line should be.
    for torn in [&br#"{"start":10"#[..], &[0; 40]] {
        fs::write(&file, [FIRST.as_bytes(), torn].concat()).unwrap();
        let catalog = open(directory.path()).await;
        catalog.log_viewing(goes_on()).await.unwrap();
        let expected = [FIRST.as_bytes(), torn, b"\n", LONGER.as_bytes()].concat();
        assert_eq!(fs::read(&file).unwrap(), expected);
    }
}

#[tokio::test]
async fn a_full_log_makes_room_when_a_stretch_begins() {
    let directory = tempdir().unwrap();
    let catalog = open(directory.path()).await;
    let file = log_file(&catalog);
    let old = file.with_file_name("viewing-log-v1.old.jsonl");
    let full = "\n".repeat(8 * 1024 * 1024);
    fs::write(&old, "older").unwrap();
    catalog.log_viewing(begins()).await.unwrap();
    fs::write(&file, &full).unwrap();

    catalog.log_viewing(goes_on()).await.unwrap();
    assert_eq!(fs::read_to_string(&old).unwrap(), "older");
    catalog.log_viewing(begins()).await.unwrap();
    assert!(fs::read_to_string(&old).unwrap() == full + LONGER);
    assert_eq!(fs::read_to_string(&file).unwrap(), FIRST);
}

#[tokio::test]
async fn the_log_is_not_written_through_a_link() {
    let directory = tempdir().unwrap();
    let catalog = open(directory.path()).await;
    let outside = directory.path().join("outside");
    fs::write(&outside, "").unwrap();
    symlink(&outside, log_file(&catalog)).unwrap();
    assert!(catalog.log_viewing(begins()).await.is_err());
    assert_eq!(fs::read_to_string(&outside).unwrap(), "");
}

fn begins() -> ViewingLine {
    ViewingLine {
        start: 1000,
        seconds: 10,
        on_air: Some(OnAir {
            channel: LoggedChannel {
                id: "ch1_1".into(),
                name: "Coast \"One\"\nHD".into(),
                group: "Coast".into(),
            },
            event: None,
            programme: None,
        }),
    }
}

fn goes_on() -> ViewingLine {
    ViewingLine {
        start: 1000,
        seconds: 300,
        on_air: None,
    }
}

fn log_file(catalog: &InstalledCatalog) -> PathBuf {
    catalog.private_root().join("viewing-log-v1.jsonl")
}

async fn open(directory: &Path) -> Arc<InstalledCatalog> {
    let prepared = InstalledCatalog::prepare(directory).unwrap();
    prepared.finish_open().await.unwrap()
}
