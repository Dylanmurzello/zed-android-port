//! Lets a finger move what gpui's drag and drop makes draggable, on Android.
//!
//! gpui starts a drag from mouse events only: a press on an element with
//! `on_drag`, then a move with the button held. A finger reaches gpui as
//! touches, so by itself it can't move a tab or a project panel entry. An
//! element with `on_drag` takes [`finger_drag_source`] as a child. When a long
//! press starts on the element, the child tells gpui_android, whose touch feed
//! (`crates/gpui_android/src/touch.rs`) sends the rest of that touch as a held
//! left button once the finger moves away. From there gpui's own drag and drop
//! runs, as it does for a mouse.
//!
//! The long press itself stays what it was: the element's tooltip opens, and a
//! finger lifted in place does what it did before.
//!
//! Remove this when gpui starts drags from touches;
//! `crates/gpui_android/docs/ahead-of-upstream.md` says what to check.

use gpui::{
    DispatchPhase, HitboxBehavior, IntoElement, LongPressEvent, Styled as _, TouchPhase, canvas,
};

/// A child that covers its parent, an element with `on_drag`, and reports the
/// long presses that start on it.
pub fn finger_drag_source() -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        |_, hitbox, window, _| {
            // In the capture phase, which runs before a tooltip on the element
            // claims the long press and stops it from reaching other listeners.
            window.on_mouse_event(move |event: &LongPressEvent, phase, window, _| {
                if phase == DispatchPhase::Capture
                    && event.phase == TouchPhase::Started
                    && hitbox.is_hovered(window)
                {
                    zdroid_hooks::long_press_started_on_drag_source();
                }
            });
        },
    )
    .absolute()
    .inset_0()
}
