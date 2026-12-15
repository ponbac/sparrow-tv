#![forbid(unsafe_code)]
use playback::DesktopPlayback;
use sparrow_guide_rune::{Guide, HOST};
use sparrow_guide_session::catalog::Catalog;
use std::{env, path::PathBuf, process::ExitCode, sync::Arc, time::Duration};
mod playback;

const USAGE: &str =
    "Usage: sparrow-desktop [--data-dir DIRECTORY | --fixture] [--snap FILE --size WIDTHxHEIGHT]
    Click, scroll or use the arrow keys. Enter selects. Escape goes back.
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
            println!("Zippa {}", env!("SPARROW_PRODUCT_VERSION"));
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
    let playback = Arc::new(DesktopPlayback::default());
    let catalog = Arc::new(Catalog::new(Some(playback.clone())));
    catalog.start(root);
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
        catalog.clone(),
        playback.picture.clone(),
        options.size.unwrap_or((1280., 720.)),
    )
    .with_ambient(playback.ambient.clone());
    if options.headless() {
        guide.prepare_snapshot()?;
    }
    let result = guide
        .app()
        .app_id("xyz.ponbac.sparrow")
        .args(flags)
        .try_run();
    catalog.host_destroyed(HOST, true);
    if let Some(rt) = catalog.runtime()
        && let Some(runner) = catalog.runner()
    {
        match rt
            .block_on(async { tokio::time::timeout(Duration::from_secs(2), runner.stop()).await })
        {
            Ok(Ok(_)) => {}
            Ok(Err(_)) => eprintln!("Couldn’t confirm Playback Session cleanup."),
            Err(_) => {
                // Dropping the runtime can wait for the same stalled teardown.
                eprintln!("Zippa shutdown timed out.");
                std::process::exit(1);
            }
        }
    }
    result.map_err(|_| "Couldn’t run Zippa.")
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
