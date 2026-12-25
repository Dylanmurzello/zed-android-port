//! Finger input for gpui.
//!
//! [`TouchFeed`] passes each finger on the touchscreen to gpui as raw
//! `PlatformInput::Touch` events, and gpui's recognizer (`gpui::gestures`) turns
//! them into taps, pans with momentum and long presses. That recognizer follows
//! one touch at a time, so `TouchFeed` resolves two-finger gestures itself: a
//! two-finger tap becomes a secondary click, and a two-finger drag a single touch
//! at the fingers' centroid. Its taps carry no modifiers either, so a tap with a
//! key held becomes a click here. And gpui's drag and drop follows the mouse, so
//! a long press on an element it can move goes on as a held left button once the
//! finger moves away.
//!
//! Each `AndroidWindowState` owns its own `TouchFeed`, so gestures in different
//! windows can't interfere.

use std::collections::HashMap;
use std::mem;
use std::time::{Duration, Instant};

use android_activity::input::{MotionAction, ToolType};
use gpui::{
    Modifiers, MouseButton, MouseMoveEvent, Pixels, PlatformInput, Point, TouchId, TouchPhase,
    point, px,
};

use crate::events::keyboard::modifiers_from_meta;
use crate::events::mouse::{button_down, button_up};
use crate::events::{Motion, MotionPointer};

/// How far each finger of a two-finger tap may move from where it landed,
/// in touch slops.
const TWO_FINGER_TAP_SLOP_FACTOR: f64 = 2.0;

/// How soon after the second finger lands the last finger must lift for the
/// gesture to be a two-finger tap.
const TWO_FINGER_TAP_TIMEOUT: Duration = Duration::from_millis(500);

/// A touch gpui has seen start and not yet end.
struct OpenTouch {
    id: TouchId,
    start: Point<Pixels>,
    position: Point<Pixels>,
    /// Whether the touch has left the touch slop around its start, which
    /// makes it a pan in gpui's recognizer for good.
    left_slop: bool,
    /// When gpui's recognizer turns the touch into a long press unless it
    /// moves first. `None` for a touch the recognizer doesn't follow.
    long_press_at: Option<Instant>,
    /// Whether the touch's long press started on an element that gpui's drag
    /// and drop can move, so that leaving the touch slop drags it.
    on_drag_source: bool,
}

impl OpenTouch {
    /// Whether lifting the finger now is a tap in gpui's recognizer.
    fn is_tap(&self, now: Instant) -> bool {
        !self.left_slop
            && self
                .long_press_at
                .is_some_and(|long_press_at| now < long_press_at)
    }
}

#[derive(Default)]
enum TwoFingerGesture {
    /// Fingers reach gpui as they are.
    #[default]
    None,
    /// A second finger landed while the first was still within the touch
    /// slop. The first finger's touch was cancelled, and nothing reaches
    /// gpui until the fingers lift (a secondary click) or move (a pan).
    Pending {
        /// Where the first finger landed: the secondary click goes there.
        anchor: Point<Pixels>,
        second_landed_at: Instant,
        /// The fingers' Android pointer ids and landing points.
        fingers: [(i32, Point<Pixels>); 2],
        one_lifted: bool,
    },
    /// The fingers moved: gpui sees one touch at their centroid.
    Panning { touch: OpenTouch, fingers: [i32; 2] },
    /// The two-finger gesture is over or became something else; the rest
    /// of it doesn't reach gpui.
    Ignored,
}

impl TwoFingerGesture {
    fn follows(&self, pointer_id: i32) -> bool {
        match self {
            Self::Pending { fingers, .. } => fingers.iter().any(|(id, _)| *id == pointer_id),
            Self::Panning { fingers, .. } => fingers.contains(&pointer_id),
            Self::None | Self::Ignored => false,
        }
    }
}

/// A finger moving an element with gpui's drag and drop, which starts and
/// follows a drag by mouse events only: the finger is a held left button from
/// where it left the touch slop until it lifts.
struct FingerDrag {
    pointer_id: i32,
    /// gpui's recognizer keeps the touch, without its moves, until the drag
    /// ends. Cancelling it then puts the window back in touch modality, in
    /// which gpui applies no hover styles and Zed sizes its handles for
    /// fingers.
    touch_id: TouchId,
    position: Point<Pixels>,
}

/// Feeds one window's finger input to gpui's touch gesture recognizer.
pub(crate) struct TouchFeed {
    touch_slop: Pixels,
    long_press_duration: Duration,
    /// gpui forbids reusing a `TouchId`, and Android numbers pointers from
    /// 0 again in every gesture, so ids come from a counter that only grows.
    next_touch_id: u64,
    /// By Android pointer id.
    open_touches: HashMap<i32, OpenTouch>,
    two_finger: TwoFingerGesture,
    drag: Option<FingerDrag>,
}

impl TouchFeed {
    /// `touch_slop` and `long_press_duration` are the window's
    /// `GestureTuning` values, which gpui's recognizer uses too.
    pub(crate) fn new(touch_slop: Pixels, long_press_duration: Duration) -> Self {
        Self {
            touch_slop,
            long_press_duration,
            next_touch_id: 0,
            open_touches: HashMap::default(),
            two_finger: TwoFingerGesture::None,
            drag: None,
        }
    }

    /// The long press that gpui's recognizer made of the touch it follows
    /// started on an element that gpui's drag and drop can move
    /// (`zdroid_hooks::take_long_press_on_drag_source`). The caller says so
    /// before it passes on the event that came after the long press.
    pub(crate) fn long_press_started_on_drag_source(&mut self, now: Instant) {
        for touch in self.open_touches.values_mut() {
            touch.on_drag_source = !touch.left_slop
                && touch
                    .long_press_at
                    .is_some_and(|long_press_at| now >= long_press_at);
        }
    }

    /// `now` is when the event arrived. Batched history samples aren't
    /// replayed: the touches carry no sample time (`TouchEvent::timestamp`),
    /// so gpui stamps them as they arrive, and replayed samples would look
    /// simultaneous and distort the fling speed.
    pub(crate) fn on_event(&mut self, event: &Motion, now: Instant) -> Vec<PlatformInput> {
        let mut out = Vec::new();
        let modifiers = modifiers_from_meta(event.meta_state);
        match event.action {
            MotionAction::Down => {
                self.cancel_all(modifiers, &mut out);
                if let Some(pointer) = event.pointers.first()
                    && !is_palm(pointer)
                {
                    self.start(pointer, now, &mut out);
                }
            }
            MotionAction::PointerDown => {
                self.reject_palms(event, &mut out);
                if let Some(pointer) = event.pointers.get(event.action_index)
                    && !is_palm(pointer)
                {
                    self.pointer_down(pointer, now, &mut out);
                }
            }
            MotionAction::Move => {
                self.reject_palms(event, &mut out);
                self.pointers_moved(event, &mut out);
            }
            MotionAction::PointerUp => {
                self.reject_palms(event, &mut out);
                if let Some(pointer) = event.pointers.get(event.action_index) {
                    self.pointer_up(pointer, event, now, &mut out);
                }
            }
            MotionAction::Up => {
                self.reject_palms(event, &mut out);
                if let Some(pointer) = event.pointers.first() {
                    self.pointer_up(pointer, event, now, &mut out);
                }
                self.cancel_all(modifiers, &mut out);
            }
            MotionAction::Cancel => self.cancel_all(modifiers, &mut out),
            _ => {}
        }
        out
    }

    fn start(&mut self, pointer: &MotionPointer, now: Instant, out: &mut Vec<PlatformInput>) {
        if let Some(touch) = self.open_touches.remove(&pointer.id) {
            out.push(touch_input(touch.id, TouchPhase::Cancelled, touch.position));
        }
        let Some(id) = self.allocate_touch_id() else {
            return;
        };
        // gpui's recognizer follows the first touch to land and ignores the
        // others until it lifts. `now` is from before gpui sees the touch, so
        // this is no later than the recognizer's own deadline.
        let long_press_at = self
            .open_touches
            .is_empty()
            .then(|| now + self.long_press_duration);
        self.open_touches.insert(
            pointer.id,
            OpenTouch {
                id,
                start: pointer.position,
                position: pointer.position,
                left_slop: false,
                long_press_at,
                on_drag_source: false,
            },
        );
        out.push(touch_input(id, TouchPhase::Started, pointer.position));
    }

    fn allocate_touch_id(&mut self) -> Option<TouchId> {
        let id = TouchId(self.next_touch_id);
        let Some(next_touch_id) = self.next_touch_id.checked_add(1) else {
            log::error!("touch: exhausted touch identifiers");
            return None;
        };
        self.next_touch_id = next_touch_id;
        Some(id)
    }

    fn pointer_down(
        &mut self,
        pointer: &MotionPointer,
        now: Instant,
        out: &mut Vec<PlatformInput>,
    ) {
        // A drag follows one finger, as it follows one mouse.
        if self.drag.is_some() {
            return;
        }
        match self.two_finger {
            TwoFingerGesture::None => {
                if let Some(first_pointer_id) = self.sole_touch_within_slop()
                    && let Some(first) = self.open_touches.remove(&first_pointer_id)
                {
                    out.push(touch_input(first.id, TouchPhase::Cancelled, first.position));
                    self.two_finger = TwoFingerGesture::Pending {
                        anchor: first.start,
                        second_landed_at: now,
                        fingers: [
                            (first_pointer_id, first.start),
                            (pointer.id, pointer.position),
                        ],
                        one_lifted: false,
                    };
                } else {
                    // gpui ignores it while it follows the first finger.
                    self.start(pointer, now, out);
                }
            }
            TwoFingerGesture::Pending { .. } | TwoFingerGesture::Panning { .. } => {
                self.ignore_two_finger_gesture(out);
            }
            TwoFingerGesture::Ignored => {}
        }
    }

    /// The Android pointer id of the only open touch, if it hasn't left the
    /// touch slop.
    fn sole_touch_within_slop(&self) -> Option<i32> {
        if self.open_touches.len() != 1 {
            return None;
        }
        self.open_touches
            .iter()
            .find(|(_, touch)| !touch.left_slop)
            .map(|(pointer_id, _)| *pointer_id)
    }

    fn pointers_moved(&mut self, event: &Motion, out: &mut Vec<PlatformInput>) {
        let touch_slop = f64::from(self.touch_slop);
        let modifiers = modifiers_from_meta(event.meta_state);
        if let Some(drag) = &mut self.drag
            && let Some(pointer) = event
                .pointers
                .iter()
                .find(|pointer| pointer.id == drag.pointer_id)
            && pointer.position != drag.position
        {
            drag.position = pointer.position;
            out.push(pointer_move(
                pointer.position,
                Some(MouseButton::Left),
                modifiers,
            ));
        }
        for pointer in &event.pointers {
            let Some(touch) = self.open_touches.get_mut(&pointer.id) else {
                continue;
            };
            if touch.position == pointer.position {
                continue;
            }
            let left_slop = (pointer.position - touch.start).magnitude() > touch_slop;
            if touch.on_drag_source && left_slop {
                // The press goes where the finger landed, on the element the
                // long press started on. gpui's recognizer would pan from this
                // move on if nothing claimed the long press, so it gets no more
                // of the touch's moves.
                let (touch_id, start) = (touch.id, touch.start);
                self.open_touches.remove(&pointer.id);
                out.push(button_down(MouseButton::Left, start, modifiers, 1));
                out.push(pointer_move(
                    pointer.position,
                    Some(MouseButton::Left),
                    modifiers,
                ));
                self.drag = Some(FingerDrag {
                    pointer_id: pointer.id,
                    touch_id,
                    position: pointer.position,
                });
                continue;
            }
            touch.position = pointer.position;
            touch.left_slop |= left_slop;
            out.push(touch_input(touch.id, TouchPhase::Moved, pointer.position));
        }

        match &mut self.two_finger {
            TwoFingerGesture::Pending {
                fingers,
                one_lifted,
                ..
            } => {
                let tap_slop = touch_slop * TWO_FINGER_TAP_SLOP_FACTOR;
                let moved = fingers.iter().any(|(pointer_id, landing_point)| {
                    event.pointers.iter().any(|pointer| {
                        pointer.id == *pointer_id
                            && (pointer.position - *landing_point).magnitude() > tap_slop
                    })
                });
                if !moved {
                    return;
                }
                let fingers = [fingers[0].0, fingers[1].0];
                let one_lifted = *one_lifted;
                self.two_finger = if one_lifted {
                    TwoFingerGesture::Ignored
                } else {
                    self.start_two_finger_pan(event, fingers, out)
                };
            }
            TwoFingerGesture::Panning { touch, fingers } => {
                if let Some(centroid) = centroid_of(&event.pointers, fingers)
                    && centroid != touch.position
                {
                    touch.position = centroid;
                    out.push(touch_input(touch.id, TouchPhase::Moved, centroid));
                }
            }
            TwoFingerGesture::None | TwoFingerGesture::Ignored => {}
        }
    }

    fn start_two_finger_pan(
        &mut self,
        event: &Motion,
        fingers: [i32; 2],
        out: &mut Vec<PlatformInput>,
    ) -> TwoFingerGesture {
        let Some(centroid) = centroid_of(&event.pointers, &fingers) else {
            return TwoFingerGesture::Ignored;
        };
        let Some(id) = self.allocate_touch_id() else {
            return TwoFingerGesture::Ignored;
        };
        out.push(touch_input(id, TouchPhase::Started, centroid));
        TwoFingerGesture::Panning {
            touch: OpenTouch {
                id,
                start: centroid,
                position: centroid,
                left_slop: false,
                long_press_at: None,
                on_drag_source: false,
            },
            fingers,
        }
    }

    fn pointer_up(
        &mut self,
        pointer: &MotionPointer,
        event: &Motion,
        now: Instant,
        out: &mut Vec<PlatformInput>,
    ) {
        let modifiers = modifiers_from_meta(event.meta_state);
        if self
            .drag
            .as_ref()
            .is_some_and(|drag| drag.pointer_id == pointer.id)
        {
            let dropped_at = (!event.canceled).then_some(pointer.position);
            self.end_drag(dropped_at, modifiers, out);
            return;
        }
        if let Some(touch) = self.open_touches.remove(&pointer.id) {
            if event.canceled {
                out.push(touch_input(
                    touch.id,
                    TouchPhase::Cancelled,
                    pointer.position,
                ));
            } else if modifiers.modified() && touch.is_tap(now) {
                // gpui's recognizer builds its taps without modifiers, so a
                // tap with a key held, such as Ctrl+tap on a link, is clicked
                // here instead. Each is a single click: the recognizer, which
                // counts double taps, doesn't see them.
                out.push(touch_input(
                    touch.id,
                    TouchPhase::Cancelled,
                    pointer.position,
                ));
                out.push(button_down(
                    MouseButton::Left,
                    pointer.position,
                    modifiers,
                    1,
                ));
                out.push(button_up(MouseButton::Left, pointer.position, modifiers, 1));
            } else {
                out.push(touch_input(touch.id, TouchPhase::Ended, pointer.position));
            }
        }
        if !self.two_finger.follows(pointer.id) {
            return;
        }
        if event.canceled {
            self.ignore_two_finger_gesture(out);
            return;
        }
        match &mut self.two_finger {
            TwoFingerGesture::Pending {
                anchor,
                second_landed_at,
                one_lifted,
                ..
            } => {
                if !*one_lifted {
                    *one_lifted = true;
                    return;
                }
                let anchor = *anchor;
                let tapped =
                    now.saturating_duration_since(*second_landed_at) <= TWO_FINGER_TAP_TIMEOUT;
                self.two_finger = TwoFingerGesture::Ignored;
                if tapped {
                    out.push(button_down(MouseButton::Right, anchor, modifiers, 1));
                    out.push(button_up(MouseButton::Right, anchor, modifiers, 1));
                }
            }
            TwoFingerGesture::Panning { touch, .. } => {
                out.push(touch_input(touch.id, TouchPhase::Ended, touch.position));
                self.two_finger = TwoFingerGesture::Ignored;
            }
            TwoFingerGesture::None | TwoFingerGesture::Ignored => {}
        }
    }

    /// Ends the drag: with a drop where the finger lifted, or, when Android
    /// took the touch back (`dropped_at` is `None`), with a release away from
    /// every element, so that nothing drops or clicks.
    fn end_drag(
        &mut self,
        dropped_at: Option<Point<Pixels>>,
        modifiers: Modifiers,
        out: &mut Vec<PlatformInput>,
    ) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        let nowhere = point(px(-1.), px(-1.));
        out.push(button_up(
            MouseButton::Left,
            dropped_at.unwrap_or(nowhere),
            modifiers,
            1,
        ));
        if dropped_at.is_some() {
            // A lifted finger points at nothing. Left where the drop was, the
            // pointer would open the tooltip of the element under it.
            out.push(pointer_move(nowhere, None, modifiers));
        }
        out.push(touch_input(drag.touch_id, TouchPhase::Cancelled, nowhere));
    }

    /// Palms reach gpui as cancelled touches and end a drag or a two-finger
    /// gesture they're part of.
    fn reject_palms(&mut self, event: &Motion, out: &mut Vec<PlatformInput>) {
        for pointer in event.pointers.iter().filter(|pointer| is_palm(pointer)) {
            if self
                .drag
                .as_ref()
                .is_some_and(|drag| drag.pointer_id == pointer.id)
            {
                self.end_drag(None, modifiers_from_meta(event.meta_state), out);
            }
            if let Some(touch) = self.open_touches.remove(&pointer.id) {
                out.push(touch_input(
                    touch.id,
                    TouchPhase::Cancelled,
                    pointer.position,
                ));
            }
            if self.two_finger.follows(pointer.id) {
                self.ignore_two_finger_gesture(out);
            }
        }
    }

    fn ignore_two_finger_gesture(&mut self, out: &mut Vec<PlatformInput>) {
        if let TwoFingerGesture::Panning { touch, .. } =
            mem::replace(&mut self.two_finger, TwoFingerGesture::Ignored)
        {
            out.push(touch_input(touch.id, TouchPhase::Cancelled, touch.position));
        }
    }

    fn cancel_all(&mut self, modifiers: Modifiers, out: &mut Vec<PlatformInput>) {
        self.end_drag(None, modifiers, out);
        for (_, touch) in self.open_touches.drain() {
            out.push(touch_input(touch.id, TouchPhase::Cancelled, touch.position));
        }
        if let TwoFingerGesture::Panning { touch, .. } = mem::take(&mut self.two_finger) {
            out.push(touch_input(touch.id, TouchPhase::Cancelled, touch.position));
        }
    }
}

/// The centroid of the given pointers, if the event has all of them.
fn centroid_of(pointers: &[MotionPointer], pointer_ids: &[i32]) -> Option<Point<Pixels>> {
    let mut sum = Point::<Pixels>::default();
    for pointer_id in pointer_ids {
        let pointer = pointers.iter().find(|pointer| pointer.id == *pointer_id)?;
        sum = sum + pointer.position;
    }
    let count = pointer_ids.len() as f32;
    (count > 0.0).then(|| point(sum.x / count, sum.y / count))
}

/// `MotionEvent.TOOL_TYPE_PALM`: the system decided this contact is a palm resting
/// on the screen.
fn is_palm(pointer: &MotionPointer) -> bool {
    pointer.tool == ToolType::Palm
}

fn pointer_move(
    position: Point<Pixels>,
    pressed_button: Option<MouseButton>,
    modifiers: Modifiers,
) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position,
        pressed_button,
        modifiers,
    })
}

fn touch_input(id: TouchId, phase: TouchPhase, position: Point<Pixels>) -> PlatformInput {
    PlatformInput::Touch(gpui::TouchEvent {
        id,
        phase,
        position,
        predicted_position: None,
        force: None,
        timestamp: None,
    })
}

#[cfg(test)]
mod tests {
    use android_activity::input::{MetaState, Source};

    use super::*;

    #[derive(Debug, PartialEq)]
    enum Output {
        Touch(u64, TouchPhase, (f32, f32)),
        PrimaryDown((f32, f32), Modifiers),
        PrimaryUp((f32, f32), Modifiers),
        SecondaryDown((f32, f32)),
        SecondaryUp((f32, f32)),
        PointerMove((f32, f32), Option<MouseButton>),
    }

    fn outputs(inputs: Vec<PlatformInput>) -> Vec<Output> {
        let coordinates = |position: Point<Pixels>| (f32::from(position.x), f32::from(position.y));
        inputs
            .into_iter()
            .map(|input| match input {
                PlatformInput::Touch(touch) => {
                    Output::Touch(touch.id.0, touch.phase, coordinates(touch.position))
                }
                PlatformInput::MouseDown(down) if down.button == MouseButton::Left => {
                    assert_eq!(down.click_count, 1);
                    Output::PrimaryDown(coordinates(down.position), down.modifiers)
                }
                PlatformInput::MouseUp(up) if up.button == MouseButton::Left => {
                    assert_eq!(up.click_count, 1);
                    Output::PrimaryUp(coordinates(up.position), up.modifiers)
                }
                PlatformInput::MouseDown(down) if down.button == MouseButton::Right => {
                    Output::SecondaryDown(coordinates(down.position))
                }
                PlatformInput::MouseUp(up) if up.button == MouseButton::Right => {
                    Output::SecondaryUp(coordinates(up.position))
                }
                PlatformInput::MouseMove(moved) => {
                    Output::PointerMove(coordinates(moved.position), moved.pressed_button)
                }
                other => panic!("unexpected input {other:?}"),
            })
            .collect()
    }

    fn finger(id: i32, x: f32, y: f32) -> MotionPointer {
        MotionPointer {
            id,
            position: point(px(x), px(y)),
            tool: ToolType::Finger,
        }
    }

    fn palm(id: i32, x: f32, y: f32) -> MotionPointer {
        MotionPointer {
            tool: ToolType::Palm,
            ..finger(id, x, y)
        }
    }

    fn event_at(action: MotionAction, action_index: usize, pointers: Vec<MotionPointer>) -> Motion {
        Motion {
            action,
            action_index,
            source: Source::Touchscreen,
            meta_state: MetaState(0),
            button_state: 0,
            canceled: false,
            classification: crate::events::CLASSIFICATION_NONE,
            vscroll: 0.0,
            hscroll: 0.0,
            pointers,
        }
    }

    fn event(action: MotionAction, pointers: Vec<MotionPointer>) -> Motion {
        event_at(action, 0, pointers)
    }

    const LONG_PRESS: Duration = Duration::from_millis(400);

    /// `KeyEvent.META_CTRL_ON`.
    const META_CTRL_ON: u32 = 0x1000;

    fn feed() -> TouchFeed {
        TouchFeed::new(px(8.0), LONG_PRESS)
    }

    fn with_control(mut event: Motion) -> Motion {
        event.meta_state = MetaState(META_CTRL_ON);
        event
    }

    #[test]
    fn a_tap_with_a_modifier_held_is_a_click_with_it() {
        let mut feed = feed();
        let now = Instant::now();
        let down = with_control(event(MotionAction::Down, vec![finger(0, 10.0, 10.0)]));
        let up = with_control(event(MotionAction::Up, vec![finger(0, 12.0, 10.0)]));
        assert_eq!(
            outputs(feed.on_event(&down, now)),
            [Output::Touch(0, TouchPhase::Started, (10.0, 10.0))]
        );
        assert_eq!(
            outputs(feed.on_event(&up, now + LONG_PRESS / 2)),
            [
                Output::Touch(0, TouchPhase::Cancelled, (12.0, 10.0)),
                Output::PrimaryDown((12.0, 10.0), Modifiers::control()),
                Output::PrimaryUp((12.0, 10.0), Modifiers::control()),
            ]
        );
    }

    #[test]
    fn a_modifier_leaves_long_presses_and_pans_to_gpui() {
        let mut feed = feed();
        let now = Instant::now();
        let down = with_control(event(MotionAction::Down, vec![finger(0, 10.0, 10.0)]));
        let up = with_control(event(MotionAction::Up, vec![finger(0, 10.0, 10.0)]));
        feed.on_event(&down, now);
        assert_eq!(
            outputs(feed.on_event(&up, now + LONG_PRESS)),
            [Output::Touch(0, TouchPhase::Ended, (10.0, 10.0))]
        );

        feed.on_event(&down, now);
        let moved = with_control(event(MotionAction::Move, vec![finger(0, 10.0, 40.0)]));
        feed.on_event(&moved, now);
        let back = with_control(event(MotionAction::Up, vec![finger(0, 10.0, 10.0)]));
        assert_eq!(
            outputs(feed.on_event(&back, now)),
            [Output::Touch(1, TouchPhase::Ended, (10.0, 10.0))]
        );
    }

    #[test]
    fn a_modifier_tap_needs_the_touch_gpui_follows() {
        let mut feed = feed();
        let now = Instant::now();
        feed.on_event(&event(MotionAction::Down, vec![finger(0, 10.0, 10.0)]), now);
        feed.on_event(&event(MotionAction::Move, vec![finger(0, 10.0, 40.0)]), now);
        let second_down = event_at(
            MotionAction::PointerDown,
            1,
            vec![finger(0, 10.0, 40.0), finger(1, 200.0, 200.0)],
        );
        assert_eq!(
            outputs(feed.on_event(&second_down, now)),
            [Output::Touch(1, TouchPhase::Started, (200.0, 200.0))]
        );
        let second_up = with_control(event_at(
            MotionAction::PointerUp,
            1,
            vec![finger(0, 10.0, 40.0), finger(1, 200.0, 200.0)],
        ));
        assert_eq!(
            outputs(feed.on_event(&second_up, now)),
            [Output::Touch(1, TouchPhase::Ended, (200.0, 200.0))]
        );
    }

    #[test]
    fn touch_ids_are_never_reused() {
        let mut feed = feed();
        let now = Instant::now();
        let down = event(MotionAction::Down, vec![finger(0, 10.0, 10.0)]);
        let up = event(MotionAction::Up, vec![finger(0, 10.0, 10.0)]);
        assert_eq!(
            outputs(feed.on_event(&down, now)),
            [Output::Touch(0, TouchPhase::Started, (10.0, 10.0))]
        );
        assert_eq!(
            outputs(feed.on_event(&up, now)),
            [Output::Touch(0, TouchPhase::Ended, (10.0, 10.0))]
        );
        assert_eq!(
            outputs(feed.on_event(&down, now)),
            [Output::Touch(1, TouchPhase::Started, (10.0, 10.0))]
        );
    }

    #[test]
    fn down_cancels_a_touch_left_open() {
        let mut feed = feed();
        let now = Instant::now();
        feed.on_event(&event(MotionAction::Down, vec![finger(0, 10.0, 10.0)]), now);
        assert_eq!(
            outputs(feed.on_event(&event(MotionAction::Down, vec![finger(0, 30.0, 30.0)]), now)),
            [
                Output::Touch(0, TouchPhase::Cancelled, (10.0, 10.0)),
                Output::Touch(1, TouchPhase::Started, (30.0, 30.0)),
            ]
        );
    }

    #[test]
    fn canceled_lift_and_palm_cancel_the_touch() {
        let mut feed = feed();
        let now = Instant::now();
        feed.on_event(&event(MotionAction::Down, vec![finger(0, 10.0, 10.0)]), now);
        let mut up = event(MotionAction::Up, vec![finger(0, 10.0, 10.0)]);
        up.canceled = true;
        assert_eq!(
            outputs(feed.on_event(&up, now)),
            [Output::Touch(0, TouchPhase::Cancelled, (10.0, 10.0))]
        );

        feed.on_event(&event(MotionAction::Down, vec![finger(0, 10.0, 10.0)]), now);
        let moved = event(MotionAction::Move, vec![palm(0, 12.0, 10.0)]);
        assert_eq!(
            outputs(feed.on_event(&moved, now)),
            [Output::Touch(1, TouchPhase::Cancelled, (12.0, 10.0))]
        );
        let up = event(MotionAction::Up, vec![palm(0, 12.0, 10.0)]);
        assert!(outputs(feed.on_event(&up, now)).is_empty());
    }

    #[test]
    fn two_finger_tap_clicks_secondary_on_lift() {
        let mut feed = feed();
        let start = Instant::now();
        let second_landed = start + Duration::from_millis(50);
        feed.on_event(
            &event(MotionAction::Down, vec![finger(0, 100.0, 100.0)]),
            start,
        );
        let second_down = event_at(
            MotionAction::PointerDown,
            1,
            vec![finger(0, 101.0, 100.0), finger(1, 200.0, 100.0)],
        );
        assert_eq!(
            outputs(feed.on_event(&second_down, second_landed)),
            [Output::Touch(0, TouchPhase::Cancelled, (100.0, 100.0))]
        );
        let jitter = event(
            MotionAction::Move,
            vec![finger(0, 104.0, 100.0), finger(1, 203.0, 100.0)],
        );
        assert!(outputs(feed.on_event(&jitter, second_landed)).is_empty());
        let first_up = event_at(
            MotionAction::PointerUp,
            1,
            vec![finger(0, 104.0, 100.0), finger(1, 203.0, 100.0)],
        );
        assert!(
            outputs(feed.on_event(&first_up, second_landed + Duration::from_millis(150)))
                .is_empty()
        );
        let last_up = event(MotionAction::Up, vec![finger(0, 104.0, 100.0)]);
        assert_eq!(
            outputs(feed.on_event(&last_up, second_landed + Duration::from_millis(200))),
            [
                Output::SecondaryDown((100.0, 100.0)),
                Output::SecondaryUp((100.0, 100.0)),
            ]
        );
    }

    #[test]
    fn slow_two_finger_tap_does_nothing() {
        let mut feed = feed();
        let start = Instant::now();
        feed.on_event(
            &event(MotionAction::Down, vec![finger(0, 100.0, 100.0)]),
            start,
        );
        feed.on_event(
            &event_at(
                MotionAction::PointerDown,
                1,
                vec![finger(0, 100.0, 100.0), finger(1, 200.0, 100.0)],
            ),
            start,
        );
        let late = start + TWO_FINGER_TAP_TIMEOUT + Duration::from_millis(1);
        let first_up = event_at(
            MotionAction::PointerUp,
            1,
            vec![finger(0, 100.0, 100.0), finger(1, 200.0, 100.0)],
        );
        assert!(outputs(feed.on_event(&first_up, late)).is_empty());
        let last_up = event(MotionAction::Up, vec![finger(0, 100.0, 100.0)]);
        assert!(outputs(feed.on_event(&last_up, late)).is_empty());
    }

    #[test]
    fn two_finger_drag_pans_at_the_centroid() {
        let mut feed = feed();
        let now = Instant::now();
        feed.on_event(
            &event(MotionAction::Down, vec![finger(0, 100.0, 100.0)]),
            now,
        );
        feed.on_event(
            &event_at(
                MotionAction::PointerDown,
                1,
                vec![finger(0, 100.0, 100.0), finger(1, 200.0, 100.0)],
            ),
            now,
        );
        let drag = event(
            MotionAction::Move,
            vec![finger(0, 100.0, 130.0), finger(1, 200.0, 130.0)],
        );
        assert_eq!(
            outputs(feed.on_event(&drag, now)),
            [Output::Touch(1, TouchPhase::Started, (150.0, 130.0))]
        );
        let drag = event(
            MotionAction::Move,
            vec![finger(0, 100.0, 140.0), finger(1, 200.0, 140.0)],
        );
        assert_eq!(
            outputs(feed.on_event(&drag, now)),
            [Output::Touch(1, TouchPhase::Moved, (150.0, 140.0))]
        );
        let first_up = event_at(
            MotionAction::PointerUp,
            0,
            vec![finger(0, 100.0, 140.0), finger(1, 200.0, 140.0)],
        );
        assert_eq!(
            outputs(feed.on_event(&first_up, now)),
            [Output::Touch(1, TouchPhase::Ended, (150.0, 140.0))]
        );
        let drag = event(MotionAction::Move, vec![finger(1, 200.0, 160.0)]);
        assert!(outputs(feed.on_event(&drag, now)).is_empty());
        let last_up = event(MotionAction::Up, vec![finger(1, 200.0, 160.0)]);
        assert!(outputs(feed.on_event(&last_up, now)).is_empty());
    }

    #[test]
    fn third_finger_cancels_the_pan() {
        let mut feed = feed();
        let now = Instant::now();
        feed.on_event(
            &event(MotionAction::Down, vec![finger(0, 100.0, 100.0)]),
            now,
        );
        feed.on_event(
            &event_at(
                MotionAction::PointerDown,
                1,
                vec![finger(0, 100.0, 100.0), finger(1, 200.0, 100.0)],
            ),
            now,
        );
        feed.on_event(
            &event(
                MotionAction::Move,
                vec![finger(0, 100.0, 130.0), finger(1, 200.0, 130.0)],
            ),
            now,
        );
        let third_down = event_at(
            MotionAction::PointerDown,
            2,
            vec![
                finger(0, 100.0, 130.0),
                finger(1, 200.0, 130.0),
                finger(2, 300.0, 130.0),
            ],
        );
        assert_eq!(
            outputs(feed.on_event(&third_down, now)),
            [Output::Touch(1, TouchPhase::Cancelled, (150.0, 130.0))]
        );
        let drag = event(
            MotionAction::Move,
            vec![
                finger(0, 100.0, 160.0),
                finger(1, 200.0, 160.0),
                finger(2, 300.0, 160.0),
            ],
        );
        assert!(outputs(feed.on_event(&drag, now)).is_empty());
    }

    #[test]
    fn second_finger_after_the_first_left_the_slop_is_forwarded() {
        let mut feed = feed();
        let now = Instant::now();
        feed.on_event(
            &event(MotionAction::Down, vec![finger(0, 100.0, 100.0)]),
            now,
        );
        let drag = event(MotionAction::Move, vec![finger(0, 100.0, 120.0)]);
        assert_eq!(
            outputs(feed.on_event(&drag, now)),
            [Output::Touch(0, TouchPhase::Moved, (100.0, 120.0))]
        );
        let second_down = event_at(
            MotionAction::PointerDown,
            1,
            vec![finger(0, 100.0, 120.0), finger(1, 200.0, 100.0)],
        );
        assert_eq!(
            outputs(feed.on_event(&second_down, now)),
            [Output::Touch(1, TouchPhase::Started, (200.0, 100.0))]
        );
        let first_up = event_at(
            MotionAction::PointerUp,
            0,
            vec![finger(0, 100.0, 120.0), finger(1, 200.0, 100.0)],
        );
        assert_eq!(
            outputs(feed.on_event(&first_up, now)),
            [Output::Touch(0, TouchPhase::Ended, (100.0, 120.0))]
        );
        let last_up = event(MotionAction::Up, vec![finger(1, 200.0, 100.0)]);
        assert_eq!(
            outputs(feed.on_event(&last_up, now)),
            [Output::Touch(1, TouchPhase::Ended, (200.0, 100.0))]
        );
    }

    /// Lands a finger at (10, 20) and holds it until gpui's long press, which
    /// an element gpui can drag reports. Returns the time after it.
    fn long_press_on_drag_source(feed: &mut TouchFeed) -> Instant {
        let landed = Instant::now();
        feed.on_event(
            &event(MotionAction::Down, vec![finger(0, 10.0, 20.0)]),
            landed,
        );
        let held = landed + LONG_PRESS + Duration::from_millis(1);
        feed.long_press_started_on_drag_source(held);
        held
    }

    #[test]
    fn a_long_press_on_a_drag_source_goes_on_as_a_held_button() {
        let mut feed = feed();
        let held = long_press_on_drag_source(&mut feed);

        let within_slop = event(MotionAction::Move, vec![finger(0, 13.0, 20.0)]);
        assert_eq!(
            outputs(feed.on_event(&within_slop, held)),
            [Output::Touch(0, TouchPhase::Moved, (13.0, 20.0))]
        );
        let leaves_slop = with_control(event(MotionAction::Move, vec![finger(0, 30.0, 20.0)]));
        assert_eq!(
            outputs(feed.on_event(&leaves_slop, held)),
            [
                Output::PrimaryDown((10.0, 20.0), Modifiers::control()),
                Output::PointerMove((30.0, 20.0), Some(MouseButton::Left)),
            ]
        );
        let moved = event(MotionAction::Move, vec![finger(0, 90.0, 40.0)]);
        assert_eq!(
            outputs(feed.on_event(&moved, held)),
            [Output::PointerMove((90.0, 40.0), Some(MouseButton::Left))]
        );
        assert!(outputs(feed.on_event(&moved, held)).is_empty());
        let up = event(MotionAction::Up, vec![finger(0, 90.0, 40.0)]);
        assert_eq!(
            outputs(feed.on_event(&up, held)),
            [
                Output::PrimaryUp((90.0, 40.0), Modifiers::default()),
                Output::PointerMove((-1.0, -1.0), None),
                Output::Touch(0, TouchPhase::Cancelled, (-1.0, -1.0)),
            ]
        );

        // The next touch is gpui's again.
        feed.on_event(
            &event(MotionAction::Down, vec![finger(0, 10.0, 20.0)]),
            held,
        );
        let pan = event(MotionAction::Move, vec![finger(0, 30.0, 20.0)]);
        assert_eq!(
            outputs(feed.on_event(&pan, held + LONG_PRESS * 2)),
            [Output::Touch(1, TouchPhase::Moved, (30.0, 20.0))]
        );
    }

    #[test]
    fn a_long_press_elsewhere_stays_a_touch() {
        let mut feed = feed();
        let landed = Instant::now();
        feed.on_event(
            &event(MotionAction::Down, vec![finger(0, 10.0, 20.0)]),
            landed,
        );
        let held = landed + LONG_PRESS + Duration::from_millis(1);
        let moved = event(MotionAction::Move, vec![finger(0, 30.0, 20.0)]);
        assert_eq!(
            outputs(feed.on_event(&moved, held)),
            [Output::Touch(0, TouchPhase::Moved, (30.0, 20.0))]
        );
        let up = event(MotionAction::Up, vec![finger(0, 30.0, 20.0)]);
        assert_eq!(
            outputs(feed.on_event(&up, held)),
            [Output::Touch(0, TouchPhase::Ended, (30.0, 20.0))]
        );
    }

    #[test]
    fn a_long_press_on_a_drag_source_lifted_in_place_stays_a_touch() {
        let mut feed = feed();
        let held = long_press_on_drag_source(&mut feed);
        let up = event(MotionAction::Up, vec![finger(0, 12.0, 20.0)]);
        assert_eq!(
            outputs(feed.on_event(&up, held)),
            [Output::Touch(0, TouchPhase::Ended, (12.0, 20.0))]
        );
    }

    #[test]
    fn a_drag_source_report_for_another_touch_is_ignored() {
        let mut feed = feed();
        let landed = Instant::now();
        feed.on_event(
            &event(MotionAction::Down, vec![finger(0, 10.0, 20.0)]),
            landed,
        );
        // The report is of a touch that lifted as this one landed: this one
        // hasn't been held for a long press.
        feed.long_press_started_on_drag_source(landed + Duration::from_millis(1));
        let moved = event(MotionAction::Move, vec![finger(0, 30.0, 20.0)]);
        assert_eq!(
            outputs(feed.on_event(&moved, landed + LONG_PRESS * 2)),
            [Output::Touch(0, TouchPhase::Moved, (30.0, 20.0))]
        );
    }

    #[test]
    fn a_drag_android_takes_back_drops_nothing() {
        let released_nowhere = [
            Output::PrimaryUp((-1.0, -1.0), Modifiers::default()),
            Output::Touch(0, TouchPhase::Cancelled, (-1.0, -1.0)),
        ];
        let dragging = || {
            let mut feed = feed();
            let held = long_press_on_drag_source(&mut feed);
            feed.on_event(
                &event(MotionAction::Move, vec![finger(0, 30.0, 20.0)]),
                held,
            );
            (feed, held)
        };

        let (mut feed, held) = dragging();
        let cancel = event(MotionAction::Cancel, vec![finger(0, 30.0, 20.0)]);
        assert_eq!(outputs(feed.on_event(&cancel, held)), released_nowhere);

        let (mut feed, held) = dragging();
        let mut up = event(MotionAction::Up, vec![finger(0, 30.0, 20.0)]);
        up.canceled = true;
        assert_eq!(outputs(feed.on_event(&up, held)), released_nowhere);

        let (mut feed, held) = dragging();
        let palm_moved = event(MotionAction::Move, vec![palm(0, 40.0, 20.0)]);
        assert_eq!(outputs(feed.on_event(&palm_moved, held)), released_nowhere);
        let up = event(MotionAction::Up, vec![palm(0, 40.0, 20.0)]);
        assert!(outputs(feed.on_event(&up, held)).is_empty());
    }

    #[test]
    fn other_fingers_do_nothing_during_a_drag() {
        let mut feed = feed();
        let held = long_press_on_drag_source(&mut feed);
        feed.on_event(
            &event(MotionAction::Move, vec![finger(0, 30.0, 20.0)]),
            held,
        );

        let second_down = event_at(
            MotionAction::PointerDown,
            1,
            vec![finger(0, 30.0, 20.0), finger(1, 200.0, 100.0)],
        );
        assert!(outputs(feed.on_event(&second_down, held)).is_empty());
        let both_moved = event(
            MotionAction::Move,
            vec![finger(0, 50.0, 20.0), finger(1, 220.0, 100.0)],
        );
        assert_eq!(
            outputs(feed.on_event(&both_moved, held)),
            [Output::PointerMove((50.0, 20.0), Some(MouseButton::Left))]
        );
        let first_up = event_at(
            MotionAction::PointerUp,
            0,
            vec![finger(0, 50.0, 20.0), finger(1, 220.0, 100.0)],
        );
        assert_eq!(
            outputs(feed.on_event(&first_up, held)),
            [
                Output::PrimaryUp((50.0, 20.0), Modifiers::default()),
                Output::PointerMove((-1.0, -1.0), None),
                Output::Touch(0, TouchPhase::Cancelled, (-1.0, -1.0)),
            ]
        );
        let last_up = event(MotionAction::Up, vec![finger(1, 220.0, 100.0)]);
        assert!(outputs(feed.on_event(&last_up, held)).is_empty());
    }
}
