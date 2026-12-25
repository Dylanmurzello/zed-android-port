# Ahead of upstream

Zdroid implements these because upstream Zed doesn't yet; at each Zed sync, check whether upstream now covers one, and if so take upstream's and delete ours.

Every behavior change outside `crates/gpui_android` and the app is gated with `cfg(target_os = "android")`, including the touch hit zones that read `Window::last_input_was_touch` (gpui_ios and gpui_web emit touch input too). What stays ungated is additions other platforms never call: `Panel::snap_size`, `AndroidBasicsSections`, `Workspace::drag_dock_edge`. Items (a) to (d) build on gpui's touch gesture recognizer (`gestures.rs`), which gets all finger input.

Since Zed 1.33, gpui is its own repository, [zed-industries/gpui](https://github.com/zed-industries/gpui), and Zdroid builds the revision Zed pins without changes. So nothing here patches gpui: an item gpui doesn't have lives in `crates/gpui_android` or behind a gate in a Zed crate, built on gpui's public API. One that can't be built that way waits for upstream. Paths below that start with `gpui:` are in that repository. Cargo keeps the pinned revision under `~/.cargo/git/checkouts/gpui-*/`, in a folder named after the first seven characters of the `rev` in the root `Cargo.toml`:

```sh
GPUI=$(ls -d ~/.cargo/git/checkouts/gpui-*/"$(grep -m1 -o 'zed-industries/gpui", rev = "[0-9a-f]*' Cargo.toml | grep -o '[0-9a-f]*$' | cut -c1-7)")
```

## (a) Two-finger tap and two-finger pan

A two-finger tap becomes a secondary click when the fingers lift, and a two-finger drag becomes one touch at the fingers' centroid, so it scrolls.

- Ours: `crates/gpui_android/src/touch.rs`, `TouchFeed` (`pointer_down`, `pointer_up`, `start_two_finger_pan`, `TwoFingerGesture`). Writeup: [two-finger-rightclick.md](workarounds/two-finger-rightclick.md).
- Builds on: `PlatformInput::Touch` and gpui's `TouchGestureRecognizer`, which follows one touch at a time.
- Landed upstream when: `gpui:crates/gpui/src/gestures.rs` recognizes more than one touch (its "additional touches are ignored" note is gone, or a two-finger or secondary-tap gesture appears).

## (b) Touch-drag claims

A touch drag that starts on a scrollbar thumb, an editor scrollbar, a pane splitter or a dock edge drags it instead of scrolling the content.

- Ours: `crates/ui/src/components/scrollbar.rs` (`ScrollbarElement::paint`), `crates/editor/src/element.rs` (`paint_scrollbars`), `crates/workspace/src/pane_group.rs` (`PaneAxisElement::paint`), `crates/workspace/src/dock.rs` (`touch_resize_listener`) with `Workspace::drag_dock_edge` in `crates/workspace/src/workspace.rs`.
- Builds on: `TouchDragEvent` and `Window::prevent_default` on its `Started` phase.
- Landed upstream when: `grep -rn TouchDragEvent crates/ui crates/editor crates/workspace` finds ungated listeners.

## (c) Long press

A long press in the editor selects the word (the line, in the gutter) and moving the finger extends the selection. In the terminal it does the same and opens the context menu on release.

- Ours: `crates/editor/src/element/mouse.rs` (`paint_mouse_listeners`), `crates/terminal_view/src/terminal_element.rs` (`register_mouse_listeners`, `deploy_long_press_context_menu`) and `TerminalView::deploy_long_press_context_menu` in `crates/terminal_view/src/terminal_view.rs`.
- Builds on: `LongPressEvent`, `Window::capture_long_press`, `Window::has_long_press_capture`.
- Landed upstream when: `grep -rn LongPressEvent crates/editor crates/terminal_view` finds ungated listeners.

## (d) Taps carry modifier keys

Taps carry the modifier keys held on a keyboard cover, so Ctrl+tap on a project panel entry marks it, as Ctrl+click does.

- Ours: `TouchFeed::pointer_up` in `crates/gpui_android/src/touch.rs`. A finger that lifts with a modifier held, within the touch slop and before the long press, is sent as a left click with those modifiers, and its touch is cancelled so that gpui's recognizer doesn't tap as well. A touch without modifiers stays gpui's own tap.
- Builds on: `PlatformInput::MouseDown` and `MouseUp`, and `GestureTuning`'s `touch_slop` and `long_press_duration`, the limits gpui's recognizer taps within.
- Limits: such a click is always a single click, since the recognizer, which counts double taps, doesn't see it. A tap that stops a glide also clicks when a modifier is held. Ctrl+tap doesn't open a link or a file path: Zed opens what it found under the pointer before the click, and a finger moves no pointer (BACKLOG.md, "Open from the 0.23.0 checks", has the cause and a fix).
- Landed upstream when: the recognizer's `Tap` in `gpui:crates/gpui/src/gestures.rs` no longer uses `Modifiers::default()`, or the `RecognizedTouchGesture::Tap` arm of `Window::dispatch_recognized_touch_gesture` in `gpui:crates/gpui/src/window.rs` sets the window's modifiers itself. Then delete the modifier branch in `pointer_up`, `OpenTouch::is_tap` and `TouchFeed::long_press_duration`.

## (e) Keyboard requests

The on-screen keyboard shows when the user clicks or taps a text field, including after the user hid it, and when a single-line editor (a picker, a search bar) gains focus. Focus moving any other way doesn't show it, as on Android.

- Ours: the left mouse down in `crates/editor/src/element/mouse.rs` (`paint_mouse_listeners`) and `crates/terminal_view/src/terminal_element.rs` (`register_mouse_listeners`), and `Editor::handle_focus` with `handle_blur` in `crates/editor/src/editor.rs` for single-line editors. On the platform side, `AndroidWindow::request_soft_keyboard` in `crates/gpui_android/src/window.rs`, and `reconcile_ime_for_window` in `crates/gpui_android/src/platform.rs`, which only hides the keyboard when focus leaves a text field.
- Builds on: `Window::request_virtual_keyboard`, as `EntityInputHandler`'s docs in `gpui:crates/gpui/src/input.rs` ask of text fields.
- Landed upstream when: `grep -rn request_virtual_keyboard crates/editor crates/terminal_view` finds ungated calls.

## (f) Tabs always show their close button

Zed shows a tab's close button on hover, which a finger can't do, so the app's defaults set `tabs.show_close_button` to `"always"`.

- Ours: `set_default_settings` in `crates/gpui_android/examples/zed_android/src/android_input.rs`.
- Builds on: the `tabs.show_close_button` setting (`ShowCloseButton`).
- Landed upstream when: `crates/workspace/src/pane.rs` shows the close button for touch input, for example by checking `Window::last_input_was_touch`.

## (g) Trackpad scrolls glide

A two-finger scroll on a trackpad keeps gliding after the fingers lift, with the velocity estimate and fling curve of touch pans, and a finger landing on the pad stops it. Android leaves that glide to the app, as UIKit does on iPadOS.

- Ours: `PointerFling` in `crates/gpui_android/src/events/fling.rs`, fed by `TrackpadScroll` in `crates/gpui_android/src/events/mouse.rs` and advanced once per vsync by `advance_trackpad_glide` in `crates/gpui_android/src/platform.rs`.
- Builds on: `ScrollPhysics` and `GestureTuning`, which are public. The velocity estimate and the fling curve aren't: `fling.rs` carries copies of `VelocityTracker`, `ScrollPhysics::fling_duration`, `ScrollPhysics::fling_distance` and `friction_spline` from `gpui:crates/gpui/src/gestures.rs`. When a sync changes that file, compare them (`git -C "$GPUI" log -p <old rev>..<new rev> -- crates/gpui/src/gestures.rs`) and carry over what changed, so that the glide keeps matching a touch fling.
- Landed upstream when: gpui synthesizes momentum for `ScrollSource::Pointer` scrolls. Upstream's iOS trackpad scrolling (zed-industries/zed#65805) says its scrolls stop when the fingers lift; check `gpui:crates/gpui_platform_ios` and `gpui:crates/gpui/src/window.rs` for pointer momentum. Then delete `fling.rs`.

## (h) Long press drags

A long press on a tab or a project panel entry, followed by a drag, moves it with gpui's own drag and drop. The long press itself stays gpui's: the element's tooltip opens, and a finger lifted in place does what it did before.

gpui starts a drag from mouse events only (`start_local_drag` is private to it, and only the `on_drag` listener's mouse move calls it), so the finger becomes a mouse for the drag:

- Ours, in Zed's files: `finger_drag_source` in `crates/workspace/src/finger_drag.rs`, a child of the tab (`render_tab` in `crates/workspace/src/pane.rs`) and of the project panel entry (`crates/project_panel/src/project_panel.rs`). It listens for the long press's start in the capture phase, without claiming it, and reports it with `zdroid_hooks::long_press_started_on_drag_source`. Only gpui's elements know where the drag sources are, which is why this part can't live in gpui_android.
- Ours, in gpui_android: `TouchFeed` (`src/touch.rs`) takes the report before the next touch event (`translate_motion` in `src/events.rs`). Once that touch leaves the touch slop, it sends a left press where the finger landed and the touch's moves as mouse moves with the button held, then the release where the finger lifts. A touch Android takes back releases at (-1, -1), away from every element, so nothing drops. gpui's recognizer keeps the touch, without its moves, until the drag ends; its cancellation then returns the window to touch modality.
- Builds on: `LongPressEvent`, `Window::on_mouse_event`, and gpui's `on_drag`, `on_drag_move` and `on_drop`.
- Limits: only the elements that carry `finger_drag_source` follow a finger. Zed's other `on_drag` elements (`grep -rn "\.on_drag(" crates --include='*.rs'`) need a mouse or trackpad: git panel entries, the debugger's pane tabs and memory view, collab channels, and the edges that resize by drag (the sidebar's, a picker's, table columns', the git graph's and the side-by-side diff's dividers). BACKLOG.md, "Upstream follow-ups", says how each kind would get a finger. Until 0.22.1 a patch inside gpui covered every `on_drag` element; Zdroid builds gpui unchanged since 0.23.0, which had no finger drags at all.
- Tests: `touch.rs` has the feed's. The whole path (motion events through `TouchFeed` into a gpui window with an `on_drag` element) ran on the build computer in a throwaway crate, since both files only build for Android.
- Landed upstream when: `grep -rn "LongPressEvent\|TouchDragEvent" "$GPUI"/crates/gpui/src/elements` finds a listener that starts a drag (at the revision Zed v1.34.0 pins, and on gpui's `main` on 2026-12-25, it finds only the tooltip's, in `interactivity/tooltip.rs`), or `on_drag` gains a touch source. Then delete `finger_drag.rs`, its two callers, `FingerDrag` in `touch.rs` and the two functions in `zdroid_hooks`: left in, both would act on the same long press.

## Upstream APIs Zdroid doesn't use yet

Upstream gpui has these, but nothing in Zed drives them yet, so Zdroid keeps its own behavior. At each Zed sync, run the grep; once it finds something, adopt the API.

- `TouchEvent::timestamp`: the time the platform sampled a touch, which the recognizer's velocity estimate uses in place of the dispatch time. With it, the batched samples of a `MotionEvent` (`getHistoricalX`, `getHistoricalEventTime`) could be replayed for a steadier fling. `TouchFeed` sends `None`, so gpui uses the dispatch time as before; gpui wants it on every event of a touch or on none. Adopt once flings feel uneven enough to matter, in `touch_input` in `crates/gpui_android/src/touch.rs`.
- `PlatformWindow::set_text_input_configuration`: gpui forwards each text field's `TextInputConfiguration` (autocorrect, autocapitalization, suggestions, the enter key's action), but Zed's editor doesn't supply one, so every field gets gpui's default of no autocorrect and no suggestions. Zdroid keeps choosing the `EditorInfo` per field kind (terminal or code editor) in `ImeHostView.onCreateInputConnection`. Adopt when `grep -rn "fn text_input_configuration" crates/editor` finds an implementation.
- `PlatformWindow::set_back_handler` and `set_back_enabled`: gpui's hooks for the Android back button and back gesture. Nothing in Zed calls them. Adopt when `grep -rn "set_back_handler\|set_back_enabled" crates --include='*.rs' | grep -v "^crates/gpui_android"` finds a caller.
- The `ime` part of `PlatformWindow::insets`: `AndroidWindow` reports it as zero, consumed the way `adjustResize` consumes it, because Zdroid shrinks the layout area above the keyboard itself (`AndroidWindowState::layout_bounds` in `crates/gpui_android/src/window.rs`). If Zed's workspace ever lays out with `Window::fully_visible_bounds` or `Window::insets` (`grep -rn "fully_visible_bounds\|\.insets()" crates/workspace crates/zed`), report the real `ime` inset and stop shrinking.
