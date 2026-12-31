#![cfg(target_os = "android")]
//! Zed Workspace running on Android. Boots up the full client/project/
//! workspace stack and shows the WelcomePage on first launch (no auto-
//! opened project) — matches official Zed's first-run behaviour.

mod android_input;
mod app_updater;
mod engine_self_test;
mod header;
mod logging;
mod lsp_watchdog;
mod menu_bar;
mod noexec_modal;
mod runtime_background;
mod runtime_setup;
mod title_bar;
mod zed;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use android_activity::AndroidApp;
use anyhow::{Context as _, Result};
use client::{Client, ProxySettings, UserStore};
use collections::HashMap;
use db::AppDatabase;
use db::kvp::KeyValueStore;
use editor::Editor;
use fs::{Fs, RealFs};
use futures::{FutureExt as _, StreamExt as _};
use gpui::{
    App, AppContext as _, AsyncApp, Context, Entity, TaskExt as _, UpdateGlobal as _, Window,
};
use gpui_tokio::Tokio;
use log::{error, info};
use node_runtime::NodeRuntime;
use onboarding::{FIRST_OPEN, show_onboarding_view};
use open_path_prompt::OpenPathDelegate;
use parking_lot::Mutex;
use picker::Picker;
use platform_title_bar::TitleBarSettings;
use project::{DirectoryLister, Project};
use prompt_store::PromptBuilder;
use recent_projects::{RemoteSettings, open_remote_project};
use release_channel::AppVersion;
use remote::RemoteConnectionOptions;
use reqwest_client::ReqwestClient;
use session::{AppSession, Session};
use settings::{Settings as _, SettingsStore, watch_config_file};
use theme::{ActiveTheme as _, ThemeRegistry};
use theme_settings::load_user_theme;
use util::ResultExt as _;
use workspace::{
    AppState, MultiWorkspace, SerializedWorkspaceLocation, SessionWorkspace, Toast, Workspace,
    WorkspaceDb, WorkspaceSettings, WorkspaceStore, notifications::NotificationId,
    restore_multiworkspace,
};
use zdroid_runtime::Runtime;

/// The Zed release this app is built from, reported as the app version so
/// SSH projects fetch the matching stable remote server. Read from
/// crates/zed so it follows every upstream sync.
fn zed_release_version() -> semver::Version {
    let version = include_str!("../../../../zed/Cargo.toml")
        .lines()
        .find_map(|line| line.strip_prefix("version = \"")?.strip_suffix('"'))
        .and_then(|version| version.parse().ok());
    version.unwrap_or_else(|| {
        log::error!("zed_android: no version in crates/zed/Cargo.toml");
        semver::Version::new(0, 1, 0)
    })
}

// The next five are copies of the functions in Zed's crates/zed/src/main.rs.
pub(crate) async fn restore_or_create_workspace(
    app_state: Arc<AppState>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let kvp = cx.update(|cx| KeyValueStore::global(cx));
    if let Some(multi_workspaces) = restorable_workspaces(cx, &app_state).await {
        let mut error_count = 0;
        for multi_workspace in multi_workspaces {
            let result = match &multi_workspace.active_workspace.location {
                SerializedWorkspaceLocation::Local => {
                    restore_multiworkspace(multi_workspace, app_state.clone(), cx)
                        .await
                        .map(|_| ())
                }
                SerializedWorkspaceLocation::Remote(connection_options) => {
                    let mut connection_options = connection_options.clone();
                    if let RemoteConnectionOptions::Ssh(options) = &mut connection_options {
                        cx.update(|cx| {
                            RemoteSettings::get_global(cx)
                                .fill_connection_options_from_settings(options)
                        });
                    }

                    let paths = multi_workspace
                        .active_workspace
                        .paths
                        .paths()
                        .iter()
                        .map(PathBuf::from)
                        .collect::<Vec<_>>();
                    let state = multi_workspace.state.clone();
                    async {
                        let window = open_remote_project(
                            connection_options,
                            paths,
                            app_state.clone(),
                            workspace::OpenOptions {
                                // Each saved window must retain its own project roots,
                                // even when some roots also appear in another window.
                                workspace_matching: workspace::WorkspaceMatching::None,
                                ..Default::default()
                            },
                            cx,
                        )
                        .await?;
                        workspace::apply_restored_multiworkspace_state(
                            window,
                            &state,
                            app_state.fs.clone(),
                            cx,
                        )
                        .await;
                        Ok::<(), anyhow::Error>(())
                    }
                    .await
                }
            };

            if let Err(error) = result {
                log::error!("Failed to restore workspace: {error:#}");
                error_count += 1;
            }
        }

        if error_count > 0 {
            let message = restore_errors_message(error_count);

            // Try to find an active workspace to show the toast
            let toast_shown = cx.update(|cx| show_toast_in_active_workspace(&message, cx));

            // If we couldn't show a toast (no windows opened successfully),
            // open a fallback empty workspace and show the error there
            if !toast_shown {
                log::error!("All workspace restorations failed. Opening fallback empty workspace.");
                cx.update(|cx| {
                    workspace::open_new(
                        Default::default(),
                        app_state.clone(),
                        cx,
                        |workspace, _window, cx| {
                            workspace.show_toast(
                                Toast::new(NotificationId::unique::<()>(), message),
                                cx,
                            );
                        },
                    )
                })
                .await?;
            }
        }

        // If the user cancelled a failed remote connection at startup,
        // open_remote_project returns Ok but removes the window, so error_count
        // stays 0 and the toast fallback above does not trigger. Without this
        // check, Zed would exit silently.
        if cx.update(|cx| cx.windows().is_empty()) {
            cx.update(|cx| {
                workspace::open_new(
                    Default::default(),
                    app_state.clone(),
                    cx,
                    |workspace, window, cx| {
                        let restore_on_startup =
                            WorkspaceSettings::get_global(cx).restore_on_startup;
                        match restore_on_startup {
                            workspace::RestoreOnStartupBehavior::Launchpad => {}
                            _ => {
                                Editor::new_file(workspace, &Default::default(), window, cx);
                            }
                        }
                    },
                )
            })
            .await?;
        }
    } else if matches!(kvp.read_kvp(FIRST_OPEN), Ok(None)) {
        cx.update(|cx| show_onboarding_view(app_state, cx)).await?;
    } else {
        cx.update(|cx| {
            workspace::open_new(
                Default::default(),
                app_state,
                cx,
                |workspace, window, cx| {
                    let restore_on_startup = WorkspaceSettings::get_global(cx).restore_on_startup;
                    match restore_on_startup {
                        workspace::RestoreOnStartupBehavior::Launchpad => {}
                        _ => {
                            Editor::new_file(workspace, &Default::default(), window, cx);
                        }
                    }
                },
            )
        })
        .await?;
    }

    Ok(())
}

fn restore_errors_message(error_count: usize) -> String {
    if error_count == 1 {
        "Failed to restore 1 workspace. Check logs for details.".to_string()
    } else {
        format!(
            "Failed to restore {} workspaces. Check logs for details.",
            error_count
        )
    }
}

fn show_toast_in_active_workspace(message: &str, cx: &mut App) -> bool {
    if let Some(window) = cx.active_window()
        && let Some(multi_workspace) = window.downcast::<MultiWorkspace>()
    {
        multi_workspace
            .update(cx, |multi_workspace, _, cx| {
                multi_workspace.workspace().update(cx, |workspace, cx| {
                    workspace.show_toast(
                        Toast::new(NotificationId::unique::<()>(), message.to_string()),
                        cx,
                    )
                });
            })
            .ok();
        return true;
    }
    false
}

async fn restorable_workspaces(
    cx: &mut AsyncApp,
    app_state: &Arc<AppState>,
) -> Option<Vec<workspace::SerializedMultiWorkspace>> {
    let locations = restorable_workspace_locations(cx, app_state).await?;
    Some(cx.update(|cx| workspace::read_serialized_multi_workspaces(locations, cx)))
}

pub(crate) async fn restorable_workspace_locations(
    cx: &mut AsyncApp,
    app_state: &Arc<AppState>,
) -> Option<Vec<SessionWorkspace>> {
    let (mut restore_behavior, db) = cx.update(|cx| {
        (
            WorkspaceSettings::get(None, cx).restore_on_startup,
            workspace::WorkspaceDb::global(cx),
        )
    });

    let session_handle = app_state.session.clone();
    let (last_session_id, last_session_window_stack) = cx.update(|cx| {
        let session = session_handle.read(cx);

        (
            session.last_session_id().map(|id| id.to_string()),
            session.last_session_window_stack(),
        )
    });

    if last_session_id.is_none()
        && matches!(
            restore_behavior,
            workspace::RestoreOnStartupBehavior::LastSession
        )
    {
        restore_behavior = workspace::RestoreOnStartupBehavior::LastWorkspace;
    }

    match restore_behavior {
        workspace::RestoreOnStartupBehavior::LastWorkspace => {
            workspace::last_opened_workspace_location(&db, app_state.fs.as_ref())
                .await
                .map(|(workspace_id, location, paths)| {
                    vec![SessionWorkspace {
                        workspace_id,
                        location,
                        paths,
                        window_id: None,
                    }]
                })
        }
        workspace::RestoreOnStartupBehavior::LastSession => {
            if let Some(last_session_id) = last_session_id {
                let ordered = last_session_window_stack.is_some();

                let mut locations = workspace::last_session_workspace_locations(
                    &db,
                    &last_session_id,
                    last_session_window_stack,
                    app_state.fs.as_ref(),
                )
                .await
                .filter(|locations| !locations.is_empty());

                // Since last_session_window_order returns the windows ordered front-to-back
                // we need to open the window that was frontmost last.
                if ordered && let Some(locations) = locations.as_mut() {
                    locations.reverse();
                }

                // Android: the app has one main window (others would open as
                // extra Activities), so restore only the frontmost window,
                // with all of its workspaces. Android reports no window
                // stack, so the locations are newest first.
                if let Some(locations) = locations.as_mut() {
                    let frontmost = if ordered {
                        locations.last()
                    } else {
                        locations.first()
                    };
                    if let Some(frontmost) = frontmost {
                        let window_id = frontmost.window_id;
                        let workspace_id = frontmost.workspace_id;
                        locations.retain(|location| match window_id {
                            Some(window_id) => location.window_id == Some(window_id),
                            None => location.workspace_id == workspace_id,
                        });
                    }
                }

                locations
            } else {
                None
            }
        }
        _ => None,
    }
}

fn minimal_window_options(_: Option<uuid::Uuid>, _cx: &mut App) -> gpui::WindowOptions {
    gpui::WindowOptions::default()
}

// The next four are copies of the functions in Zed's crates/zed/src/main.rs.
fn init_paths() -> HashMap<io::ErrorKind, Vec<&'static Path>> {
    [
        paths::config_dir(),
        paths::extensions_dir(),
        paths::languages_dir(),
        paths::debug_adapters_dir(),
        paths::database_dir(),
        paths::logs_dir(),
        paths::temp_dir(),
        paths::hang_traces_dir(),
    ]
    .into_iter()
    .fold(HashMap::default(), |mut errors, path| {
        if let Err(e) = std::fs::create_dir_all(path) {
            errors.entry(e.kind()).or_insert_with(Vec::new).push(path);
        }
        errors
    })
}

fn load_embedded_fonts(cx: &App) {
    let asset_source = cx.asset_source();
    let font_paths = asset_source.list("fonts").unwrap();
    let embedded_fonts = Mutex::new(Vec::new());
    let executor = cx.background_executor();

    cx.foreground_executor().block_on(executor.scoped(|scope| {
        for font_path in &font_paths {
            if !font_path.ends_with(".ttf") {
                continue;
            }

            scope.spawn(async {
                let font_bytes = asset_source.load(font_path).unwrap().unwrap();
                embedded_fonts.lock().push(font_bytes);
            });
        }
    }));

    cx.text_system()
        .add_fonts(embedded_fonts.into_inner())
        .unwrap();
}

fn prewarm_fonts(cx: &mut App) {
    let theme_settings = theme::theme_settings(cx);
    let ui_font = theme_settings.ui_font(cx).clone();
    let buffer_font = theme_settings.buffer_font(cx).clone();
    let mut fonts = vec![ui_font.clone(), buffer_font.clone()];
    let mut add_variant = |base_font: &gpui::Font, weight, style| {
        let mut font = base_font.clone();
        font.weight = weight;
        font.style = style;
        fonts.push(font);
    };

    for weight in [
        gpui::FontWeight::MEDIUM,
        gpui::FontWeight::SEMIBOLD,
        gpui::FontWeight::BOLD,
    ] {
        add_variant(&ui_font, weight, gpui::FontStyle::Normal);
    }
    add_variant(&ui_font, gpui::FontWeight::NORMAL, gpui::FontStyle::Italic);
    add_variant(
        &buffer_font,
        gpui::FontWeight::BOLD,
        gpui::FontStyle::Normal,
    );
    add_variant(
        &buffer_font,
        gpui::FontWeight::NORMAL,
        gpui::FontStyle::Italic,
    );
    add_variant(
        &buffer_font,
        gpui::FontWeight::BOLD,
        gpui::FontStyle::Italic,
    );

    let text_system = cx.text_system().clone();
    cx.background_spawn(async move {
        text_system.prewarm_fonts(&fonts);
    })
    .detach();
}

/// Spawns a background task to load the user themes from the themes directory.
fn load_user_themes_in_background(fs: Arc<dyn fs::Fs>, cx: &mut App) {
    cx.spawn({
        let fs = fs.clone();
        async move |cx| {
            let theme_registry = cx.update(|cx| ThemeRegistry::global(cx));
            let themes_dir = paths::themes_dir().as_ref();
            match fs
                .metadata(themes_dir)
                .await
                .ok()
                .flatten()
                .map(|m| m.is_dir)
            {
                Some(is_dir) => {
                    anyhow::ensure!(is_dir, "Themes dir path {themes_dir:?} is not a directory")
                }
                None => {
                    fs.create_dir(themes_dir).await.with_context(|| {
                        format!("Failed to create themes dir at path {themes_dir:?}")
                    })?;
                }
            }

            let mut theme_paths = fs
                .read_dir(themes_dir)
                .await
                .with_context(|| format!("reading themes from {themes_dir:?}"))?;

            while let Some(theme_path) = theme_paths.next().await {
                let Some(theme_path) = theme_path.log_err() else {
                    continue;
                };
                let Some(bytes) = fs
                    .load_bytes(&theme_path)
                    .await
                    .with_context(|| format!("loading theme bytes from {theme_path:?}"))
                    .log_err()
                else {
                    continue;
                };

                load_user_theme(&theme_registry, &bytes).log_err();
            }

            cx.update(theme_settings::reload_theme);
            anyhow::Ok(())
        }
    })
    .detach_and_log_err(cx);
}

/// Spawns a background task to watch the themes directory for changes.
fn watch_themes(fs: Arc<dyn fs::Fs>, cx: &mut App) {
    use std::time::Duration;
    cx.spawn(async move |cx| {
        let (mut events, _) = fs
            .watch(paths::themes_dir(), Duration::from_millis(100))
            .await;

        while let Some(paths) = events.next().await {
            for event in paths {
                if fs
                    .metadata(&event.path)
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|m| !m.is_dir)
                {
                    let theme_registry = cx.update(|cx| ThemeRegistry::global(cx));
                    if let Some(bytes) = fs
                        .load_bytes(&event.path)
                        .await
                        .with_context(|| format!("loading theme bytes from {:?}", event.path))
                        .log_err()
                        && load_user_theme(&theme_registry, &bytes).log_err().is_some()
                    {
                        cx.update(theme_settings::reload_theme);
                    }
                }
            }
        }
    })
    .detach()
}

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    logging::init_logger();
    info!("zed_android: android_main entry");

    gpui_android::process_hygiene::ensure_standard_fds();
    // Before the threads that run wasm fibers exist; see the module.
    gpui_android::pointer_authentication::disable_return_address_key();

    let data_path = app
        .internal_data_path()
        .unwrap_or_else(|| PathBuf::from(zdroid_runtime::DEFAULT_DATA_PATH));
    info!("zed_android: data_path = {}", data_path.display());
    zdroid_runtime::set_data_path(data_path.clone());
    gpui_android::process_hygiene::ensure_working_directory(&data_path);
    // The runtime seeds the guest's /etc/resolv.conf and time zone from
    // the device's; Android has neither file.
    zdroid_runtime::set_nameservers(gpui_android::dns_bridge::android_dns_servers(&app));
    zdroid_runtime::set_timezone(gpui_android::system_properties::timezone());
    let runtime = Runtime::new(&data_path);
    if runtime.kernel_data_path() != data_path {
        info!(
            "zed_android: the kernel spells the files dir {}",
            runtime.kernel_data_path().display()
        );
    }
    zdroid_hooks::register_files_dir_spellings(
        data_path.clone(),
        runtime.kernel_data_path().to_path_buf(),
    );

    // The Zed process env comes from the runtime: the host shape (the guest's
    // HOME, PATH with the loader links first) plus the engine variables every
    // child needs to reach the loader configured. The integrated terminal
    // inherits it. LD_LIBRARY_PATH stays unset: it would reach every child,
    // including /system/bin programs.
    //
    // SAFETY: `set_var` and `remove_var` change libc's process state. No other
    // thread that reads the environment exists yet: gpui's start below, and
    // the JVM's own threads don't touch libc's environment.
    unsafe {
        for (key, op) in &runtime.env_for_zed_process() {
            match op {
                zdroid_runtime::EnvOp::Set(value) => std::env::set_var(key, value),
                zdroid_runtime::EnvOp::Remove => std::env::remove_var(key),
            }
        }
        // The app runs on the Dev channel, where zed_credentials_provider
        // otherwise writes API keys and tokens to a plaintext JSON file. Use
        // gpui's credential API instead, which gpui_android backs with the
        // Android Keystore.
        std::env::set_var("ZED_DEVELOPMENT_USE_KEYCHAIN", "1");
        // Keeps Zed's updater from polling: it can't install an APK, so
        // `app_updater` checks this fork's releases instead. `Check` is
        // intercepted in `boot`; this only shows if something calls
        // `auto_update::check()` directly.
        std::env::set_var(
            "ZED_UPDATE_EXPLANATION",
            "Zdroid updates itself: use Zdroid → Check for Updates.",
        );
    }
    log::info!(
        "zed_android: PATH = {}; SHELL = {}",
        std::env::var("PATH").unwrap_or_default(),
        std::env::var("SHELL").unwrap_or_default(),
    );

    // The runtime's TMPDIR may not exist yet, and temp files such as SSH's
    // askpass socket go there.
    let temp_dir = std::env::temp_dir();
    if let Err(error) = std::fs::create_dir_all(&temp_dir) {
        log::warn!("zed_android: can't create {}: {error}", temp_dir.display());
    }

    gpui_android::storage::register_workspace_root(runtime.workspace_root());

    // Logged so a spawn failure can be read against them.
    gpui_android::selinux_canary::check_selinux_context();
    gpui_android::pointer_authentication::check_pointer_authentication();

    // Shared storage access for raw /sdcard paths: the All files access
    // toggle, asked once per install. Settings → Android opens it again.
    gpui_android::storage::request_once(&app);

    // The engine's loader ships in the APK's native library dir (extracted
    // on install), the one app-owned location the kernel may exec from at
    // any targetSdk. Logged so a packaging regression (extractNativeLibs
    // flipped back off, the strip task mangling the static ELF) shows at
    // boot.
    match gpui_android::runtime_links::loader_path(&app) {
        Ok(path) => {
            let size = std::fs::metadata(&path).map(|metadata| metadata.len()).ok();
            log::info!(
                "zed_android: engine loader = {} exists={} size={size:?}",
                path.display(),
                path.is_file(),
            );
            if path.is_file()
                && let Err(err) = gpui_android::runtime_links::ensure_loader_link(&data_path, &path)
            {
                log::warn!("zed_android: loader link failed: {err:#}");
            }
        }
        Err(err) => log::warn!("zed_android: engine loader path unavailable: {err:#}"),
    }

    runtime_setup::sweep_previous_runtimes(&data_path);

    // First launch: extract the bundled Ubuntu image now, while the splash
    // is up. The outcome reaches the workspace as a notification (a failure
    // with Retry, or the essentials step starting).
    let boot_setup = runtime_setup::setup_at_boot(&app, &runtime);

    // Resolvers change with the network, and the zone with the user's
    // choice; refresh the guest's view of them every boot.
    if let Err(err) =
        zdroid_runtime::install::reseed_resolv(&runtime, &zdroid_runtime::nameservers())
    {
        log::warn!("zed_android: resolv.conf reseed failed: {err:#}");
    }
    if let Err(err) =
        zdroid_runtime::install::reseed_timezone(&runtime, &zdroid_runtime::timezone())
    {
        log::warn!("zed_android: time zone seed failed: {err:#}");
    }
    // A rootfs installed before the links existed gets them now.
    if let Err(err) = zdroid_runtime::install::link_home(&runtime) {
        log::warn!("zed_android: linking the home folder failed: {err:#}");
    }

    // Populate <data>/files/zd-runtime/ with one symlink per program the
    // rootfs holds, each pointing at the loader; kernel PATH lookup of
    // `Command::new("rust-analyzer")` then lands in the rootfs. apt or
    // cargo installing a tool shows up through the watcher in `boot`.
    let binaries = runtime.list_binaries();
    log::info!(
        "zed_android: zd-runtime: {} binaries in the rootfs",
        binaries.len()
    );
    if let Err(err) = gpui_android::runtime_links::ensure_runtime_symlinks(
        &data_path,
        &binaries,
        &runtime.farm_link_target(),
    ) {
        log::warn!(
            "zed_android: zd-runtime symlinks failed: {err:#}; \
             LSPs that resolve binaries via PATH will fail to spawn"
        );
    }

    // Before any AskPassSession exists: the askpass crate otherwise settles
    // on current_exe(), which on Android is /system/bin/app_process64. The
    // helper also stands in for `zed --printenv` in Zed's shell capture.
    let askpass_path = match gpui_android::askpass_install::ensure_installed(&app, &data_path) {
        Ok(path) => path,
        Err(err) => {
            log::warn!("zed_android: askpass helper install failed: {err:#}");
            data_path.join("zed-askpass-helper")
        }
    };
    if askpass_path.is_file() {
        askpass::set_askpass_program(askpass_path.clone());
        zdroid_hooks::register_zed_helper(askpass_path.clone());
        log::info!(
            "zed_android: askpass program set to {}",
            askpass_path.display()
        );
    } else {
        log::warn!(
            "zed_android: askpass helper missing at {}; SSH password / \
             passphrase prompts will fall through to current_exe() and \
             abort under SELinux, and the login shell's environment can't \
             be read",
            askpass_path.display()
        );
    }

    // As in Zed's main(), which android_main stands in for.
    util::increase_open_file_limit().log_err();
    rayon::ThreadPoolBuilder::new()
        .num_threads(std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2)))
        .stack_size(10 * 1024 * 1024)
        .thread_name(|ix| format!("RayonWorker{}", ix))
        .build_global()
        .log_err();

    let application = gpui_android::application(app, assets::Assets);
    // Files other apps open with Zdroid, such as "Open with" in the Files app.
    let (open_requests, open_request_receiver) = futures::channel::mpsc::unbounded();
    application.on_open_urls(move |urls| {
        if open_requests.unbounded_send(urls).is_err() {
            info!("zed_android: not opening files: the editor didn't start");
        }
    });
    application.run(move |cx: &mut App| {
        if let Err(err) = boot(cx, &data_path, boot_setup, open_request_receiver) {
            error!("zed_android: boot failed: {err:#}");
        }
    });
}

/// 0.4.0 and earlier kept credentials in zed_credentials_provider's plaintext
/// development file, since the Keystore wasn't wired up. Move any such entries
/// into the Keystore, deleting the file only once every write succeeded.
fn migrate_development_credentials(cx: &mut App) {
    let path = paths::config_dir().join("development_credentials");
    let json = match std::fs::read(&path) {
        Ok(json) => json,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            log::warn!("zed_android: can't read {}: {error}", path.display());
            return;
        }
    };
    let credentials: std::collections::HashMap<String, (String, Vec<u8>)> =
        match serde_json::from_slice(&json) {
            Ok(credentials) => credentials,
            Err(error) => {
                log::warn!("zed_android: can't parse {}: {error}", path.display());
                return;
            }
        };
    let writes = credentials
        .iter()
        .map(|(url, (username, password))| cx.write_credentials(url, username, password))
        .collect::<Vec<_>>();
    cx.background_spawn(async move {
        for write in writes {
            write.await?;
        }
        std::fs::remove_file(&path)?;
        info!(
            "zed_android: moved {} credentials into the Keystore",
            credentials.len()
        );
        anyhow::Ok(())
    })
    .detach_and_log_err(cx);
}

/// Whether a `terminal.shell` names a program under the app files dir: what
/// 0.3.x and 0.4.0 wrote into settings.json, and what no user would type.
fn is_runtime_shell_leftover(shell: &settings::Shell, data_path: &Path) -> bool {
    let program = match shell {
        settings::Shell::Program(program) => program,
        settings::Shell::WithArguments { program, .. } => program,
        _ => return false,
    };
    Path::new(program).starts_with(data_path)
}

fn boot(
    cx: &mut App,
    data_path: &std::path::Path,
    boot_setup: runtime_setup::BootSetup,
    open_requests: futures::channel::mpsc::UnboundedReceiver<Vec<String>>,
) -> Result<()> {
    // Every `paths::*` function (config_dir, database_dir, logs_dir,
    // languages_dir, extensions_dir) derives from the app files dir, which is
    // identity-mapped into the guest so Zed and the tools it spawns agree on
    // every path. Absolute-path spawns under it are routed through the loader
    // by `zdroid_hooks`.
    zdroid_hooks::register_environment_root(data_path.to_path_buf());
    paths::set_custom_data_dir(&data_path.to_string_lossy());
    info!("zed_android: paths data_dir set");

    // Zed's main() exits when it can't create these; here the editor can
    // still open, so only log.
    for (kind, paths) in init_paths() {
        error!("zed_android: couldn't create {paths:?}: {kind}");
    }
    let home = data_path.join("home");
    let projects_dir = home.join("projects");
    for path in [
        // The guest's `/dev/shm` and `/tmp` are bound to `tmp`; `etc` holds
        // the runtime's markers and `bin` the loader link.
        &data_path.join("tmp/shm"),
        &data_path.join("etc"),
        &data_path.join("bin"),
        &home,
        // Default landing dir for the project picker, on app-private storage,
        // where programs can run. Nothing executable runs from /sdcard, so
        // projects opened there get copied here.
        &projects_dir,
    ] {
        if let Err(err) = std::fs::create_dir_all(path) {
            error!("zed_android: create_dir_all({}): {err:#}", path.display());
        }
    }
    logging::init_log_file();
    // ~/storage/* symlinks into shared storage. Lets users browse / open /
    // save individual files from /sdcard via ~/storage/{shared,downloads,
    // dcim,...} without ever treating those paths as a workspace root
    // (which would hit the FUSE noexec wall on any compile-and-run flow).
    // Idempotent on re-launch.
    gpui_android::storage::setup_user_symlinks(&home);

    release_channel::init(zed_release_version(), cx);
    migrate_development_credentials(cx);
    info!("zed_android: release_channel init");

    info!("zed_android: settings + theme + editor init");
    settings::init(cx);
    android_input::set_default_settings(cx);
    runtime_background::set_default_settings(cx);
    // Zed's own pickers for Open and Save As, which start in the open project
    // or the home folder and reach /sdcard by path. Android's picker is for
    // other apps' documents: it lists Zdroid's home only as one provider among
    // many, and Zed can only use the folders in it that it could open by path
    // anyway. See `answer_path_prompts` for prompts that skip this setting.
    SettingsStore::update_global(cx, |store, cx| {
        store.update_default_settings(cx, |defaults| {
            defaults.workspace.use_system_path_prompts = Some(false);
        });
    });
    // Zed's default `file_types` make its own settings, keymap, tasks and
    // debug files JSONC by their `zed/` folder, and the app keeps them in
    // `<files>/config/`, where they opened as JSON and the JSON server
    // flagged every comment.
    let config_files = format!(
        "{}/{{settings,keymap,tasks,debug}}.json",
        paths::config_dir().display()
    );
    SettingsStore::update_global(cx, |store, cx| {
        store.update_default_settings(cx, |defaults| {
            defaults
                .project
                .all_languages
                .file_types
                .get_or_insert_default()
                .0
                .entry("JSONC".into())
                .or_default()
                .0
                .insert(config_files);
        });
    });
    zlog_settings::init(cx);
    gpui_tokio::init(cx);

    let fs: Arc<dyn Fs> = RealFs::new(None, cx.background_executor().clone());
    // As Zed's main() loads the login shell's environment here.
    let login_environment_loaded =
        runtime_setup::load_login_environment(fs.clone(), data_path.to_path_buf(), cx);
    zed::watch_settings_files(fs.clone(), cx);
    let (user_keymap_file_rx, user_keymap_watcher) = watch_config_file(
        cx.background_executor(),
        fs.clone(),
        paths::keymap_file().clone(),
    );
    zed::handle_keymap_file_changes(user_keymap_file_rx, user_keymap_watcher, cx);

    // As in Zed's main().
    let user_agent = format!(
        "Zed/{} ({}; {})",
        AppVersion::global(cx),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let proxy_url = ProxySettings::get_global(cx).proxy_url();
    let http = {
        let _guard = Tokio::handle(cx).enter();

        ReqwestClient::proxy_and_user_agent(proxy_url, &user_agent)?
    };
    cx.set_http_client(Arc::new(http));
    <dyn Fs>::set_global(fs.clone(), cx);

    extension::init(cx);
    theme_settings::init(theme::LoadThemes::All(Box::new(assets::Assets)), cx);
    editor::init(cx);
    android_input::keep_cursor_on_screen_when_window_shrinks(cx);
    cx.observe_new(|_: &mut workspace::Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        let fallback_workspace = cx.entity().downgrade();
        window.on_system_back(cx, move |window, cx| {
            let active_workspace = window
                .root::<MultiWorkspace>()
                .flatten()
                .map(|multi_workspace| multi_workspace.read(cx).workspace().clone())
                .or_else(|| fallback_workspace.upgrade());
            let (has_modal, modal_focused) = active_workspace
                .as_ref()
                .map(|workspace| {
                    let has_modal = workspace
                        .update(cx, |workspace, cx| workspace.has_active_modal(window, cx));
                    let modal_focused = has_modal
                        && workspace
                            .read(cx)
                            .active_modal_contains_focus(window, cx);
                    (has_modal, modal_focused)
                })
                .unwrap_or((false, false));

            if has_modal && !modal_focused {
                info!("zed_android: system back closing unfocused modal");
                if let Some(workspace) = active_workspace {
                    workspace.update(cx, |workspace, cx| workspace.hide_modal(window, cx));
                }
                return;
            }

            let handled = window.dispatch_action_handled(&menu::Cancel, cx);
            info!(
                "zed_android: system back has_modal={has_modal} modal_focused={modal_focused} handled={handled} focused={:?}",
                window.focused(cx)
            );
            if handled {
                return;
            }
            if has_modal {
                if let Some(workspace) = active_workspace {
                    workspace.update(cx, |workspace, cx| workspace.hide_modal(window, cx));
                }
                return;
            }
            gpui_android::move_to_background();
        });
    })
    .detach();

    cx.set_global(onboarding::AndroidBasicsSections(vec![
        android_input::render_onboarding_section,
    ]));

    let app_db = AppDatabase::new();
    cx.set_global(app_db);
    info!("zed_android: AppDatabase opened + set as global");

    let session_id = uuid::Uuid::new_v4().to_string();
    let session = gpui::block_on(Session::new(session_id, KeyValueStore::global(cx)));
    info!("zed_android: Session opened");

    let client = Client::production(cx);
    cx.set_http_client(client.http_client());
    info!(
        "zed_android: Client::production constructed (id={})",
        client.id()
    );

    // SSH projects find the remote server to download through auto_update's
    // global. `ZED_UPDATE_EXPLANATION`, set in `android_main`, keeps its polling
    // off. Its `Check` handler registers first and bubble-phase dispatch stops
    // at the first listener, so this one has to come before `auto_update::init`.
    cx.observe_new(|workspace: &mut Workspace, _window, _cx| {
        workspace.register_action(
            |_workspace: &mut Workspace, _: &auto_update::Check, _window, cx| {
                if let Some(updater) = app_updater::AppUpdater::global(cx) {
                    updater.update(cx, |updater, cx| updater.check(true, cx));
                }
            },
        );
    })
    .detach();

    auto_update::init(client.clone(), cx);
    info!("zed_android: auto_update::init complete (polling suppressed)");
    app_updater::init(cx);

    let user_store = cx.new(|cx| UserStore::new(client.clone(), cx));
    let workspace_store = cx.new(|cx| WorkspaceStore::new(client.clone(), cx));
    info!("zed_android: UserStore + WorkspaceStore constructed");

    // Zed's NodeRuntime, set up as in crates/zed/src/main.rs. It uses a Node
    // the runtime has on PATH (`apt install nodejs npm`), or else downloads
    // its own: the Linux build, which runs in the runtime.
    let (mut node_options_tx, node_options_rx) =
        watch::channel::<Option<node_runtime::NodeBinaryOptions>>(None);
    cx.observe_global::<SettingsStore>(move |cx| {
        let settings = &project::project_settings::ProjectSettings::get_global(cx).node;
        let options = node_runtime::NodeBinaryOptions {
            allow_path_lookup: !settings.ignore_system_version,
            allow_binary_download: true,
            use_paths: settings.path.as_ref().map(|node_path| {
                let node_path = std::path::PathBuf::from(shellexpand::tilde(node_path).as_ref());
                let npm_path = settings
                    .npm_path
                    .as_ref()
                    .map(|p| std::path::PathBuf::from(shellexpand::tilde(&p).as_ref()));
                (
                    node_path.clone(),
                    npm_path.unwrap_or_else(|| {
                        node_path
                            .parent()
                            .map(|p| p.to_path_buf())
                            .unwrap_or_default()
                            .join("npm")
                    }),
                )
            }),
        };
        node_options_tx.send(Some(options)).log_err();
    })
    .detach();
    ui::observe_scrollbar_settings::<SettingsStore>(cx);
    let node_runtime = NodeRuntime::new(
        client.http_client(),
        Some(login_environment_loaded),
        node_options_rx,
    );
    info!("zed_android: RealFs + NodeRuntime constructed (PATH lookup + managed download)");

    // gpui_android reads these settings outside any window, including during
    // onboarding, before a pane exists.
    let push_android_input_atomics = |cx: &gpui::App| {
        let android_input = android_input::AndroidInputSettings::get_global(cx);
        gpui_android::set_on_screen_keyboard_enabled(android_input.on_screen_keyboard);
        gpui::set_android_auto_show_soft_keyboard(android_input.auto_show_on_screen_keyboard);
        gpui_android::set_programming_extras_row_enabled(android_input.programming_extras_row);
        gpui_android::set_invert_scroll(android_input.invert_scroll);
        gpui_android::set_display_dpi(android_input.display_dpi);
        gpui::set_android_touch_hover_delay_ms(android_input.touch_hover_delay_ms);
    };
    push_android_input_atomics(cx);
    cx.observe_global::<SettingsStore>(move |cx| {
        push_android_input_atomics(cx);
    })
    .detach();
    info!("zed_android: android_input atomics observer registered");

    load_embedded_fonts(cx);
    // Zed does this on Linux, its desktop platform whose text system is
    // cosmic-text. Android's is too, with every font in /system/fonts loaded,
    // so the first match for each font style would otherwise scan them all
    // while painting.
    prewarm_fonts(cx);

    let mut language_registry = language::LanguageRegistry::new(cx.background_executor().clone());
    language_registry.set_language_server_download_dir(paths::languages_dir().clone());
    let language_registry = Arc::new(language_registry);

    languages::init(
        language_registry.clone(),
        fs.clone(),
        node_runtime.clone(),
        cx,
    );
    info!("zed_android: languages::init complete (load-grammars feature on)");

    language_extension::init(
        language_extension::LspAccess::ViaWorkspaces({
            let workspace_store = workspace_store.clone();
            Arc::new(move |cx: &mut App| {
                workspace_store.update(cx, |workspace_store, cx| {
                    Ok(workspace_store
                        .workspaces()
                        .filter_map(|weak| weak.upgrade())
                        .map(|workspace: gpui::Entity<workspace::Workspace>| {
                            workspace.read(cx).project().read(cx).lsp_store()
                        })
                        .collect())
                })
            })
        }),
        extension::ExtensionHostProxy::global(cx),
        language_registry.clone(),
    );

    let registry = theme::ThemeRegistry::global(cx);
    info!(
        "zed_android: theme registry has {} themes loaded",
        registry.list().len()
    );

    let app_session = cx.new(|cx| AppSession::new(session, cx));
    let app_state = Arc::new(AppState {
        languages: language_registry,
        client: client.clone(),
        user_store,
        workspace_store,
        fs: fs.clone(),
        build_window_options: minimal_window_options,
        node_runtime: node_runtime.clone(),
        session: app_session,
    });
    AppState::set_global(app_state.clone(), cx);
    info!("zed_android: AppState assembled + set as global");
    dap_adapters::init(cx);

    // As in Zed's main(): syntax colors follow the theme.
    app_state
        .languages
        .set_theme(theme::GlobalTheme::theme(cx).clone());
    cx.observe_global::<theme::GlobalTheme>({
        let languages = app_state.languages.clone();
        move |cx| {
            languages.set_theme(theme::GlobalTheme::theme(cx).clone());
        }
    })
    .detach();

    // `terminal.shell` is re-derived every launch: the loader under its
    // stable link, running root's login shell from the rootfs's
    // /etc/passwd as a login shell, so `chsh` picks the terminal's shell
    // from the next launch. alacritty's `pw_shell` lookup on Android
    // returns /system/bin/sh, so this explicit shell is what makes a useful
    // terminal at all.
    //
    // It goes into Zed's default settings, not the user's settings.json.
    // Zed sends user settings to remote servers, and since Zed 1.25 a
    // remote terminal runs the `terminal.shell` it finds there, so an
    // Android path in settings.json broke every SSH terminal
    // (`env: '.../usr/bin/bash': No such file or directory`). Defaults
    // stay on the device and rank below settings.json, so remote
    // terminals fall back to the remote's own shell.
    // Telemetry is off by default: this is a fork, and Zed's server rejects
    // events without the build-time checksum seed, so sending them would only
    // move the data off the device for nothing. The Privacy toggles stay.
    SettingsStore::update_global(cx, |store, cx| {
        store.update_default_settings(cx, |defaults| {
            // Zed's default settings always carry a telemetry block.
            if let Some(telemetry) = defaults.telemetry.as_mut() {
                telemetry.metrics = Some(false);
                telemetry.diagnostics = Some(false);
            } else {
                log::warn!("zed_android: no telemetry block in the default settings");
            }
        });
    });

    let terminal_shell = Runtime::new(data_path).terminal_shell();
    let shell_path = terminal_shell.program;
    if shell_path.is_file() {
        let shell_args = terminal_shell.args.join(" ");
        let shell = settings::Shell::WithArguments {
            program: shell_path.to_string_lossy().to_string(),
            args: terminal_shell.args,
            title_override: None,
        };
        SettingsStore::update_global(cx, |store, cx| {
            store.update_default_settings(cx, |defaults| {
                defaults
                    .terminal
                    .get_or_insert_with(settings::TerminalSettingsContent::default)
                    .project
                    .shell = Some(shell.clone());
            });
        });
        info!(
            "zed_android: default terminal.shell -> {} {shell_args}",
            shell_path.display()
        );

        // 0.3.x and 0.4.0 wrote their shell into settings.json, where it
        // outranks this default and reaches SSH remotes. Any program under
        // the app files dir is such a leftover: a shell of the user's own
        // choice is a path inside the rootfs.
        let user_has_leftover_shell = cx
            .global::<SettingsStore>()
            .raw_user_settings()
            .and_then(|user_settings| user_settings.content.terminal.as_ref())
            .and_then(|terminal| terminal.project.shell.as_ref())
            .is_some_and(|shell| is_runtime_shell_leftover(shell, data_path));
        if user_has_leftover_shell {
            let data_path = data_path.to_path_buf();
            cx.global::<SettingsStore>()
                .update_settings_file(fs.clone(), move |content, _cx| {
                    if let Some(terminal) = content.terminal.as_mut()
                        && terminal
                            .project
                            .shell
                            .as_ref()
                            .is_some_and(|shell| is_runtime_shell_leftover(shell, &data_path))
                    {
                        terminal.project.shell = None;
                    }
                });
            info!("zed_android: removing an earlier release's terminal.shell from settings.json");
        }
    } else {
        log::warn!(
            "zed_android: loader link {} missing; leaving terminal.shell as-is",
            shell_path.display()
        );
    }

    // Retain the client for public catalogs and project services, without
    // registering Zed account actions through client::init.
    Client::set_global(client.clone(), cx);
    zed::init(cx);
    feature_flags::FeatureFlagStore::init(cx);
    // As in Zed's main(): earlier "Trust" answers survive across launches.
    let db_trusted_paths = match workspace::WorkspaceDb::global(cx).fetch_trusted_worktrees() {
        Ok(paths) => paths,
        Err(err) => {
            error!(
                "zed_android: fetch_trusted_worktrees failed at boot: \
                     {err:#} — starting with empty trust map; user will \
                     be re-prompted for any previously trusted projects"
            );
            std::collections::HashMap::default()
        }
    };
    project::trusted_worktrees::init(db_trusted_paths, cx);
    Project::init(&client, cx);
    // Debug adapters run in the runtime like any other tool (CodeLLDB's
    // linux-arm64 build through the loader, with real ptrace).
    debugger_ui::init(cx);
    debugger_tools::init(cx);

    {
        let extension_host_proxy = extension::ExtensionHostProxy::global(cx);
        extension_host::init(
            extension_host_proxy.clone(),
            fs.clone(),
            client.clone(),
            node_runtime.clone(),
            cx,
        );
        zed::eager_load_active_theme_and_icon_theme(fs.clone(), cx);
        debug_adapter_extension::init(extension_host_proxy.clone(), cx);
        theme_extension::init(
            extension_host_proxy,
            theme::ThemeRegistry::global(cx),
            cx.background_executor().clone(),
        );
    }

    diagnostics::init(cx);
    workspace::init(app_state.clone(), cx);
    ui_prompt::init(cx);
    command_palette::init(cx);
    runtime_setup::hide_confirmed_actions(cx);
    search::init(cx);
    lsp_locations::init(cx);
    // As in Zed's main(). The terminal panel uses this for its own buffer
    // search; editor panes get theirs from `zed::initialize_pane`.
    cx.set_global(workspace::PaneSearchBarCallbacks {
        setup_search_bar: |languages, toolbar, window, cx| {
            let search_bar = cx.new(|cx| search::BufferSearchBar::new(languages, window, cx));
            toolbar.update(cx, |toolbar, cx| {
                toolbar.add_item(search_bar, window, cx);
            });
        },
        wrap_div_with_search_actions: search::buffer_search::register_pane_search_actions,
    });
    vim::init(cx);
    // In the order of Zed's main(). Left out: audio, call and livekit
    // (collab), Copilot edit prediction, repl, and telemetry and crashes.
    go_to_line::init(cx);
    file_finder::init(cx);
    tab_switcher::init(cx);
    outline::init(cx);
    call_hierarchy::init(cx);
    project_bookmarks::init(cx);
    project_symbols::init(cx);
    project_panel::init(cx);
    outline_panel::init(cx);
    tasks_ui::init(cx);
    snippet_provider::init(cx);
    snippets_ui::init(cx);
    image_viewer::init(cx);
    tabular_data_preview::init(cx);
    svg_preview::init(cx);
    markdown_preview::init(cx);
    encoding_selector::init(cx);
    language_selector::init(cx);
    line_ending_selector::init(cx);
    lsp_command_selector::init(cx);
    toolchain_selector::init(cx);
    theme_selector::init(cx);
    settings_profile_selector::init(cx);
    language_tools::init(cx);
    feedback::init(cx);
    // Model providers, in the order of Zed's main(). Left out: copilot_ui
    // (Copilot edit prediction) and RefreshLlmTokenListener (Zed-hosted
    // models, which need a Zed account). The API keys go to Android
    // Keystore because android_main sets ZED_DEVELOPMENT_USE_KEYCHAIN.
    copilot_chat::init(
        app_state.client.http_client(),
        app_state.client.credentials_provider(),
        copilot_chat::CopilotChatConfiguration {
            enterprise_uri: settings::CopilotSettings::get_global(cx)
                .enterprise_uri
                .clone(),
        },
        cx,
    );
    language_model::init(cx);
    language_models::init(app_state.user_store.clone(), app_state.client.clone(), cx);
    // The native agent reads this registry even without Zed-hosted web search.
    web_search::init(cx);
    let prompt_builder = PromptBuilder::load(app_state.fs.clone(), false, cx);
    // Zed counts an install as new when it creates the installation ID; the
    // app has none, and onboarding hasn't run yet on a new install.
    let is_new_install = matches!(KeyValueStore::global(cx).read_kvp(FIRST_OPEN), Ok(None));
    project::AgentRegistryStore::init_global(
        cx,
        app_state.fs.clone(),
        app_state.client.http_client(),
    );
    agent_ui::init(
        app_state.fs.clone(),
        prompt_builder,
        app_state.languages.clone(),
        is_new_install,
        false,
        cx,
    );
    zed::watch_user_agents_md(app_state.fs.clone(), cx);
    acp_tools::init(cx);
    // Also covers the git graph (commit history) view: upstream folded
    // crates/git_graph into git_ui, so its serializable item, action
    // handlers, and database domain register here.
    git_ui::init(cx);
    // Desktop creates the registry at startup; `git_hosting_providers::init`
    // reads it with `global`, which panics when it doesn't exist yet.
    git::GitHostingProviderRegistry::default_global(cx);
    git_hosting_providers::init(cx);
    extensions_ui::init(cx);
    keymap_editor::init(cx);
    inspector_ui::init(app_state.clone(), cx);
    json_schema_store::init(cx);
    recent_projects::init(cx);
    which_key::init(cx);

    settings_ui::init(cx);
    logging::init(cx);
    terminal_view::init(cx);
    // Onboarding reads `AllAgentServersSettings` from the SettingsStore;
    // `SettingsStore::get` panics if the type isn't registered, so register
    // it before any onboarding render. agent_settings doesn't expose a
    // separate init function — registering the type is the whole step.
    project::agent_server_store::AllAgentServersSettings::register(cx);
    onboarding::init(cx);
    menu_bar::register_actions(cx);
    runtime_setup::register(boot_setup, cx);
    engine_self_test::register(cx);
    runtime_background::register(cx);
    lsp_watchdog::init(cx);
    info!(
        "zed_android: workspace + diagnostics + search + file_finder + outline_panel + onboarding + menu_bar init complete"
    );

    zed::initialize_workspace(app_state.clone(), cx);

    cx.observe_new(move |workspace: &mut Workspace, window, cx| {
        let Some(window) = window else { return };

        // Android has no system menu bar, so the header holds the menus above
        // the title bar: the project, the trust and connection badges, and
        // the update button.
        let weak_workspace = cx.weak_entity();
        let menu_bar = cx.new(|cx| menu_bar::MenuBar::new(weak_workspace.clone(), cx));
        workspace.register_action({
            let menu_bar = menu_bar.downgrade();
            move |_, _: &menu_bar::ToggleAppMenuBar, _, cx| {
                menu_bar.update(cx, |bar, cx| bar.toggle(cx)).log_err();
            }
        });
        let title_bar = cx.new(|inner_cx| {
            title_bar::TitleBar::new(weak_workspace.clone(), menu_bar.downgrade(), inner_cx)
        });
        let header = cx.new(|_| header::Header::new(menu_bar, title_bar));
        apply_title_bar_visibility(&header, workspace, window, cx);
        cx.observe_global_in::<SettingsStore>(window, {
            let header = header.clone();
            move |workspace, window, cx| apply_title_bar_visibility(&header, workspace, window, cx)
        })
        .detach();
        cx.observe_window_bounds(window, move |workspace, window, cx| {
            apply_title_bar_visibility(&header, workspace, window, cx)
        })
        .detach();

        let soft_keyboard_button = cx.new(android_input::SoftKeyboardButton::new);
        workspace.status_bar().update(cx, |status_bar, cx| {
            status_bar.add_right_item(soft_keyboard_button, window, cx);
        });
    })
    .detach();

    // From here to the end of boot(), as in Zed's main().
    cx.observe_global::<SettingsStore>({
        let http = app_state.client.http_client();
        move |cx| {
            for &mut window in cx.windows().iter_mut() {
                let background_appearance = cx.theme().window_background_appearance();
                window
                    .update(cx, |_, window, _| {
                        window.set_background_appearance(background_appearance)
                    })
                    .ok();
            }

            cx.set_text_rendering_mode(
                match WorkspaceSettings::get_global(cx).text_rendering_mode {
                    settings::TextRenderingMode::PlatformDefault => {
                        gpui::TextRenderingMode::PlatformDefault
                    }
                    settings::TextRenderingMode::Subpixel => gpui::TextRenderingMode::Subpixel,
                    settings::TextRenderingMode::Grayscale => gpui::TextRenderingMode::Grayscale,
                },
            );

            let new_host = &client::ClientSettings::get_global(cx).server_url;
            if &http.base_url() != new_host {
                http.set_base_url(new_host);
            }
        }
    })
    .detach();

    load_user_themes_in_background(fs.clone(), cx);
    watch_themes(fs.clone(), cx);

    let (current_session_id, last_session_id) = {
        let session = app_state.session.read(cx);
        (
            session.id().to_owned(),
            session.last_session_id().map(|id| id.to_owned()),
        )
    };

    let path_prompts = gpui_android::path_prompts();
    cx.spawn(async move |cx| answer_path_prompts(path_prompts, cx).await)
        .detach();

    let restore_task = cx
        .spawn({
            let app_state = app_state.clone();
            async move |cx| restore_or_create_workspace(app_state, cx).await.log_err()
        })
        .shared();

    cx.spawn({
        let restore_task = restore_task.clone();
        let app_state = app_state.clone();
        async move |cx| {
            restore_task.await;
            open_requested_files(open_requests, app_state, cx).await;
        }
    })
    .detach();

    cx.spawn({
        let db = WorkspaceDb::global(cx);
        let fs = app_state.fs.clone();
        async move |_cx| {
            restore_task.await;
            // The cleanup drops recent projects whose folders are missing.
            // Without the storage permission (not yet granted, denied, or
            // revoked after months unused) every folder on shared storage
            // looks missing, so wait until it's granted.
            if std::fs::read_dir("/storage/emulated/0").is_err() {
                info!("zed_android: shared storage unreadable; skipping workspace cleanup");
                return Ok(());
            }
            db.garbage_collect_workspaces(
                fs.as_ref(),
                &current_session_id,
                last_session_id.as_deref(),
            )
            .await
        }
    })
    .detach_and_log_err(cx);

    Ok(())
}

/// `apply_title_bar_visibility` in Zed's `crates/title_bar/src/title_bar.rs`,
/// with the app's header in place of Zed's title bar. The header is kept
/// while hidden, since `ToggleAppMenuBar` is registered for its menu bar.
fn apply_title_bar_visibility(
    header: &Entity<header::Header>,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let visible = TitleBarSettings::is_title_bar_visible(window, cx);

    if !visible {
        workspace.clear_titlebar_item(window, cx);
    } else if workspace.titlebar_item().is_none() {
        workspace.set_titlebar_item(header.clone().into(), window, cx);
    }
}

/// Opens each file as `zed <file>` does on the desktop: in the window whose
/// project holds it, else in the active window without adding a project
/// folder.
async fn open_requested_files(
    mut open_requests: futures::channel::mpsc::UnboundedReceiver<Vec<String>>,
    app_state: Arc<AppState>,
    cx: &mut AsyncApp,
) {
    while let Some(urls) = open_requests.next().await {
        let paths: Vec<PathBuf> = urls
            .iter()
            .filter_map(
                |url| match url::Url::parse(url).map(|url| url.to_file_path()) {
                    Ok(Ok(path)) => Some(path),
                    _ => {
                        error!("zed_android: can't open {url}: not a file URL");
                        None
                    }
                },
            )
            .collect();
        if paths.is_empty() {
            continue;
        }
        let task = cx
            .update(|cx| workspace::open_paths(&paths, app_state.clone(), Default::default(), cx));
        if let Err(error) = task.await {
            error!("zed_android: opening {paths:?} failed: {error:#}");
        }
    }
}

/// Shows Zed's own picker for the prompts Zed's crates send straight to the
/// platform, such as Clone Repository's destination. See
/// `crates/gpui_android/docs/workarounds/path-prompts-use-zed-picker.md`.
async fn answer_path_prompts(
    mut path_prompts: futures::channel::mpsc::UnboundedReceiver<gpui_android::PathPrompt>,
    cx: &mut AsyncApp,
) {
    while let Some(path_prompt) = path_prompts.next().await {
        cx.update(|cx| show_path_prompt(path_prompt, cx));
    }
}

fn show_path_prompt(path_prompt: gpui_android::PathPrompt, cx: &mut App) {
    let window = cx
        .active_window()
        .and_then(|window| window.downcast::<MultiWorkspace>())
        .or_else(|| {
            cx.windows()
                .iter()
                .find_map(|window| window.downcast::<MultiWorkspace>())
        });
    let Some(window) = window else {
        error!("zed_android: no workspace window to show a path prompt in");
        return;
    };
    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                let project = workspace.project().clone();
                let is_local = project.read(cx).is_local();
                // These prompts answer with paths on this device, even in a
                // project on another machine: its Download saves here.
                let lister = DirectoryLister::Local(project, workspace.app_state().fs.clone());
                workspace.toggle_modal(window, cx, |window, cx| {
                    let mut query = if is_local {
                        lister.default_query(cx)
                    } else {
                        "~/".to_string()
                    };
                    if let Some(suggested_name) = path_prompt.suggested_name {
                        query.push_str(&suggested_name);
                    }
                    let delegate = OpenPathDelegate::new(
                        path_prompt.answer,
                        lister,
                        path_prompt.creating_path,
                        cx,
                    )
                    .show_hidden();
                    let mut picker = Picker::uniform_list(delegate, window, cx);
                    picker.set_query(&query, window, cx);
                    picker.update_matches(query, window, cx);
                    picker
                });
            });
        })
        .log_err();
}
