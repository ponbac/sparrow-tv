use std::{sync::Arc, time::Duration};

use sparrow_core::{CatalogAccess, SourceState};
use sparrow_installed_catalog::{InstalledCatalog, SourceConfigurationUpdate};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpSocket},
    time::timeout,
};

pub struct Fixture {
    catalog: Arc<InstalledCatalog>,
    _directory: TempDir,
    /// The closed port of [`open_unreachable`], held while the fixture
    /// lives.
    _closed: Option<TcpSocket>,
}

impl Fixture {
    pub fn core(&self) -> &CatalogAccess {
        self.catalog.core()
    }
}

pub async fn open(m3u: String, epg: Option<String>) -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let change = SourceConfigurationUpdate::parse(
        format!("{origin}/catalog.m3u"),
        epg.as_ref().map(|_| format!("{origin}/guide.xml")),
    )
    .unwrap();
    let replies = tokio::spawn(async move {
        for _ in 0..1 + usize::from(epg.is_some()) {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut request)
                .await
                .unwrap();
            let body = match request.split_ascii_whitespace().nth(1) {
                Some("/catalog.m3u") => &m3u,
                Some("/guide.xml") => epg.as_ref().expect("requested fixture guide is present"),
                _ => panic!("unknown fixture request"),
            };
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(headers.as_bytes()).await.unwrap();
            stream.write_all(body.as_bytes()).await.unwrap();
        }
    });
    let directory = tempfile::tempdir().unwrap();
    let catalog = InstalledCatalog::prepare(directory.path())
        .unwrap()
        .finish_open()
        .await
        .unwrap();
    let status = timeout(
        Duration::from_secs(5),
        catalog.replace_configuration(change),
    )
    .await
    .expect("synthetic Source Configuration finishes")
    .unwrap();
    assert!(status.generation().is_some(), "fixture publishes a catalog");
    timeout(Duration::from_secs(5), replies)
        .await
        .expect("fixture requests arrive")
        .expect("fixture replies complete");
    Fixture {
        catalog,
        _directory: directory,
        _closed: None,
    }
}

/// A catalog that loads `first`, and `then` on every refresh, under one
/// Source Configuration: Channel Identifiers carry across the refresh.
#[allow(dead_code, reason = "only the Home tests refresh a catalog")]
pub async fn open_refreshing(first: String, then: String) -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let mut body = first;
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut request)
                .await
                .unwrap();
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(headers.as_bytes()).await.unwrap();
            stream.write_all(body.as_bytes()).await.unwrap();
            body.clone_from(&then);
        }
    });
    let fixture = open_unconfigured().await;
    let change = SourceConfigurationUpdate::parse(format!("{origin}/catalog.m3u"), None).unwrap();
    let status = timeout(
        Duration::from_secs(5),
        fixture.catalog.replace_configuration(change),
    )
    .await
    .expect("synthetic Source Configuration finishes")
    .unwrap();
    assert!(status.generation().is_some(), "fixture publishes a catalog");
    fixture
}

/// A catalog opened on an empty device, before any Source Configuration.
#[allow(dead_code, reason = "only the Setup tests open an empty device")]
pub async fn open_unconfigured() -> Fixture {
    let directory = tempfile::tempdir().unwrap();
    let catalog = InstalledCatalog::prepare(directory.path())
        .unwrap()
        .finish_open()
        .await
        .unwrap();
    Fixture {
        catalog,
        _directory: directory,
        _closed: None,
    }
}

/// A catalog whose first M3U Source load fails because nothing listens there.
#[allow(dead_code, reason = "only the Setup tests need a failed first load")]
pub async fn open_unreachable() -> Fixture {
    // Bound and never listened on, a socket refuses every connection and
    // keeps the port from any other test that binds one, as a listener
    // bound and dropped would not: another test's server can take the
    // freed port before the load runs.
    let closed = TcpSocket::new_v4().unwrap();
    closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let origin = format!("http://{}", closed.local_addr().unwrap());
    let mut fixture = open_unconfigured().await;
    fixture._closed = Some(closed);
    let change = SourceConfigurationUpdate::parse(format!("{origin}/catalog.m3u"), None).unwrap();
    let status = timeout(
        Duration::from_secs(10),
        fixture.catalog.replace_configuration(change),
    )
    .await
    .expect("unreachable Source Configuration finishes")
    .unwrap();
    assert!(
        status.generation().is_none(),
        "nothing loads from a closed port"
    );
    fixture
}

/// A catalog whose first M3U Source load is still running: the server
/// accepts the request and never answers.
#[allow(dead_code, reason = "only the Home tests need a load in progress")]
pub async fn open_loading() -> Fixture {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let fixture = open_unconfigured().await;
    let change = SourceConfigurationUpdate::parse(format!("{origin}/catalog.m3u"), None).unwrap();
    let catalog = Arc::clone(&fixture.catalog);
    tokio::spawn(async move {
        let _ = catalog.replace_configuration(change).await;
    });
    timeout(Duration::from_secs(5), async {
        loop {
            let status = fixture.core().status();
            if status.configuration().is_configured()
                && matches!(status.m3u(), SourceState::Refreshing { .. })
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the first load starts");
    fixture
}
