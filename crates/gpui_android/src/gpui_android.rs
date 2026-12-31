#![cfg(target_os = "android")]
//! Android backend for the GPUI Platform trait.

pub mod askpass_install;
pub mod background_mode;
mod clipboard;
mod credentials;
mod cursor;
mod dispatcher;
mod display;
pub mod dns_bridge;
mod events;
mod ime;
mod insets;
mod jni_env;
mod keyboard;
mod multi_window;
mod open_files;
mod platform;
pub mod pointer_authentication;
mod power_mode;
pub mod process_hygiene;
pub mod project_import;
pub mod runtime_links;
pub mod runtime_service;
pub mod selinux_canary;
pub mod storage;
pub mod system_properties;
mod thermal;
mod touch;
pub mod updater;
mod window;

pub use platform::{AndroidPlatform, PathPrompt, path_prompts};

/// The `AndroidApp` handle `run` registered, for code that runs inside
/// the gpui `App` without access to the one `android_main` received.
pub fn android_app() -> anyhow::Result<&'static android_activity::AndroidApp> {
    jni_env::android_app()
}

/// Push the user's `android_input.on_screen_keyboard` setting into
/// the runtime atomic the IME reconcile loop reads when deciding
/// whether to auto-show the soft keyboard on text-input focus.
///
/// Decoupled from any `Window` because the gate must hold even when
/// no `Pane` has rendered yet (e.g. during onboarding before a
/// project is open — without a Pane render the per-render write
/// path in `workspace::pane` never fires and the atomic stays at
/// its `true` default, defeating the setting). Call this from a
/// `cx.observe_global::<SettingsStore>` hook in the app entry so
/// settings changes propagate regardless of which window is on
/// screen.
pub fn set_on_screen_keyboard_enabled(enabled: bool) {
    ime::ON_SCREEN_KEYBOARD_ENABLED.store(enabled, std::sync::atomic::Ordering::Release);
}

/// Push the user's `android_input.programming_extras_row` setting
/// to the runtime atomic. The platform reconcile loop forwards
/// changes to Kotlin's `Activity.setProgrammingExtrasRowEnabled` so
/// the extras-row view is inflated / torn down without restart.
pub fn set_programming_extras_row_enabled(enabled: bool) {
    ime::EXTRAS_ROW_ENABLED.store(enabled, std::sync::atomic::Ordering::Release);
}

/// Read the current value of the extras-row atomic. Used by the
/// platform reconcile loop to drive the JNI push to Kotlin only on
/// transitions.
pub(crate) fn programming_extras_row_enabled() -> bool {
    ime::EXTRAS_ROW_ENABLED.load(std::sync::atomic::Ordering::Acquire)
}

/// Push the user's `android_input.invert_scroll` setting to the runtime
/// atomic that trackpad scrolls and the mouse wheel read. Same
/// independent-of-pane-render rationale as the others.
pub fn set_invert_scroll(enabled: bool) {
    ime::INVERT_SCROLL.store(enabled, std::sync::atomic::Ordering::Release);
}

/// Push the user's `android_input.display_dpi` override (0 or below 80 uses
/// the system display density; otherwise clamped to 80..=640 DPI).
pub fn set_display_dpi(dpi: u32) {
    display::set_display_dpi_override(dpi);
}

/// Top display cutout bounding rect in logical pixels for the primary window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TopCutout {
    pub left: gpui::Pixels,
    pub top: gpui::Pixels,
    pub right: gpui::Pixels,
    pub bottom: gpui::Pixels,
}

/// Returns the primary window's top display cutout in logical pixels, if any.
pub fn primary_top_cutout(scale_factor: f32) -> Option<TopCutout> {
    let reported = insets::reported(insets::PRIMARY_WINDOW_ID);
    if reported.top_cutout_right <= reported.top_cutout_left
        || reported.top_cutout_bottom <= reported.top_cutout_top
    {
        return None;
    }
    let scale = scale_factor.max(0.5);
    Some(TopCutout {
        left: gpui::px(reported.top_cutout_left as f32 / scale),
        top: gpui::px(reported.top_cutout_top as f32 / scale),
        right: gpui::px(reported.top_cutout_right as f32 / scale),
        bottom: gpui::px(reported.top_cutout_bottom as f32 / scale),
    })
}

/// Returns the primary window's top `systemBars()` inset (excluding cutouts)
/// in logical pixels — non-zero in split screen where Android keeps the status
/// bar visible above the app.
pub fn primary_system_bar_top(scale_factor: f32) -> gpui::Pixels {
    let reported = insets::reported(insets::PRIMARY_WINDOW_ID);
    gpui::px(reported.system_bar_top.max(0) as f32 / scale_factor.max(0.5))
}

/// Moves the main Android task to the background without terminating the
/// process, keeping terminals and language servers alive.
pub fn move_to_background() {
    let Ok(app) = android_app() else {
        return;
    };
    if let Err(error) = jni_env::call_window_method(app, None, "moveToBackground", "()V", &[]) {
        log::warn!("move_to_background failed: {error:#}");
    }
}

/// Whether the on-screen keyboard is showing, as Kotlin last reported it
/// (or as just requested, until Kotlin confirms).
pub fn soft_keyboard_visible() -> bool {
    ime::soft_keyboard_visible()
}

/// Whether a connected physical keyboard blocks the on-screen one: mice
/// that also report a keyboard don't count, and neither does any keyboard
/// while Android's "show on-screen keyboard while a physical keyboard is
/// connected" setting is on.
pub fn physical_keyboard_blocks_ime() -> bool {
    ime::physical_keyboard_blocks_ime()
}

use std::rc::Rc;

/// Run a gpui application backed by Android's GameActivity event loop.
///
/// Call this from your `android_main` no_mangle entry point. It constructs
/// the `AndroidPlatform`, hands it to `gpui::Application`, and drives the
/// run loop. Replaces the desktop/web `gpui_platform::application()` path
/// because we need to thread the `AndroidApp` through Platform construction.
///
/// `assets` is the source the SVG renderer uses to resolve `icons/...`,
/// `images/...`, and any other asset paths Zed's UI references. Pass
/// `assets::Assets` (the bundled RustEmbed source) for the typical case;
/// without an asset source icons render as blank rectangles.
pub fn run<A, F>(android_app: android_activity::AndroidApp, assets: A, on_finish_launching: F)
where
    A: gpui::AssetSource,
    F: 'static + FnOnce(&mut gpui::App),
{
    application(android_app, assets).run(on_finish_launching);
}

/// The `gpui::Application` [`run`] drives, for an app that registers
/// callbacks such as `on_open_urls` before running it.
pub fn application<A>(android_app: android_activity::AndroidApp, assets: A) -> gpui::Application
where
    A: gpui::AssetSource,
{
    // For action handlers and the updater's tasks, which run inside the gpui
    // App with no access to the AndroidApp passed in here.
    jni_env::register_android_app(android_app.clone());
    let platform: Rc<dyn gpui::Platform> = Rc::new(AndroidPlatform::new(android_app, false));
    gpui::Application::with_platform(platform).with_assets(assets)
}
