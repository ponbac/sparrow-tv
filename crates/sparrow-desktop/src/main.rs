#![forbid(unsafe_code)]
#[cfg(all(feature = "hot", not(debug_assertions)))]
compile_error!("the hot feature is for `just dev-desktop`; build releases without it");

use sparrow_desktop_host::{DesktopPlayback, DesktopScreenWake, agent_control, updater};
use sparrow_guide_rune::{Guide, HOST, HostEvent, UpdateCommand};
use sparrow_guide_session::{FormFactor, catalog::Catalog};
use std::{env, path::PathBuf, process::ExitCode, sync::Arc};
use tokio::sync::mpsc;
mod playback;

const USAGE: &str =
    "Usage: sparrow-desktop [--data-dir DIRECTORY | --fixture] [--snap FILE --size WIDTHxHEIGHT]
    Click, scroll or use the arrow keys. Enter selects. Escape goes back.
    /, Ctrl+F or Ctrl+K focuses search, F toggles fullscreen, Space pauses, M mutes, G returns to the Guide.
    --fixture uses a temporary data directory and the loopback Shield fixture on port 18108.";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), &'static str> {
    let mut args = env::args_os().skip(1).peekable();
    let (root, fixture) = match args.peek().and_then(|v| v.to_str()) {
        Some("--help" | "-h") => {
            println!("{USAGE}");
            return Ok(());
        }
        Some("--version" | "-V") => {
            println!("Zippa {}", updater::product_version());
            return Ok(());
        }
        Some("--fixture") => {
            args.next();
            let dir = tempfile::Builder::new()
                .prefix("sparrow-desktop-fixture-")
                .tempdir()
                .map_err(|_| "Couldn’t create a temporary fixture directory.")?;
            (dir.path().to_owned(), Some(dir))
        }
        Some("--data-dir") => {
            args.next();
            (PathBuf::from(args.next().ok_or(USAGE)?), None)
        }
        _ => (default_data_dir()?, None),
    };
    let flags = args
        .map(|v| v.into_string().map_err(|_| USAGE))
        .collect::<Result<Vec<_>, _>>()?;
    let options = rune::tooling::Args::parse_from(flags.clone());
    if !rune::extra_args().is_empty() {
        return Err(USAGE);
    }
    let wake = Arc::new(DesktopScreenWake::default());
    let playback = Arc::new(DesktopPlayback::new(Arc::<DesktopScreenWake>::clone(&wake)));
    let picture = rune::Pixels::new();
    let ambient = sparrow_guide_rune::guide_view::ambient::Ambient::default();
    let catalog = Arc::new(Catalog::new(Some(Arc::<DesktopPlayback>::clone(&playback))));
    catalog.start(root, FormFactor::Desktop);
    if fixture.is_some() {
        let ready = catalog.seed_fixture(
            "http://127.0.0.1:18108/catalog.m3u".into(),
            "http://127.0.0.1:18108/guide.xml".into(),
        );
        if !ready.is_some_and(|rx| rx.blocking_recv().unwrap_or(false)) {
            return Err("Couldn’t load the loopback Channel Catalog fixture.");
        }
    }
    catalog.set_active(HOST, true);
    let mut guide = Guide::new(
        Arc::clone(&catalog),
        picture.clone(),
        options.size.unwrap_or((1280., 720.)),
    )
    .with_ambient(ambient.clone());
    if options.headless() {
        guide.prepare_snapshot()?;
    } else {
        guide.enable_media_controls();
    }
    let relaunch = Arc::default();
    let (ui, mut intents) = mpsc::channel(8);
    let agent = agent_control::Server::start(Arc::clone(&catalog), Arc::clone(&playback), ui);
    let (events, mut updates) = mpsc::unbounded_channel();
    let (quit, mut quitting) = mpsc::unbounded_channel();
    let updater = updater::DesktopUpdater::new(
        catalog.runtime().map(|rt| rt.handle().clone()),
        events,
        env::args_os().skip(1).collect(),
        Arc::clone(&relaunch),
        quit,
        fixture.is_some() || options.headless(),
    );
    let send = guide.attach_host(updater.snapshot(), move |command| match command {
        UpdateCommand::Check { manual } => updater.check_for_update(manual),
        UpdateCommand::Start { automatic } => updater.start_update(automatic),
        UpdateCommand::Cancel => updater.cancel_update(),
        UpdateCommand::Finish => updater.finish_update(),
    });
    let mut wake = wake.subscribe();
    if let Some(rt) = catalog.runtime() {
        rt.spawn(async move {
            send(HostEvent::Wake(*wake.borrow_and_update()));
            loop {
                send(tokio::select! {
                    Some(intent) = intents.recv() => HostEvent::Intent(Box::new(move |guide| intent.commit(|command|guide.external_playback_intent(command)))),
                    Some(update) = updates.recv() => HostEvent::Update(update),
                    Some(()) = quitting.recv() => HostEvent::Quit,
                    Ok(()) = wake.changed() => HostEvent::Wake(*wake.borrow_and_update()),
                    else => break,
                });
            }
        });
        rt.spawn(async move {
            playback::present(&playback, picture, ambient).await;
        });
    }
    // The default fast exit skips socket cleanup, playback teardown and verified relaunch.
    rune::orderly_exit();
    let result = guide
        .app()
        .app_id("xyz.ponbac.sparrow")
        .args(flags)
        .try_run();
    catalog.host_destroyed(HOST, true);
    sparrow_desktop_host::shutdown(catalog, agent, relaunch);
    result.map_err(|error| {
        eprintln!("{error}");
        "Couldn’t run Zippa."
    })
}

fn default_data_dir() -> Result<PathBuf, &'static str> {
    if let Some(root) = env::var_os("SPARROW_DATA_DIR").filter(|root| !root.is_empty()) {
        return Ok(root.into());
    }
    let data_home = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .ok_or("Set SPARROW_DATA_DIR or pass --data-dir.")?;
    Ok(data_home.join("xyz.ponbac.sparrow"))
}
