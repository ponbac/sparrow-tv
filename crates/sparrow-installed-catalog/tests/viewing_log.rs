use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    sync::Arc,
};

use sparrow_installed_catalog::{
    ChosenFrom, HomeLine, HomeLogItem, HomeLogRow, HomeShown, InstalledCatalog, LoggedChannel,
    LoggedEvent, OnAir, ViewingLine,
};
use tempfile::tempdir;

const FIRST: &str = concat!(
    r#"{"start":1000,"seconds":10,"from":"home","channel":{"id":"ch1_1","name":"Coast \"One\"\nHD","group":"Coast"}}"#,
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
async fn visits_to_home_have_a_log_of_their_own() {
    let directory = tempdir().unwrap();
    let catalog = open(directory.path()).await;
    let event = LoggedEvent {
        start: 2000,
        end: 9000,
        title: "Relay".into(),
        sides: Vec::new(),
        competition: None,
        other_squad: false,
        dedicated: None,
    };
    let channel = LoggedChannel {
        id: "ch1_1".into(),
        name: "Coast One".into(),
        group: "Coast".into(),
    };
    let visit = HomeLine {
        start: 1000,
        seconds: 7,
        shown: vec![
            HomeShown {
                row: HomeLogRow::Live,
                place: 0,
                large: true,
                chosen: vec!["ch1_2".into()],
                item: HomeLogItem::Event { event },
            },
            HomeShown {
                row: HomeLogRow::Channels,
                place: 3,
                large: false,
                chosen: Vec::new(),
                item: HomeLogItem::Channel {
                    channel,
                    programme: None,
                },
            },
        ],
    };
    catalog.log_home(visit).await.unwrap();
    assert!(!log_file(&catalog).exists());
    let file = catalog.private_root().join("home-log-v1.jsonl");
    assert_eq!(
        fs::read_to_string(file).unwrap(),
        concat!(
            r#"{"start":1000,"seconds":7,"shown":["#,
            r#"{"row":"live","place":0,"large":true,"chosen":["ch1_2"],"event":"#,
            r#"{"start":2000,"end":9000,"title":"Relay","sides":[],"competition":null,"other_squad":false}},"#,
            r#"{"row":"channels","place":3,"channel":{"id":"ch1_1","name":"Coast One","group":"Coast"}}]}"#,
            "\n"
        )
    );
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
        from: Some(ChosenFrom::Home),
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
        from: None,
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
