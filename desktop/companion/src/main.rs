mod appearance;
mod archive_reset;
mod audio_app;
mod audio_editor;
mod audio_preferences;
mod bundle;
mod catalog;
mod common_import;
mod community;
mod control;
mod controller;
mod displays;
mod drop;
mod editor;
mod emblem;
mod favorites;
mod file_browser;
mod file_drop;
mod folders;
mod glsl_import;
mod live_meter;
mod live_preview;
mod lock_export;
mod lock_still;
mod login;
mod native;
mod paperx;
mod performance;
mod pipes;
mod playback_gate;
mod preference_store;
mod quiet;
mod recovery;
mod render_preferences;
mod scenes;
mod screensaver;
mod screensaver_settings;
mod session;
mod settings;
mod shader_files;
mod shader_preferences;
mod shadertoy;
mod tray;
mod updater;
mod validator;
mod video_export;
mod watermark;
mod wire;

use rune::{App, AppSpec};
use settings::Settings;
use std::{
    env, fs, io,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::sync_channel,
    },
};

const HELP: &str = "papertoy-companion [--background | --tray-only] [--renderer PATH] [--feed-dir PATH] [--pipes-renderer PATH] [--drop-renderer PATH] [--updater PATH] [--validator PATH] [--ffmpeg PATH] [--output NAME] [--profile-dir DIR] [--shader-dir DIR]\nOpen Settings without starting wallpaper or audio capture. --tray-only and the legacy --background flag start in the tray without opening Settings or starting playback. Both flags leave an existing controller alone.\n--feed-dir PATH opts live PaperToy wallpapers into publishing frames if the selected renderer supports it. For Sitka Shell, use \"$XDG_RUNTIME_DIR/sitka-feed\".\nFor offline wallpaper recovery, see papertoy-recover-wallpaper --help.";
fn xdg(key: &str, fallback: &str) -> io::Result<PathBuf> {
    if let Some(p) = env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Ok(p);
    }
    Ok(
        PathBuf::from(env::var_os("HOME").ok_or_else(|| io::Error::other("missing HOME"))?)
            .join(fallback),
    )
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Launch {
    Settings,
    Background,
    TrayOnly,
}

#[derive(Debug)]
struct Options {
    renderer: PathBuf,
    feed_dir: Option<PathBuf>,
    ffmpeg: Option<PathBuf>,
    pipes_renderer: Option<PathBuf>,
    drop_renderer: Option<PathBuf>,
    updater: Option<PathBuf>,
    validator: Option<PathBuf>,
    output: Option<String>,
    dir: Option<PathBuf>,
    library: Option<PathBuf>,
    launch: Launch,
}

fn parse_options(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> Result<Option<Options>, Box<dyn std::error::Error>> {
    let mut renderer = PathBuf::from("papertoy");
    let mut feed_dir = None;
    let mut ffmpeg = None;
    let mut validator = None;
    let mut pipes_renderer = None;
    let mut drop_renderer = None;
    let mut updater = None;
    let mut output = None;
    let mut dir = None;
    let mut library = None;
    let mut launch = Launch::Settings;

    while let Some(key) = args.next() {
        let mode = match key.to_str() {
            Some("--background") => Some(Launch::Background),
            Some("--tray-only") => Some(Launch::TrayOnly),
            _ => None,
        };
        if let Some(mode) = mode {
            if launch != Launch::Settings && launch != mode {
                return Err("--background and --tray-only are mutually exclusive".into());
            }
            launch = mode;
            continue;
        }
        if matches!(key.to_str(), Some("--help" | "-h")) {
            return Ok(None);
        }
        let value = args
            .next()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("Missing value for {key:?}"))?;
        match key.to_str() {
            Some("--renderer") => renderer = value.into(),
            Some("--feed-dir") => feed_dir = Some(value.into()),
            Some("--ffmpeg") => ffmpeg = Some(value.into()),
            Some("--pipes-renderer" | "--pipes-engine") => pipes_renderer = Some(value.into()),
            Some("--drop-renderer") => drop_renderer = Some(value.into()),
            Some("--updater") => updater = Some(value.into()),
            Some("--validator") if validator.is_some() => {
                return Err("--validator may only be specified once".into());
            }
            Some("--validator") => validator = Some(PathBuf::from(value)),
            Some("--profile-dir") => dir = Some(std::path::absolute(value)?),
            Some("--shader-dir") => library = Some(std::path::absolute(value)?),
            Some("--output") => {
                output = Some(
                    value
                        .into_string()
                        .ok()
                        .filter(|v| wire::valid_output(v))
                        .ok_or("--output requires one literal name")?,
                )
            }
            _ => return Err(format!("Unknown option {key:?}\n{HELP}").into()),
        }
    }
    Ok(Some(Options {
        renderer,
        feed_dir,
        ffmpeg,
        pipes_renderer,
        drop_renderer,
        updater,
        validator,
        output,
        dir,
        library,
        launch,
    }))
}

fn quit(s: &mut Settings) {
    s.glsl_import.cancel();
    s.lock_export.cancel();
    let video_pending = s.video_export.shutdown();
    s.set_meter_window_visible(false);
    s.stop.store(true, Ordering::Release);
    s.playlist_clock.take();
    s.manual_screensaver.shutdown();
    s.worker.take();
    s.update_worker.take();
    s.validator.take();
    s.emblem.take();
    s.tray.take();
    let mut scenes = s.scenes_worker.take();
    if let Some(queue) = &mut scenes
        && let Some(edits) = s.scenes.pending_on_quit()
        && let Err(error) = queue.send(edits)
    {
        eprintln!("Papertoy: Could not queue pending Scenes on Quit: {error}");
    }
    // Close both senders before waiting on their shared flush deadline.
    favorites::flush_on_quit(
        [
            s.favorites_worker
                .take()
                .and_then(favorites::SaveQueue::close),
            scenes.and_then(favorites::SaveQueue::close),
        ]
        .into_iter()
        .flatten(),
    );
    if video_pending
        || s.pipes_renderer.is_some()
        || s.drop_renderer.is_some()
        || s.paperx_renderer.is_some()
        || s.glsl_import_activity.busy()
        || s.meter_renderer.is_some()
        || !s.clock_status.is_empty()
        || s.updater.is_some()
        || s.per_monitor
        || matches!(
            s.saved_wallpaper,
            Some(papertoy_profile_store::WallpaperProfile::Independent { .. })
        )
        || s.save_stop.is_some()
    {
        s.reset_preview();
        // Rune exits directly after this callback. Wait for the wallpaper,
        // preview, video export, catalog and updater workers to reap their children, with one shared
        // deadline. The channel closes when the last worker drops its token.
        if let Some(workers) = s.quit_workers.take() {
            let timeout = if s.paperx_renderer.is_some() {
                // An interrupted candidate can be reaped before the active
                // set. Preview workers shut down concurrently with both.
                paperx::TERM_GRACE * 2 + std::time::Duration::from_secs(1)
            } else {
                std::time::Duration::from_secs(2)
            };
            let _ = workers.recv_timeout(timeout);
        }
    }
    if let Some(primary) = &s.session_endpoint {
        primary.remove_endpoint();
    }
}

fn start_live_preview(
    helper: Option<PathBuf>,
    has_native_previews: bool,
    ui: rune::AppHandle<Settings>,
    stop: Arc<AtomicBool>,
    workers: &std::sync::mpsc::Sender<()>,
) -> Option<std::thread::JoinHandle<()>> {
    if helper.is_none() && !has_native_previews {
        return None;
    }
    match live_preview::new(helper, ui.clone(), stop, workers.clone()) {
        Ok((control, worker)) => {
            ui.update(move |s, _| {
                s.live_preview = Some(control);
                s.sync_live_preview();
            });
            Some(worker)
        }
        Err(error) => {
            eprintln!("PaperToy: Live preview unavailable; using still previews: {error}");
            None
        }
    }
}

fn run_playlist_clock(
    plans: std::sync::mpsc::Receiver<Option<std::time::Instant>>,
    mut fired: impl FnMut(std::time::Instant),
) {
    use std::{sync::mpsc::RecvTimeoutError, time::Instant};
    let mut deadline = None::<Instant>;
    loop {
        deadline = match deadline {
            None => match plans.recv() {
                Ok(plan) => plan,
                Err(_) => break,
            },
            Some(at) => match plans.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(plan) => plan,
                Err(RecvTimeoutError::Timeout) => {
                    fired(at);
                    None
                }
                Err(RecvTimeoutError::Disconnected) => break,
            },
        };
    }
}

fn run_updater(
    bin: PathBuf,
    requests: std::sync::mpsc::Receiver<updater::Request>,
    alive: std::sync::mpsc::Sender<()>,
    stopping: Arc<AtomicBool>,
    updates: rune::AppHandle<Settings>,
) {
    let _alive = alive;
    while !stopping.load(Ordering::Acquire) {
        let request = match requests.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(request) => request,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        let state = updater::perform(&bin, request, &stopping);
        if !stopping.load(Ordering::Acquire) {
            updates.update(move |s, _| s.update_finished(request, state));
        }
    }
}

fn discover_pipes(
    cli: Option<PathBuf>,
    environment: Option<std::ffi::OsString>,
    path: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    pipes::discover(cli, environment.map(PathBuf::from), path)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "ctl") {
        args.next();
        return control::cli(args);
    }
    if args.peek().is_some_and(|arg| arg == "--archive-and-reset") {
        args.next();
        return archive_reset::run(args).map_err(Into::into);
    }
    if args.peek().is_some_and(|arg| arg == "--launch-screensaver") {
        args.next();
        return screensaver::launch(args).map_err(Into::into);
    }
    let Some(Options {
        renderer,
        feed_dir,
        ffmpeg,
        pipes_renderer,
        drop_renderer,
        updater,
        validator,
        output,
        dir,
        library,
        launch,
    }) = parse_options(args)?
    else {
        println!("{HELP}");
        return Ok(());
    };
    let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or("no XDG_RUNTIME_DIR")?);
    let display = env::var_os("WAYLAND_DISPLAY").ok_or("no WAYLAND_DISPLAY")?;
    use std::os::unix::fs::FileTypeExt;
    if !fs::metadata(runtime.join(&display)).is_ok_and(|m| m.file_type().is_socket()) {
        return Err("WAYLAND_DISPLAY does not name a Wayland session socket".into());
    }
    let Some(primary) = session::claim(&runtime, &display, launch == Launch::Settings)? else {
        return Ok(());
    };
    let primary = Arc::new(primary);
    let session_endpoint = primary.clone();
    let config = xdg("XDG_CONFIG_HOME", ".config")?;
    let data = xdg("XDG_DATA_HOME", ".local/share")?;
    let dir = dir.unwrap_or(config.join("papertoy"));
    let library = library.unwrap_or(data.join("papertoy/shaders"));
    let login = login::Login::discover(config, data)?;
    let folders = folders::Folders::load(&dir, &library);
    let audio_preferences = audio_preferences::Store::load(&dir);
    let render_preferences = render_preferences::Store::load(&dir);
    let roots = folders.catalog_roots(Some(&library));
    let (catalog_tx, catalog_rx) = std::sync::mpsc::channel();
    let catalog_stop = catalog_tx.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let control_path = control::path(&runtime);
    let quitting = stop.clone();
    let compiler = validator.unwrap_or_else(|| renderer.clone());
    // Only the package supplies a sandbox for preview. An unpackaged
    // renderer is never chosen as a fallback for this optional feature.
    let preview_helper = env::var_os("PAPERTOY_PREVIEW_HELPER")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let preview_enabled = preview_helper.is_some();
    let (validate_tx, validate_rx) = sync_channel::<validator::Request>(1);
    let (export_tx, export_rx) = sync_channel::<lock_export::Request>(1);
    let export_dir = dir.clone();
    let profile_dir = dir.clone();
    let path = env::var_os("PATH");
    let pipes_renderer = discover_pipes(
        pipes_renderer,
        env::var_os("RUNEPAPER_PIPES_ENGINE"),
        path.as_deref(),
    );
    let drop_renderer = drop::discover(
        drop_renderer,
        env::var_os("RUNEPAPER_DROP_ENGINE").map(PathBuf::from),
        path.as_deref(),
    );
    let paperx_renderer = paperx::discover();
    let has_native_previews =
        pipes_renderer.is_some() || drop_renderer.is_some() || paperx_renderer.is_some();
    let video_renderer = renderer.clone();
    let mut owned = controller::Controller::new(renderer, runtime, dir, stop.clone());
    let (performance_plans, performance_rx) = std::sync::mpsc::channel();
    let performance = settings::Performance::load(
        &profile_dir,
        performance_plans,
        owned.performance_port.clone(),
    );
    owned.wallpaper_feed = feed_dir.map(wire::WallpaperFeed::new);
    let wallpaper_topology = owned.topology.clone();
    owned.pipes_renderer = pipes_renderer.clone();
    owned.drop_renderer = drop_renderer.clone();
    owned.paperx_renderer = paperx_renderer.clone();
    let (transactions_alive, quit_workers) = std::sync::mpsc::channel();
    let drop_catalog = drop_renderer
        .clone()
        .map(|bin| (bin, transactions_alive.clone()));
    let paperx_catalog = paperx_renderer
        .clone()
        .map(|bin| (bin, transactions_alive.clone()));
    let validator_alive = transactions_alive.clone();
    let video_alive = transactions_alive.clone();
    let updater = updater::discover(updater, env::var_os("RUNEPAPER_UPDATER"));
    let (update_worker, update_requests) = updater
        .clone()
        .map(|bin| {
            let (tx, rx) = sync_channel(1);
            (tx, (bin, rx, transactions_alive.clone()))
        })
        .unzip();
    let manual_screensaver = owned.manual_screensaver();
    let live_meter = owned.meter_demand();
    let quiet = owned.quiet();
    let screensaver_enabled = owned.screensaver_enabled();
    // Let an Apply follow microphone cancellation without a UI round trip.
    let (tx, rx) = sync_channel(2);
    let (favorites_tx, favorites_rx) = favorites::save_channel();
    let favorites_dir = profile_dir.clone();
    let (scenes_tx, scenes_rx) = favorites::save_channel();
    let scenes_dir = profile_dir.clone();
    let (playlist_clock, playlist_plans) = std::sync::mpsc::channel();
    let app = App::new(AppSpec {
        min_size: Some((540., 350.)),
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        ..AppSpec::new(
            "Papertoy Settings",
            (900., 650.),
            Settings::default,
            settings::view,
        )
    })
    .init(move || {
        let pipes = settings::PipesDraft::with_output(
            output
                .clone()
                .map(papertoy_profile_store::DisplayTarget::Named),
        );
        let mut settings = Settings {
            performance,
            favorites: favorites::Favorites::loading(),
            favorites_worker: Some(favorites_tx),
            scenes: scenes::Scenes::loading(),
            scenes_worker: Some(scenes_tx),
            playlist_clock: Some(playlist_clock),
            profile_dir,
            pipes_renderer,
            pipes,
            drop_renderer,
            paperx_renderer,
            paperx_draft: settings::PaperXDraft::new(
                Default::default(),
                output
                    .clone()
                    .map(papertoy_profile_store::DisplayTarget::Named)
                    .unwrap_or(papertoy_profile_store::DisplayTarget::All),
            ),
            updater,
            update_worker,
            drop_draft: settings::DropDraft::with_output(
                output
                    .clone()
                    .map(papertoy_profile_store::DisplayTarget::Named),
            ),
            // Decode the trusted static asset once, never inside layout or a rescan.
            tidelines_still: rune::image::png_rgba8(include_bytes!("art/tidelines.png"))
                .ok()
                .map(|p| rune::Pixels::from_rgba(p.width(), p.height(), p.into_raw())),
            worker: Some(tx),
            live_meter,
            validator: Some(validate_tx),
            preview_enabled,
            quiet,
            screensaver_enabled,
            manual_screensaver,
            preview_needs_choice: quiet.blocks_playback(),
            stop: quitting,
            quit_workers: Some(quit_workers),
            output: output.map(papertoy_profile_store::DisplayTarget::Named),
            catalog_worker: Some(catalog_tx),
            library,
            folders,
            display_draft: render_preferences
                .wallpaper()
                .map(|w| w.defaults.into())
                .unwrap_or_default(),
            render_policy: render_preferences
                .wallpaper()
                .map(|w| w.policy)
                .unwrap_or_default(),
            screensaver_settings: render_preferences.screensaver().into(),
            // The pinned PaperToy adapter supports playback controls. Other
            // engines must opt in; previews and still exports never do.
            supports_wallpaper_audio: true,
            audio_preferences,
            render_preferences,
            login,
            session_endpoint: Some(session_endpoint),
            ..Default::default()
        };
        if let Some(global) = settings.audio_preferences.global() {
            settings.load_audio(global);
        }
        settings.send(controller::Action::LoadDraft);
        settings.lock_export.sender = preview_enabled.then_some(export_tx);
        settings
            .lock_export
            .load_size(settings.render_preferences.lock_still());
        settings
    })
    .args([])
    .app_id("io.github.bigFin.PapertoyDesktop")
    .window_options(rune::WindowOptions {
        transparent: true,
        ..Default::default()
    })
    .keep_running()
    .release_gpu_when_closed()
    .on_key_capture(settings::shortcut)
    .on_visibility(|s, visible, tx| {
        s.set_meter_window_visible(visible);
        s.set_native_preview_visible(visible);
        if !visible || !s.maybe_check_updates() {
            tx.live_only();
        }
    })
    .on_close(|s, _| {
        s.glsl_import.cancel();
        s.lock_export.cancel();
        s.editor.invalidate();
        s.preview_window_closed();
        s.catalog_command(catalog::Command::Close);
    })
    .on_quit(|s, _| quit(s));
    let app = if launch == Launch::Settings {
        app
    } else {
        app.windowless()
    };
    let opener = app.handle();
    let listener = primary.listener.try_clone()?;
    std::thread::Builder::new()
        .name("papertoy-activation".into())
        .spawn(move || session::serve(listener, |token| tray::raise(&opener, token)))?;
    let events = app.handle();
    let playlist_ui = app.handle();
    let playlist_worker = std::thread::Builder::new()
        .name("papertoy-playlist-clock".into())
        .spawn(move || {
            run_playlist_clock(playlist_plans, |at| {
                playlist_ui.update(move |s, _| s.playlist_tick(at, std::time::Instant::now()));
            })
        })?;
    let favorites_ui = app.handle();
    let favorites_stop = stop.clone();
    // The read is never joined. On Quit only queued saves get a short grace
    // period, and the worker stops posting UI updates after Stop.
    if let Err(error) = std::thread::Builder::new()
        .name("papertoy-favorites".into())
        .spawn(move || {
            let loaded = favorites::Favorites::load(&favorites_dir);
            if favorites_stop.load(Ordering::Acquire) {
                return;
            }
            favorites_ui.update(move |s, _| s.favorites_loaded(loaded));
            favorites_rx.run(
                |text| favorites::Favorites::save(&favorites_dir, text),
                |result| {
                    if !favorites_stop.load(Ordering::Acquire) {
                        favorites_ui.update(move |s, _| s.favorites_saved(result));
                    }
                },
            );
        })
    {
        app.handle().update(move |s, _| {
            s.favorites_loaded(favorites::Favorites::default());
            s.favorites_saved(Err(error));
        });
    }
    let scenes_ui = app.handle();
    let scenes_stop = stop.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("papertoy-scenes".into())
        .spawn(move || {
            scenes::run_worker(
                &scenes_dir,
                scenes_rx,
                || scenes::Scenes::load(&scenes_dir),
                |loaded| {
                    if !scenes_stop.load(Ordering::Acquire) {
                        let loaded = loaded.clone();
                        scenes_ui.update(move |s, _| s.scenes_loaded(loaded));
                    }
                },
                |result| {
                    if !scenes_stop.load(Ordering::Acquire) {
                        scenes_ui.update(move |s, _| s.scenes_saved(result));
                    } else if let Err(error) = result {
                        eprintln!("Papertoy: Could not flush Scenes on Quit: {error}");
                    }
                },
            );
        })
    {
        app.handle().update(move |s, _| {
            s.scenes_loaded(scenes::Scenes::default());
            s.scenes_saved(Err(error));
        });
    }
    let live = start_live_preview(
        preview_helper.clone(),
        has_native_previews,
        app.handle(),
        stop.clone(),
        &transactions_alive,
    );
    let paperx_catalog = if let Some((bin, alive)) = paperx_catalog {
        let ui = app.handle();
        let quitting = stop.clone();
        let worker = std::thread::Builder::new()
            .name("runepaper-paperx-catalog".into())
            .spawn(move || {
                let _alive = alive;
                let result = paperx::catalog(&bin, &quitting);
                if !quitting.load(Ordering::Acquire) {
                    ui.update(move |s, _| s.paperx_catalog = Some(result));
                }
            });
        if worker.is_err() {
            app.handle().update(|s, _| {
                s.paperx_catalog = Some(Err("Could not start the paperx catalog worker.".into()))
            });
        }
        worker.ok()
    } else {
        None
    };
    let drop_catalog = if let Some((bin, alive)) = drop_catalog {
        let ui = app.handle();
        let quitting = stop.clone();
        let catalog = std::thread::Builder::new()
            .name("papertoy-drop-catalog".into())
            .spawn(move || {
                let _alive = alive;
                let names = drop::list_bundled_presets(&bin, &quitting);
                if !quitting.load(Ordering::Acquire) {
                    ui.update(move |s, _| s.drop_starters = Some(names));
                }
            });
        if catalog.is_err() {
            app.handle()
                .update(|s, _| s.drop_starters = Some(Vec::new()));
        }
        catalog.ok()
    } else {
        None
    };
    let worker = std::thread::Builder::new()
        .name("papertoy-transactions".into())
        .spawn(move || {
            let _alive = transactions_alive;
            owned.run(rx, |r| events.update(move |s, _| s.report(r)));
        })?;
    let lookup = app.handle();
    let watch = app.handle();
    let ready_topology = wallpaper_topology.clone();
    let app = app.on_displays(move |_, displays| {
        let snapshot = displays::discover(displays);
        wallpaper_topology.publish(snapshot.names().iter().cloned());
        watch.update(move |s, _| snapshot.install(s));
    });
    let app = app.on_ready(move |_| {
        let file_browser = lookup.clone();
        let topology = ready_topology.clone();
        lookup.update(move |s, tx| {
            s.folders.set_file_browser_handle(file_browser);
            s.ready();
            topology.publish(s.outputs.iter().cloned());
            s.set_meter_window_visible(tx.window_visible());
            if tx.window_visible() {
                s.maybe_check_updates();
            }
        });
    });
    let icon = tray::create(app.handle(), quiet, screensaver_enabled);
    let (emblem_pixels, emblem) = emblem::create(app.handle());
    let browser_ui = app.handle();
    app.handle().update(move |s, _| {
        s.shadertoy.ui = Some(browser_ui);
        s.tray = icon;
        s.emblem_pixels = Some(emblem_pixels);
        s.emblem = emblem;
        s.refresh_tray();
    });
    let ui = app.handle();
    let video_ui = app.handle();
    let video_stop = stop.clone();
    let video_worker = std::thread::Builder::new()
        .name("papertoy-video-export".into())
        .spawn(move || {
            let _alive = video_alive;
            let ffmpeg = native::discover("ffmpeg", ffmpeg, None, path.as_deref());
            let (tx, rx) = sync_channel::<video_export::Request>(1);
            let available = ffmpeg.is_some();
            video_ui.update(move |s, _| s.video_export.discovered(available.then_some(tx)));
            let Some(ffmpeg) = ffmpeg else { return };
            while !video_stop.load(Ordering::Acquire) {
                match rx.recv_timeout(std::time::Duration::from_millis(100)) {
                    Ok(request) => {
                        let result =
                            video_export::run(&video_renderer, &ffmpeg, &request, &video_stop);
                        if !video_stop.load(Ordering::Acquire) {
                            video_ui.update(move |s, _| {
                                s.video_export.finish(&request.cancelled, result)
                            });
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                }
            }
        })?;
    let updates = app.handle();
    let still_updates = app.handle();
    let still_helper = preview_helper.clone();
    let stopping_export = stop.clone();
    let still_export = std::thread::Builder::new()
        .name("papertoy-lock-still".into())
        .spawn(move || {
            while !stopping_export.load(Ordering::Acquire) {
                match export_rx.recv_timeout(std::time::Duration::from_millis(100)) {
                    Ok(request) => {
                        let result = still_helper
                            .as_ref()
                            .ok_or_else(|| {
                                io::Error::other("still export needs the packaged sandbox")
                            })
                            .and_then(|helper| lock_export::run(helper, &export_dir, &request));
                        still_updates
                            .update(move |s, _| s.lock_export.finish(&request.cancelled, result));
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                }
            }
        })?;
    let stopping = stop.clone();
    let validation = std::thread::Builder::new()
        .name("papertoy-validator".into())
        .spawn(move || {
            let _alive = validator_alive;
            while !stopping.load(Ordering::Acquire) {
                match validate_rx.recv_timeout(std::time::Duration::from_millis(100)) {
                    Ok(validator::Request::Import(source, token)) => {
                        let result = preview_helper
                            .as_ref()
                            .ok_or_else(|| "Validation needs the packaged sandbox.".to_owned())
                            .and_then(|helper| validator::validate_import(helper, &source, &token));
                        updates.update(move |s, _| {
                            if s.page != settings::Page::Wallpaper {
                                return;
                            }
                            match s.workspace {
                                settings::Workspace::Community => {
                                    community::validated(s, token, result)
                                }
                                settings::Workspace::Shadertoy => {
                                    s.shadertoy.validated(token, result)
                                }
                                _ => (),
                            }
                            s.sync_live_preview();
                        });
                    }
                    Ok(validator::Request::Project(project)) => {
                        let result = preview_helper
                            .as_ref()
                            .ok_or_else(|| "Validation needs the packaged sandbox.".to_owned())
                            .and_then(|helper| project.validate(helper));
                        updates.update(move |s, tx| {
                            common_import::finish(s, tx, project, result);
                            s.sync_live_preview();
                        });
                    }
                    Ok(validator::Request::LocalGlsl(work)) => {
                        let (job, result) = work.run(preview_helper.as_deref());
                        updates.update(move |s, tx| glsl_import::finish(s, tx, job, result));
                    }
                    Ok(validator::Request::FileDrop(work)) => {
                        let result = work.run(preview_helper.as_deref(), &stopping);
                        updates.update(move |s, tx| s.finish_file_drop(tx, result));
                    }
                    Ok(validator::Request::Validate(source)) => {
                        let result = validator::validate(&compiler, &source);
                        updates.update(move |s, _| {
                            s.editor.validated(source, result);
                            s.sync_still_preview();
                        });
                    }
                    Ok(validator::Request::Preview(request)) => {
                        let result =
                            if matches!(request.document, live_preview::Document::Pipes(..)) {
                                validator::preview_pipes(&request)
                            } else if matches!(request.document, live_preview::Document::Drop(..)) {
                                validator::preview_drop(&request)
                            } else if matches!(request.document, live_preview::Document::PaperX(..))
                            {
                                validator::preview_paperx(&request)
                            } else {
                                preview_helper
                                    .as_ref()
                                    .ok_or_else(|| "Preview needs the packaged sandbox.".into())
                                    .and_then(|helper| validator::preview(helper, &request))
                            };
                        updates.update(move |s, _| s.preview_finished(request, result));
                    }
                    Ok(validator::Request::ExportMashup(request)) => {
                        let result = request.run(&stopping);
                        updates.update(move |s, _| {
                            s.mashup_export_pending = false;
                            s.mashup_export_notice = result.unwrap_or_else(|e| e);
                        });
                    }
                    Ok(validator::Request::ExportMilk2(request)) => {
                        let result = request.run(&stopping);
                        updates.update(move |s, _| {
                            s.milk2_export_pending = false;
                            s.milk2_export_notice = result.unwrap_or_else(|e| e);
                        });
                    }
                    Ok(validator::Request::DiscoverAudioApps(deadline)) => {
                        let result = audio_app::discover(deadline, &stopping);
                        updates.update(move |s, _| s.audio_apps.finish(result));
                    }
                    Ok(validator::Request::Format(source)) => {
                        let result = preview_helper
                            .as_ref()
                            .ok_or_else(|| "Formatting needs the packaged sandbox.".into())
                            .and_then(|helper| validator::format(helper, &source));
                        updates.update(move |s, _| {
                            if s.editor.formatted(source, result) {
                                s.sync_live_preview();
                            } else {
                                s.sync_still_preview();
                            }
                        });
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                }
            }
        })?;
    let catalog = std::thread::Builder::new()
        .name("papertoy-library".into())
        .spawn(move || catalog::watch(roots, catalog_rx, ui))?;
    let updater = update_requests.and_then(|(bin, requests, alive)| {
        let stopping = stop.clone();
        let updates = app.handle();
        match std::thread::Builder::new()
            .name("runepaper-updater".into())
            .spawn(move || run_updater(bin, requests, alive, stopping, updates))
        {
            Ok(worker) => Some(worker),
            Err(error) => {
                app.handle().update(move |s, _| {
                    s.update_finished(
                        updater::Request::Check,
                        updater::UpdateState::Error(format!(
                            "Could not start updater worker: {error}"
                        )),
                    );
                });
                None
            }
        }
    });
    let control_ui = app.handle();
    let performance_worker = {
        let stopping = stop.clone();
        let status = app.handle();
        let inputs = app.handle();
        std::thread::Builder::new()
            .name("runepaper-performance".into())
            .spawn(move || {
                performance::run(
                    performance_rx,
                    &stopping,
                    |devices, message| {
                        status.update(move |s, tx| {
                            if !s.performance_notice(devices, message) {
                                tx.live_only();
                            }
                        });
                    },
                    |generation, event, done| {
                        inputs.update(move |s, tx| {
                            if !s.performance_event(generation, event, done) {
                                tx.live_only();
                            }
                        });
                    },
                );
            })?
    };
    let control_worker = control::start(&control_path, stop.clone(), move |request, reply| {
        control_ui.update(move |s, _| s.control(request, reply));
    })
    .map_err(|e| eprintln!("RunePaper control: {e}"))
    .ok();
    let terminate = control::terminate_with_app(app.handle(), stop.clone())
        .map_err(|e| eprintln!("RunePaper graceful termination: {e}"))
        .ok();
    let result = app.try_run().map_err(io::Error::other);
    stop.store(true, Ordering::Release);
    performance_worker
        .join()
        .map_err(|_| "performance bridge panicked")?;
    if let Some(worker) = control_worker {
        let _ = worker.join();
    }
    if let Some(worker) = terminate {
        let _ = worker.join();
    }
    playlist_worker
        .join()
        .map_err(|_| "playlist clock panicked")?;
    if let Some(worker) = updater {
        worker.join().map_err(|_| "updater worker panicked")?;
    }
    if let Some(worker) = drop_catalog {
        worker
            .join()
            .map_err(|_| "MilkDrop catalog worker panicked")?;
    }
    if let Some(worker) = paperx_catalog {
        worker
            .join()
            .map_err(|_| "XScreenSaver catalog worker panicked")?;
    }
    let _ = catalog_stop.send(catalog::Command::Stop);
    catalog.join().map_err(|_| "library worker panicked")?;
    validation.join().map_err(|_| "validator worker panicked")?;
    still_export
        .join()
        .map_err(|_| "still export worker panicked")?;
    video_worker
        .join()
        .map_err(|_| "video export worker panicked")?;
    if let Some(worker) = live {
        worker.join().map_err(|_| "live preview worker panicked")?;
    }
    worker.join().map_err(|_| "transaction worker panicked")?;
    drop(primary);
    result?;
    Ok(())
}
fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("Papertoy: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod argument_tests {
    use super::*;

    #[test]
    fn feed_dir_is_opt_in_and_preserves_os_paths() {
        use std::{ffi::OsString, os::unix::ffi::OsStringExt};

        assert!(
            parse_options(std::iter::empty())
                .unwrap()
                .unwrap()
                .feed_dir
                .is_none()
        );
        let path = OsString::from_vec(b"/runtime/feed dir-\xff".to_vec());
        let options = parse_options(["--feed-dir".into(), path.clone()].into_iter())
            .unwrap()
            .unwrap();
        assert_eq!(options.feed_dir, Some(path.into()));
        assert!(parse_options(["--feed-dir".into()].into_iter()).is_err());
        assert!(parse_options(["--feed-dir".into(), "".into()].into_iter()).is_err());
    }

    #[test]
    fn quit_drains_latest_scene_save_and_bounds_a_blocked_scene_read() {
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile");
        let (queue, blocked_read) = favorites::save_channel();
        let mut s = Settings {
            scenes: scenes::Scenes::loading(),
            scenes_worker: Some(queue),
            scene_name: rune::TextEdit::new("First"),
            saved_wallpaper: Some(scenes::tests::shader().into()),
            ..Default::default()
        };
        s.save_scene();
        let start = Instant::now();
        quit(&mut s);
        assert!(
            (Duration::from_millis(240)..Duration::from_millis(450)).contains(&start.elapsed())
        );
        drop(blocked_read);

        let (queue, saves) = favorites::save_channel();
        let mut s = Settings {
            profile_dir: path.clone(),
            scenes_worker: Some(queue),
            saved_wallpaper: Some(scenes::tests::shader().into()),
            ..Default::default()
        };
        let stop = s.stop.clone();
        let worker = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !stop.load(Ordering::Acquire) {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            scenes::run_worker(
                &path,
                saves,
                || scenes::Scenes::load(&path),
                |_| {},
                |result| result.unwrap(),
            );
        });
        for name in ["First", "Last"] {
            s.scene_name = rune::TextEdit::new(name);
            s.save_scene();
        }
        quit(&mut s);
        let loaded = scenes::Scenes::load(&s.profile_dir);
        assert_eq!(loaded.entries().len(), 2);
        assert!(loaded.get("last").is_some());
        worker.join().unwrap();
    }

    #[test]
    fn quit_merges_pending_scene_edits_when_the_read_finishes_within_the_deadline() {
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile");
        let snapshot = scenes::tests::shader().into();
        scenes::Scenes::default()
            .insert("Existing", snapshot, |text| {
                scenes::Scenes::save(&path, &text)
            })
            .unwrap();
        let (queue, saves) = favorites::save_channel();
        let mut s = Settings {
            profile_dir: path.clone(),
            scenes: scenes::Scenes::loading(),
            scenes_worker: Some(queue),
            saved_wallpaper: Some(scenes::tests::shader().into()),
            scene_name: rune::TextEdit::new("Early"),
            ..Default::default()
        };
        let stop = s.stop.clone();
        let (reading, entered) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            scenes::run_worker(
                &path,
                saves,
                || {
                    reading.send(()).unwrap();
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while !stop.load(Ordering::Acquire) {
                        assert!(Instant::now() < deadline);
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    scenes::Scenes::load(&path)
                },
                |_| {},
                |result| result.unwrap(),
            );
        });
        entered.recv_timeout(Duration::from_secs(2)).unwrap();
        s.save_scene();
        assert!(scenes::Scenes::load(&s.profile_dir).get("early").is_none());
        quit(&mut s);
        // Read before joining: Quit itself must wait for the merged write.
        let saved = scenes::Scenes::load(&s.profile_dir);
        assert_eq!(saved.entries().len(), 2);
        assert_eq!(
            saved.get("early").unwrap().wallpaper,
            scenes::tests::shader()
        );
        assert!(saved.get("existing").is_some());
        worker.join().unwrap();
    }

    #[test]
    fn quit_uses_one_250ms_deadline_for_stalled_scene_and_favorite_writes() {
        use std::time::{Duration, Instant};
        let (favorites, blocked_favorites) = favorites::save_channel();
        let (scenes, blocked_scenes) = favorites::save_channel();
        let mut s = Settings {
            favorites_worker: Some(favorites),
            scenes_worker: Some(scenes),
            scene_name: rune::TextEdit::new("Queued"),
            saved_wallpaper: Some(scenes::tests::shader().into()),
            ..Default::default()
        };
        s.toggle_favorite(favorites::community("queued"));
        s.save_scene();
        let start = Instant::now();
        quit(&mut s);
        let elapsed = start.elapsed();
        drop((blocked_favorites, blocked_scenes));
        assert!(
            (Duration::from_millis(240)..Duration::from_millis(450)).contains(&elapsed),
            "Quit took {elapsed:?}"
        );
    }

    #[test]
    fn star_then_immediate_quit_persists_latest_favorites_on_reopen() {
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profile");
        let (queue, saves) = favorites::save_channel();
        let mut settings = Settings {
            favorites_worker: Some(queue),
            profile_dir: path.clone(),
            ..Default::default()
        };
        let stop = settings.stop.clone();
        let worker = std::thread::spawn(move || {
            // Don't let the worker consume any writes before the Quit path.
            let deadline = Instant::now() + Duration::from_secs(2);
            while !stop.load(Ordering::Acquire) {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(1));
            }
            saves.run(
                |text| favorites::Favorites::save(&path, text),
                |result| result.unwrap(),
            );
        });
        let old = favorites::local(std::path::Path::new("/old.glsl"));
        let new = favorites::local(std::path::Path::new("/new.glsl"));
        settings.toggle_favorite(old.clone());
        settings.toggle_favorite(old.clone());
        settings.toggle_favorite(new.clone());
        quit(&mut settings);
        // Read before joining, like a new Settings window opening after Quit.
        let reopened = favorites::Favorites::load(&settings.profile_dir);
        worker.join().unwrap();
        assert!(reopened.contains(&new) && !reopened.contains(&old));
    }

    #[test]
    fn quit_skips_favorites_flush_while_initial_read_is_blocked() {
        use std::time::{Duration, Instant};
        let (queue, blocked_reader) = favorites::save_channel();
        let mut settings = Settings {
            favorites: favorites::Favorites::loading(),
            favorites_worker: Some(queue),
            ..Default::default()
        };
        // An optimistic star still belongs to the startup merge, not the
        // save queue. Keep the worker's receiver held until after Quit.
        settings.toggle_favorite(favorites::community("before-load"));
        let began = Instant::now();
        quit(&mut settings);
        let elapsed = began.elapsed();
        drop(blocked_reader);
        assert!(
            elapsed < Duration::from_millis(125),
            "Quit took {elapsed:?}"
        );
    }

    #[test]
    fn quit_bounds_the_wait_for_a_stalled_favorites_save() {
        use std::time::{Duration, Instant};
        let (queue, saves) = favorites::save_channel();
        let (started, saving) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            saves.run(
                |_| {
                    started.send(()).unwrap();
                    blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                    Ok(())
                },
                |_| {},
            );
        });
        let mut settings = Settings {
            favorites_worker: Some(queue),
            ..Default::default()
        };
        settings.toggle_favorite(favorites::community("queued"));
        saving.recv_timeout(Duration::from_secs(2)).unwrap();
        let began = Instant::now();
        quit(&mut settings);
        let elapsed = began.elapsed();
        release.send(()).unwrap();
        worker.join().unwrap();
        assert!(
            (Duration::from_millis(225)..Duration::from_millis(500)).contains(&elapsed),
            "Quit took {elapsed:?}"
        );
    }

    #[test]
    fn quit_with_idle_updater_and_no_preview_worker_does_not_wait_for_deadline() {
        use std::time::{Duration, Instant};
        let app = App::new(AppSpec::new(
            "quit test",
            (800., 600.),
            Settings::default,
            settings::view,
        ));
        let (workers, quit_workers) = std::sync::mpsc::channel();
        let (update_worker, requests) = sync_channel(1);
        let mut settings = Settings {
            updater: Some("/not-run-idle-updater".into()),
            update_worker: Some(update_worker),
            quit_workers: Some(quit_workers),
            ..Default::default()
        };
        let ui = app.handle();
        let stop = settings.stop.clone();
        assert!(start_live_preview(None, false, ui.clone(), stop.clone(), &workers).is_none());
        let bin = settings.updater.clone().unwrap();
        let updater = std::thread::spawn(move || run_updater(bin, requests, workers, stop, ui));
        let began = Instant::now();
        quit(&mut settings);
        let elapsed = began.elapsed();
        updater.join().unwrap();
        assert!(
            elapsed < Duration::from_millis(350),
            "Quit took {elapsed:?}"
        );
    }

    #[test]
    fn updater_cli_is_optional_last_wins_and_requires_a_value() {
        let parse = |args: &[&str]| parse_options(args.iter().map(std::ffi::OsString::from));
        assert!(parse(&[]).unwrap().unwrap().updater.is_none());
        assert!(parse(&["--updater"]).is_err());
        assert!(parse(&["--updater", ""]).is_err());
        assert_eq!(
            parse(&["--updater", "/old", "--updater", "/with spaces/helper"])
                .unwrap()
                .unwrap()
                .updater,
            Some("/with spaces/helper".into())
        );
    }

    #[test]
    fn drop_discovery_honors_empty_environment_and_cli_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let bin = drop::mock_binary(dir.path());
        let path = Some(dir.path().as_os_str());
        assert_eq!(drop::discover(None, None, path), Some(bin.clone()));
        assert_eq!(drop::discover(None, Some("".into()), path), None);
        assert_eq!(
            drop::discover(None, Some(bin.clone()), None),
            Some(bin.clone())
        );
        assert_eq!(
            drop::discover(Some(dir.path().join("missing")), None, path),
            None
        );
        let options =
            parse_options(["--drop-renderer".into(), bin.clone().into_os_string()].into_iter())
                .unwrap()
                .unwrap();
        assert_eq!(
            drop::discover(options.drop_renderer, Some("".into()), path),
            Some(bin)
        );
        assert!(parse_options(["--drop-renderer".into()].into_iter()).is_err());
    }

    #[test]
    fn drop_quit_reaps_live_and_stalled_export_and_removes_temporary_png() {
        use std::sync::mpsc::channel;
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bin = drop::mock_binary(root);
        fs::write(root.join("stall-preview"), "").unwrap();
        let request = Arc::new(validator::StillPreview::new(
            live_preview::Document::Drop(bin.clone(), drop::fixture().engine),
            None,
        ));
        let (live_token, quit_workers) = channel();
        let preview_token = live_token.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let live_stop = stop.clone();
        let live_bin = bin.clone();
        let (ready, running) = channel();
        let live = std::thread::spawn(move || {
            let _alive = live_token;
            let r = drop::DropRenderer::start(
                &live_bin,
                &drop::fixture(),
                &live_stop,
                || Ok(()),
                false,
            )
            .unwrap()
            .unwrap();
            ready.send(r.native.pid()).unwrap();
            while !live_stop.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(10));
            }
            std::mem::drop(r);
        });
        let (reaped, settled) = channel();
        let pending = request.clone();
        let worker = std::thread::spawn(move || {
            let _alive = preview_token;
            reaped.send(validator::preview_drop(&pending)).unwrap();
        });
        let live_pid = running.recv_timeout(Duration::from_secs(4)).unwrap();
        let preview_pid = pipes::stalled_preview_pid(root);
        let png = PathBuf::from(fs::read_to_string(root.join("still-path")).unwrap());
        assert!(png.exists());
        let mut settings = Settings {
            drop_renderer: Some(bin),
            preview_request: Some(request),
            quit_workers: Some(quit_workers),
            stop,
            ..Default::default()
        };
        let began = Instant::now();
        quit(&mut settings);
        assert!(began.elapsed() < Duration::from_secs(2));
        assert!(
            settled
                .try_recv()
                .unwrap()
                .unwrap_err()
                .contains("job cancelled")
        );
        assert!(!png.parent().unwrap().exists());
        for pid in [live_pid, preview_pid] {
            assert!(!std::path::Path::new("/proc").join(pid.to_string()).exists());
        }
        worker.join().unwrap();
        live.join().unwrap();
    }

    #[test]
    fn explicitly_empty_pipes_environment_does_not_search_path() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("paperpipes");
        fs::rename(pipes::mock_binary(dir.path()), &bin).unwrap();
        let path = Some(dir.path().as_os_str());
        assert_eq!(discover_pipes(None, None, path), Some(bin.clone()));
        assert_eq!(discover_pipes(None, Some("".into()), path), None);
        assert_eq!(
            discover_pipes(Some(bin.clone()), Some("".into()), path),
            Some(bin)
        );
    }

    #[test]
    fn quit_waits_for_a_stalled_sigterm_ignoring_pipes_preview_to_be_reaped() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bin = pipes::mock_binary(root);
        fs::write(root.join("stall-preview"), "").unwrap();
        let request = Arc::new(validator::StillPreview::new(
            live_preview::Document::Pipes(bin.clone(), pipes::fixture().engine),
            None,
        ));
        let (wallpaper_owner, quit_workers) = std::sync::mpsc::channel();
        let preview_owner = wallpaper_owner.clone();
        // Wallpaper is already stopped. Only the validator is still busy.
        drop(wallpaper_owner);
        let (reaped, settled) = std::sync::mpsc::channel();
        let pending = request.clone();
        let worker = std::thread::spawn(move || {
            let _alive = preview_owner;
            let result = validator::preview_pipes(&pending);
            // Keep the settlement token through a final cleanup step so this
            // test cannot pass by racing ahead of an early Quit return.
            std::thread::sleep(std::time::Duration::from_millis(100));
            reaped.send(result).unwrap();
        });
        let pid = pipes::stalled_preview_pid(root);
        let mut settings = Settings {
            pipes_renderer: Some(bin),
            preview_request: Some(request.clone()),
            quit_workers: Some(quit_workers),
            ..Default::default()
        };
        quit(&mut settings);
        let result = settled.try_recv();
        let gone = !std::path::Path::new("/proc").join(pid.to_string()).exists();
        worker.join().unwrap();
        assert!(request.cancelled() && gone);
        assert!(result.unwrap().unwrap_err().contains("job cancelled"));
    }

    #[test]
    fn pipes_renderer_cli_accepts_the_legacy_alias_and_explicit_override() {
        let parse = |args: &[&str]| parse_options(args.iter().map(std::ffi::OsString::from));
        assert!(parse(&[]).unwrap().unwrap().pipes_renderer.is_none());
        assert!(parse(&["--pipes-renderer"]).is_err());
        for flag in ["--pipes-renderer", "--pipes-engine"] {
            assert_eq!(
                parse(&[flag, "/path with spaces/paperpipes"])
                    .unwrap()
                    .unwrap()
                    .pipes_renderer,
                Some("/path with spaces/paperpipes".into())
            );
        }
        assert_eq!(
            parse(&[
                "--pipes-engine",
                "/packaged",
                "--pipes-renderer",
                "/explicit"
            ])
            .unwrap()
            .unwrap()
            .pipes_renderer,
            Some("/explicit".into())
        );
    }

    #[test]
    fn launch_flags_are_idempotent_but_mutually_exclusive() {
        let parse = |args: &[&str]| parse_options(args.iter().map(std::ffi::OsString::from));
        assert_eq!(parse(&[]).unwrap().unwrap().launch, Launch::Settings);
        for (flag, mode) in [
            ("--background", Launch::Background),
            ("--tray-only", Launch::TrayOnly),
        ] {
            assert_eq!(parse(&[flag]).unwrap().unwrap().launch, mode);
            assert_eq!(parse(&[flag, flag]).unwrap().unwrap().launch, mode);
        }
        for args in [
            ["--background", "--tray-only"],
            ["--tray-only", "--background"],
        ] {
            assert_eq!(
                parse(&args).unwrap_err().to_string(),
                "--background and --tray-only are mutually exclusive"
            );
        }
    }

    #[test]
    fn validator_option_is_optional_and_single_use() {
        let parse = |args: &[&str]| parse_options(args.iter().map(std::ffi::OsString::from));
        assert!(parse(&[]).unwrap().unwrap().validator.is_none());
        assert_eq!(
            parse(&["--validator", "one"]).unwrap().unwrap().validator,
            Some("one".into())
        );
        for second in ["one", "two"] {
            let err =
                parse(&["--validator", "one", "--background", "--validator", second]).unwrap_err();
            assert_eq!(err.to_string(), "--validator may only be specified once");
        }
    }
}
