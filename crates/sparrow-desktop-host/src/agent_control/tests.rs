use sparrow_guide_session::{FollowsCounts, FollowsDiagnostics, HubDiagnostics};
use sparrow_tv_guide::{
    follows_list::FollowsListFocus,
    home::{CarrierPosition, HomeDiagnostics, HomeFocus, HomeRow, HomeState},
};
use tokio::{io::AsyncBufReadExt, net::TcpListener};

use super::*;

const TOKEN: &str = "socket-contract-test-token";
/// Invented markers for a saved Hub, which no response may carry.
const HUB_HOST: &str = "hub-private-marker.example.invalid";
const HUB_TOKEN: &str = "hub-token-private-marker";

#[test]
fn config_requires_a_private_local_socket_and_printable_token() {
    let runtime = tempfile::tempdir_in("/var/tmp").unwrap();
    let outside = tempfile::tempdir_in("/var/tmp").unwrap();
    let symlink = runtime.path().join("escape");
    std::os::unix::fs::symlink(outside.path(), &symlink).unwrap();
    let runtime_dir = Some(runtime.path());
    let socket = runtime.path().join("agent.sock");
    let valid = |socket, token: &str| {
        Config {
            socket,
            token: token.into(),
        }
        .valid(runtime_dir)
    };
    assert!(valid(socket.clone(), TOKEN));
    assert!(valid("/tmp/sparrow-agent.sock".into(), TOKEN));
    for rejected in [
        PathBuf::from("agent.sock"),
        runtime.path().join("../agent.sock"),
        outside.path().join("agent.sock"),
        symlink.join("agent.sock"),
        runtime.path().join("a".repeat(MAX_SOCKET_PATH_BYTES)),
    ] {
        assert!(!valid(rejected, TOKEN));
    }
    for rejected in [
        "short",
        "sixteen characters",
        "0123456789abcdef\n",
        &"x".repeat(129),
    ] {
        assert!(!valid(socket.clone(), rejected));
    }
}

#[test]
fn socket_contract_with_a_catalog_and_playback_runner() {
    let root = tempfile::tempdir().unwrap();
    let playback = Arc::new(DesktopPlayback::new(
        sparrow_installed_playback::noop_screen_wake(),
    ));
    let catalog = Arc::new(Catalog::new(Some(playback.clone())));
    save_hub(&root.path().join("data"));
    catalog.start(root.path().join("data"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    runtime.block_on(async {
        let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", http.local_addr().unwrap());
        // A private source marker must never reach any Agent Control response.
        let playlist = format!(
            "#EXTM3U\n#EXTINF:-1 tvg-id=\"c1\" group-title=\"Coast\",Coral Sound\n{base}/private-playback-source.ts\n\
             #EXTINF:-1 tvg-id=\"c2\" group-title=\"Coast\",Coral Sound Plus\n{base}/second.ts\n"
        );
        let fixture = tokio::spawn(serve_catalog(http, playlist));
        let seed = catalog.seed_fixture(format!("{base}/catalog"), format!("{base}/guide")).unwrap();
        assert!(timeout(Duration::from_secs(5), seed).await.unwrap().unwrap());
        let runner = catalog.runner().unwrap();
        let mut updates = runner.subscribe();
        let (ui, mut intents) = mpsc::channel(MAX_CONNECTIONS);
        let socket = root.path().join("agent.sock");
        let config = Config { socket: socket.clone(), token: TOKEN.into() };
        assert!(config.valid(Some(root.path())));
        let (shutdown, closing) = oneshot::channel();
        let server = tokio::spawn(serve(config, Dispatcher::new(catalog.clone(), playback, ui), closing));
        timeout(Duration::from_secs(2), async {
            while UnixStream::connect(&socket).await.is_err() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }).await.unwrap();

        assert_eq!(std::fs::metadata(&socket).unwrap().mode() & 0o777, 0o600);
        assert_eq!(rpc(&socket, "incorrect-token!", json!({"_tag": "ping"})).await,
            json!({"ok": false, "error": {"_tag": "unauthenticated"}}));
        assert_eq!(rpc(&socket, TOKEN, json!({"_tag": "ping", "extra": true})).await,
            json!({"ok": false, "error": {"_tag": "invalid-request"}}));
        let mut oversized = UnixStream::connect(&socket).await.unwrap();
        oversized.write_all(&vec![b'x'; MAX_REQUEST_BYTES]).await.unwrap();
        assert_eq!(response(oversized).await,
            json!({"ok": false, "error": {"_tag": "invalid-request"}}));
        assert_eq!(rpc(&socket, TOKEN, json!({"_tag": "ping"})).await,
            json!({"ok": true, "result": {"_tag": "pong", "ready": false}}));
        assert_eq!(rpc(&socket, TOKEN, json!({"_tag": "search", "term": "Coral"})).await,
            json!({"ok": true, "result": {"_tag": "channels", "channels": [
                {"name": "Coral Sound", "group": "Coast"},
                {"name": "Coral Sound Plus", "group": "Coast"}
            ]}}));
        assert_eq!(rpc(&socket, TOKEN, json!({"_tag": "tune", "term": "Coral"})).await,
            json!({"ok": false, "error": {"_tag": "ambiguous-channel",
                "names": ["Coral Sound", "Coral Sound Plus"]}}));

        let tune = start_rpc(&socket, TOKEN, json!({"_tag": "tune", "term": "  CORAL  SOUND  "})).await;
        accept(&mut intents).await.commit(|command| runner.commands().try_send(command).is_ok());
        assert_eq!(response(tune).await,
            json!({"ok": true, "result": {"_tag": "tuned", "name": "Coral Sound"}}));
        // With no shown window, the actual runner records the selected Channel
        // without contacting its Playback Source.
        timeout(Duration::from_secs(2), updates.wait_for(|state| state.selected.is_some()))
            .await.unwrap().unwrap();
        // The saved Hub is unchecked once its settings are read: without a
        // shown window, the start-up check never runs. The Follows are ready,
        // and empty, once their file has been looked for.
        let snapshot = timeout(Duration::from_secs(2), async {
            loop {
                let snapshot = rpc(&socket, TOKEN, json!({"_tag": "snapshot"})).await;
                let guide = &snapshot["result"]["guide"];
                if guide["hub"]["state"] != "loading" && guide["follows"]["state"] != "loading" {
                    break snapshot;
                }
            }
        })
        .await
        .unwrap();
        // The CLI test parses this same file, so the CLI schema and this
        // producer cannot drift apart.
        let expected: Value = serde_json::from_str(include_str!(
            "../../../../app/src/features/agent-control/agent-control-snapshot.json"
        ))
        .unwrap();
        assert_eq!(snapshot, expected);
        assert_private(&snapshot.to_string(), &base);
        assert!(!snapshot["result"]["guide"].to_string().contains("Coral"));

        let tune = start_rpc(&socket, TOKEN, json!({"_tag": "tune", "term": "Coral Sound Plus"})).await;
        let superseded = accept(&mut intents).await;
        let stop = start_rpc(&socket, TOKEN, json!({"_tag": "stop"})).await;
        accept(&mut intents).await.commit(|command| runner.commands().try_send(command).is_ok());
        superseded.commit(|_| panic!("stop must cancel a tune that has not committed"));
        assert_eq!(response(stop).await, json!({"ok": true, "result": {"_tag": "stopped"}}));
        assert_eq!(response(tune).await, json!({"ok": false, "error": {"_tag": "timeout"}}));
        let stopped = rpc(&socket, TOKEN, json!({"_tag": "snapshot"})).await;
        assert_eq!(stopped,
            json!({"ok": true, "result": {"_tag": "snapshot", "channelName": null,
                "diagnostics": null, "guide": expected["result"]["guide"]}}));
        assert_private(&stopped.to_string(), &base);

        shutdown.send(()).unwrap();
        server.await.unwrap().unwrap();
        assert!(!socket.exists());
        fixture.abort();
        fixture.await.ok();
    });
}

/// A whole response holds neither a Playback Source nor the Hub's host or
/// token.
fn assert_private(response: &str, base: &str) {
    for private in ["private-playback-source", base, HUB_HOST, HUB_TOKEN] {
        assert!(!response.contains(private), "{private}");
    }
}

/// What the Guide diagnostic says of saved Follows and a saved Hub, as a
/// running catalog reports them, is counts and names only: never a
/// Follow's text, nor the Hub's host or token.
#[test]
fn the_guide_diagnostic_holds_no_follow_or_hub_text() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    save_hub(&data);
    save_follows(&data);
    let catalog = Catalog::new(None);
    catalog.start(data);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (hub, follows) = runtime.block_on(async {
        let read = async {
            loop {
                let (hub, follows) = (catalog.hub_diagnostics(0), catalog.follows_diagnostics());
                if hub.state != "loading" && follows.state == "ready" {
                    break (hub, follows);
                }
                sleep(Duration::from_millis(10)).await;
            }
        };
        timeout(Duration::from_secs(5), read).await.unwrap()
    });
    let guide = guide_json(&GuideDiagnostics::default(), hub, follows);
    // The saved Hub and its Follows are what the diagnostic read.
    assert_eq!(guide["hub"]["state"], "unchecked");
    assert_eq!(guide["hub"]["follows"], "waiting");
    assert_eq!(
        guide["follows"],
        json!({"state": "ready", "teams": 1, "phrases": 1, "records": 2, "waiting": 2})
    );
    let text = guide.to_string();
    for private in [FOLLOW_TEAM, FOLLOW_PHRASE, "Marker", HUB_HOST, HUB_TOKEN] {
        assert!(!text.contains(private), "{private} in {text}");
    }
}

/// Invented markers for saved Follows, which no response may carry.
const FOLLOW_TEAM: &str = "Alpha FC Marker";
const FOLLOW_PHRASE: &str = "Orbit Cup Marker";

/// Saves a followed team and title, waiting for the Hub.
fn save_follows(data: &std::path::Path) {
    use sparrow_core::{FollowState, FollowTarget, FollowText};

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let catalog = sparrow_installed_catalog::InstalledCatalog::prepare(data)
            .unwrap()
            .finish_open()
            .await
            .unwrap();
        catalog.load_follows().await.unwrap();
        for target in [
            FollowTarget::Team(FollowText::stored(FOLLOW_TEAM).unwrap()),
            FollowTarget::Phrase(FollowText::stored(FOLLOW_PHRASE).unwrap()),
        ] {
            let now = "2026-12-08T09:00:00Z".parse().unwrap();
            let written = catalog.set_follow(target, FollowState::Active, now);
            assert!(written.await.is_ok());
        }
    });
}

fn save_hub(data: &std::path::Path) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let catalog = sparrow_installed_catalog::InstalledCatalog::prepare(data)
            .unwrap()
            .finish_open()
            .await
            .unwrap();
        let address = format!("https://{HUB_HOST}");
        let draft = sparrow_installed_catalog::HubDraft::filled(None, &address, HUB_TOKEN);
        let settings = sparrow_installed_catalog::HubSettings::from_draft(None, &draft).unwrap();
        let stored = sparrow_installed_catalog::StoredHub::new(settings);
        #[expect(
            clippy::disallowed_methods,
            reason = "a saved Hub is seeded before the app starts"
        )]
        let saved = catalog.save_hub_settings(stored).await;
        assert!(saved.is_ok());
    });
}

#[test]
fn the_guide_object_names_home_and_its_focus() {
    const OFF: HubDiagnostics = HubDiagnostics {
        state: "off",
        contact_age_seconds: None,
        sports: 0,
        sharing: false,
        sent_age_seconds: None,
        read_age_seconds: None,
        follows: "none",
        follows_age_seconds: None,
        follows_counts: FollowsCounts {
            over: 0,
            other: 0,
            unresolved: 0,
            unkept: 0,
            unreadable: 0,
            unrepresentable: 0,
        },
    };
    const LOADING: FollowsDiagnostics = FollowsDiagnostics {
        state: "loading",
        teams: 0,
        phrases: 0,
        records: 0,
        waiting: 0,
    };
    const NO_COUNTS: &str =
        r#"{"over":0,"other":0,"unresolved":0,"unkept":0,"unreadable":0,"unrepresentable":0}"#;
    let no_counts: Value = serde_json::from_str(NO_COUNTS).unwrap();
    let home = GuideDiagnostics {
        screen: "home",
        home: HomeDiagnostics {
            state: HomeState::Ready,
            rows: [1, 4, 0, 3, 2],
            focus: HomeFocus::More {
                row: HomeRow::NextUp,
                index: 2,
            },
            carriers: None,
            history: "ready",
            channel: Some(7),
            sports: 0,
            followed: 2,
        },
        focus: None,
        channel: Some(7),
        ..GuideDiagnostics::default()
    };
    assert_eq!(
        guide_json(&home, OFF, LOADING),
        json!({
            "screen": "home", "homeState": "ready", "focus": "home:nextUp:2:more", "channel": 7,
            "rows": {"forYou": 1, "watched": 4, "startedRecently": 0, "nextUp": 3, "later": 2},
            "history": "ready", "followed": 2,
            "hub": {
                "state": "off", "contactAgeSeconds": null, "sports": 0,
                "sharing": false, "sentAgeSeconds": null, "readAgeSeconds": null,
                "follows": "none", "followsAgeSeconds": null, "followsCounts": no_counts,
            },
            "follows": {"state": "loading", "teams": 0, "phrases": 0, "records": 0, "waiting": 0},
        })
    );
    let ready = FollowsDiagnostics {
        state: "ready",
        teams: 3,
        phrases: 1,
        records: 5,
        waiting: 2,
    };
    assert_eq!(
        guide_json(&home, OFF, ready)["follows"],
        json!({"state": "ready", "teams": 3, "phrases": 1, "records": 5, "waiting": 2})
    );
    let connected = HubDiagnostics {
        state: "ok",
        contact_age_seconds: Some(180),
        sports: 3,
        sharing: true,
        sent_age_seconds: Some(42),
        read_age_seconds: Some(7),
        follows: "over",
        follows_age_seconds: Some(9),
        follows_counts: FollowsCounts {
            over: 1,
            other: 2,
            unresolved: 3,
            unkept: 4,
            unreadable: 5,
            unrepresentable: 6,
        },
    };
    assert_eq!(
        guide_json(&home, connected, LOADING)["hub"],
        json!({
            "state": "ok", "contactAgeSeconds": 180, "sports": 3,
            "sharing": true, "sentAgeSeconds": 42, "readAgeSeconds": 7,
            "follows": "over", "followsAgeSeconds": 9,
            "followsCounts": {
                "over": 1, "other": 2, "unresolved": 3, "unkept": 4, "unreadable": 5,
                "unrepresentable": 6,
            },
        })
    );
    let sheet = GuideDiagnostics {
        home: HomeDiagnostics {
            carriers: Some(CarrierPosition::Member(1, 0)),
            ..home.home
        },
        ..home
    };
    assert_eq!(
        guide_json(&sheet, OFF, LOADING)["focus"],
        "home:carriers:1:0"
    );
    let follow = GuideDiagnostics {
        home: HomeDiagnostics {
            carriers: Some(CarrierPosition::Follow(1)),
            ..home.home
        },
        ..home
    };
    assert_eq!(
        guide_json(&follow, OFF, LOADING)["focus"],
        "home:carriers:follow:1"
    );
    // The list of Follows over the Sources sheet names its focus by index;
    // cli.test.ts parses these same names.
    for (focus, name) in [
        (FollowsListFocus::Row(3), "follows:row:3"),
        (FollowsListFocus::Close, "follows:close"),
    ] {
        let list = GuideDiagnostics {
            follows: Some(focus),
            ..home
        };
        assert_eq!(guide_json(&list, OFF, LOADING)["focus"], name);
    }
    let guide = GuideDiagnostics {
        screen: "guide",
        focus: Some("Channel"),
        channel: Some(4),
        ..home
    };
    assert_eq!(guide_json(&guide, OFF, LOADING)["focus"], "Channel");
}

async fn accept(intents: &mut mpsc::Receiver<Intent>) -> Intent {
    timeout(Duration::from_secs(2), intents.recv())
        .await
        .unwrap()
        .unwrap()
}

async fn serve_catalog(http: TcpListener, playlist: String) {
    loop {
        let (stream, _) = http.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        let mut request = String::new();
        stream.read_line(&mut request).await.unwrap();
        let body = if request.starts_with("GET /catalog ") {
            &playlist
        } else {
            "<?xml version=\"1.0\"?><tv><channel id=\"c1\"><display-name>Coral Sound</display-name></channel></tv>"
        };
        loop {
            let mut line = String::new();
            if stream.read_line(&mut line).await.unwrap() == 0 || line == "\r\n" {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    }
}

async fn start_rpc(socket: &Path, token: &str, request: Value) -> UnixStream {
    let mut stream = UnixStream::connect(socket).await.unwrap();
    let line = format!("{}\n", json!({ "token": token, "request": request }));
    stream.write_all(line.as_bytes()).await.unwrap();
    stream
}

async fn response(stream: UnixStream) -> Value {
    let mut line = String::new();
    timeout(
        Duration::from_secs(2),
        BufReader::new(stream).read_line(&mut line),
    )
    .await
    .unwrap()
    .unwrap();
    serde_json::from_str(&line).unwrap()
}

async fn rpc(socket: &Path, token: &str, request: Value) -> Value {
    response(start_rpc(socket, token, request).await).await
}
