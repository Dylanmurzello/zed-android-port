//! The glide of a trackpad's two-finger scroll after the fingers lift.
//!
//! Android leaves that glide to the app, as UIKit does for `gpui_ios`'s
//! trackpad scrolls, and gpui only synthesizes momentum for touch pans. So
//! that both feel the same, [`PointerFling`] estimates the release velocity
//! and follows the fling curve the way gpui's touch recognizer does:
//! [`VelocityTracker`], [`fling_duration`], [`fling_distance`] and
//! [`friction_spline`] are copies of the private items of those names in
//! gpui's `gestures.rs`. Remove this module once gpui synthesizes momentum for
//! pointer scrolls; `docs/ahead-of-upstream.md` (g) says what to look for.

use std::collections::VecDeque;
use std::mem;
use std::time::{Duration, Instant};

use gpui::{
    GestureTuning, Modifiers, Pixels, Point, ScrollDelta, ScrollEvent, ScrollPhysics, ScrollSource,
    TouchPhase, point, px,
};

/// Ceiling on fling velocity, in pixels per second.
const MAX_FLING_VELOCITY: f32 = 8000.;

/// The speed at which the exponential model, which never mathematically
/// stops, ends a fling.
const MOMENTUM_STOP_VELOCITY: f32 = 10.;

/// How far back the release-velocity estimate looks.
const VELOCITY_WINDOW: Duration = Duration::from_millis(100);

/// A pause between samples longer than this means the fingers stopped.
const VELOCITY_ASSUME_STOPPED_GAP: Duration = Duration::from_millis(40);

const VELOCITY_MAX_SAMPLES: usize = 20;

/// Momentum for pointer scrolls the platform reports without a glide of its
/// own.
pub(crate) struct PointerFling {
    tuning: GestureTuning,
    velocity_tracker: VelocityTracker,
    /// Sum of the gesture's scroll steps, the position the tracker follows.
    offset: Point<Pixels>,
    momentum: Option<Momentum>,
}

/// One fling in progress: a closed-form curve of elapsed time, so a stalled
/// frame resumes further along the same curve.
struct Momentum {
    /// Where the scroll started; the glide's events keep hit-testing there.
    position: Point<Pixels>,
    /// Unit vector of the release velocity.
    direction: Point<f32>,
    /// Release speed in pixels per second.
    speed: f32,
    started_at: Instant,
    duration: Duration,
    /// Distance already emitted along `direction`, in pixels.
    emitted_distance: f32,
}

impl PointerFling {
    /// A fling that coasts with `tuning`'s minimum velocity and physics.
    pub(crate) fn new(tuning: GestureTuning) -> Self {
        Self {
            tuning,
            velocity_tracker: VelocityTracker::default(),
            offset: Point::default(),
            momentum: None,
        }
    }

    /// Records a scroll step of the ongoing gesture, as dispatched, and ends
    /// a glide left from an earlier one.
    pub(crate) fn scrolled(&mut self, delta: Point<Pixels>) {
        self.momentum = None;
        self.offset = self.offset + delta;
        self.velocity_tracker.push(Instant::now(), self.offset);
    }

    /// The gesture ended: glides from `position` when the fingers were still
    /// moving fast enough as they lifted, as a touch pan does.
    pub(crate) fn release(&mut self, position: Point<Pixels>) {
        let now = Instant::now();
        let velocity_tracker = mem::take(&mut self.velocity_tracker);
        self.offset = Point::default();
        let stopped = velocity_tracker
            .latest_sample_time()
            .is_none_or(|latest| now.duration_since(latest) > VELOCITY_ASSUME_STOPPED_GAP);
        if stopped {
            return;
        }
        let velocity = velocity_tracker.velocity();
        let speed = (velocity.x.powi(2) + velocity.y.powi(2)).sqrt();
        if speed < self.tuning.min_fling_velocity {
            return;
        }
        let direction = point(velocity.x / speed, velocity.y / speed);
        let speed = speed.min(MAX_FLING_VELOCITY);
        let duration = fling_duration(self.tuning.scroll_physics, speed);
        if duration.is_zero() {
            return;
        }
        self.momentum = Some(Momentum {
            position,
            direction,
            speed,
            started_at: now,
            duration,
            emitted_distance: 0.,
        });
    }

    /// Ends the gesture and its glide, as a finger landing on the trackpad
    /// does.
    pub(crate) fn stop(&mut self) {
        self.momentum = None;
        self.velocity_tracker = VelocityTracker::default();
        self.offset = Point::default();
    }

    /// Whether a glide is running, so the platform keeps asking for frames.
    pub(crate) fn is_gliding(&self) -> bool {
        self.momentum.is_some()
    }

    /// The glide's scroll step for this frame, or `None` when no glide runs.
    /// The last step carries [`TouchPhase::Ended`].
    pub(crate) fn tick(&mut self) -> Option<ScrollEvent> {
        let momentum = self.momentum.as_mut()?;
        let elapsed = Instant::now().duration_since(momentum.started_at);
        let distance = fling_distance(self.tuning.scroll_physics, momentum.speed, elapsed);
        let step = (distance - momentum.emitted_distance).max(0.);
        momentum.emitted_distance = momentum.emitted_distance.max(distance);
        let delta = point(
            px(momentum.direction.x * step),
            px(momentum.direction.y * step),
        );
        let position = momentum.position;
        let touch_phase = if elapsed >= momentum.duration {
            self.momentum = None;
            TouchPhase::Ended
        } else {
            TouchPhase::Moved
        };
        Some(ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(delta),
            modifiers: Modifiers::default(),
            touch_phase,
            source: ScrollSource::Pointer,
        })
    }
}

/// How long a fling released at `speed` pixels per second coasts before it
/// stops.
fn fling_duration(physics: ScrollPhysics, speed: f32) -> Duration {
    match physics {
        ScrollPhysics::Exponential { decay_per_ms } => {
            if speed <= MOMENTUM_STOP_VELOCITY {
                return Duration::ZERO;
            }
            let milliseconds = (MOMENTUM_STOP_VELOCITY / speed).ln() / decay_per_ms.ln();
            Duration::from_secs_f32(milliseconds / 1000.)
        }
        ScrollPhysics::FrictionSpline {
            friction,
            pixels_per_inch,
        } => {
            if speed <= 0. {
                return Duration::ZERO;
            }
            let deceleration = friction_spline::deceleration(speed, friction, pixels_per_inch);
            let seconds = (deceleration / (friction_spline::deceleration_rate() - 1.)).exp();
            Duration::from_secs_f64(seconds)
        }
    }
}

/// Distance traveled `elapsed` into a fling released at `speed` pixels per
/// second, in pixels along the fling direction.
fn fling_distance(physics: ScrollPhysics, speed: f32, elapsed: Duration) -> f32 {
    let duration = fling_duration(physics, speed);
    if duration.is_zero() {
        return 0.;
    }
    let elapsed = elapsed.min(duration);
    match physics {
        ScrollPhysics::Exponential { decay_per_ms } => {
            let milliseconds = elapsed.as_secs_f32() * 1000.;
            (speed / 1000.) * (decay_per_ms.powf(milliseconds) - 1.) / decay_per_ms.ln()
        }
        ScrollPhysics::FrictionSpline {
            friction,
            pixels_per_inch,
        } => {
            let deceleration = friction_spline::deceleration(speed, friction, pixels_per_inch);
            let rate = friction_spline::deceleration_rate();
            let total_distance = friction as f64
                * friction_spline::physical_coefficient(pixels_per_inch)
                * (rate / (rate - 1.) * deceleration).exp();
            let progress = elapsed.as_secs_f64() / duration.as_secs_f64();
            total_distance as f32 * friction_spline::distance_coefficient(progress as f32)
        }
    }
}

/// The fling model of Android's `OverScroller.SplineOverScroller`, which gpui
/// transcribed from AOSP (Apache-2.0).
mod friction_spline {
    use std::sync::LazyLock;

    const NB_SAMPLES: usize = 100;
    const INFLEXION: f32 = 0.35;
    const START_TENSION: f32 = 0.5;
    const END_TENSION: f32 = 1.0;
    const P1: f32 = START_TENSION * INFLEXION;
    const P2: f32 = 1.0 - END_TENSION * (1.0 - INFLEXION);

    /// Android's `DECELERATION_RATE`: `ln(0.78) / ln(0.9)`.
    pub(super) fn deceleration_rate() -> f64 {
        0.78f64.ln() / 0.9f64.ln()
    }

    /// `SPLINE_POSITION` from AOSP's static initializer: fractional fling
    /// distance sampled at 100 evenly spaced fractions of the fling duration.
    static SPLINE_POSITION: LazyLock<[f32; NB_SAMPLES + 1]> = LazyLock::new(|| {
        let mut spline_position = [0f32; NB_SAMPLES + 1];
        let mut x_min = 0f32;
        for (i, sample) in spline_position.iter_mut().take(NB_SAMPLES).enumerate() {
            let alpha = i as f32 / NB_SAMPLES as f32;
            let mut x_max = 1f32;
            let (x, coefficient) = loop {
                let x = x_min + (x_max - x_min) / 2.;
                let coefficient = 3. * x * (1. - x);
                let time = coefficient * ((1. - x) * P1 + x * P2) + x * x * x;
                if (time - alpha).abs() < 1e-5 {
                    break (x, coefficient);
                }
                if time > alpha {
                    x_max = x;
                } else {
                    x_min = x;
                }
            };
            *sample = coefficient * ((1. - x) * START_TENSION + x) + x * x * x;
        }
        spline_position[NB_SAMPLES] = 1.;
        spline_position
    });

    /// AOSP's `mPhysicalCoeff`: gravity expressed in pixels, times an
    /// empirical tuning factor.
    pub(super) fn physical_coefficient(pixels_per_inch: f32) -> f64 {
        9.80665 * 39.37 * pixels_per_inch as f64 * 0.84
    }

    /// AOSP's `getSplineDeceleration`.
    pub(super) fn deceleration(speed: f32, friction: f32, pixels_per_inch: f32) -> f64 {
        (INFLEXION as f64 * speed as f64
            / (friction as f64 * physical_coefficient(pixels_per_inch)))
        .ln()
    }

    /// Fraction of the total fling distance covered at fraction `time` of
    /// the fling duration, as in `SplineOverScroller.update`.
    pub(super) fn distance_coefficient(time: f32) -> f32 {
        if time >= 1. {
            return 1.;
        }
        let index = ((NB_SAMPLES as f32 * time) as usize).min(NB_SAMPLES - 1);
        let time_lower = index as f32 / NB_SAMPLES as f32;
        let time_upper = (index + 1) as f32 / NB_SAMPLES as f32;
        let (Some(distance_lower), Some(distance_upper)) =
            (SPLINE_POSITION.get(index), SPLINE_POSITION.get(index + 1))
        else {
            return 1.;
        };
        let velocity_coefficient = (distance_upper - distance_lower) / (time_upper - time_lower);
        distance_lower + (time - time_lower) * velocity_coefficient
    }
}

/// Estimates the velocity a scroll had at its newest sample.
#[derive(Default)]
struct VelocityTracker {
    samples: VecDeque<(Instant, Point<Pixels>)>,
}

impl VelocityTracker {
    fn push(&mut self, time: Instant, position: Point<Pixels>) {
        let time = self
            .latest_sample_time()
            .map_or(time, |latest| time.max(latest));
        self.samples.push_back((time, position));
        while self.samples.len() > VELOCITY_MAX_SAMPLES {
            self.samples.pop_front();
        }
    }

    fn latest_sample_time(&self) -> Option<Instant> {
        self.samples.back().map(|(time, _)| *time)
    }

    /// The velocity at the newest sample, in pixels per second: the derivative
    /// there of a second-degree polynomial fitted by least squares over the
    /// trailing [`VELOCITY_WINDOW`], like Android's `lsq2` strategy.
    fn velocity(&self) -> Point<f32> {
        let Some((newest_time, _)) = self.samples.back() else {
            return Point::default();
        };
        let mut times_seconds = Vec::with_capacity(VELOCITY_MAX_SAMPLES);
        let mut horizontal = Vec::with_capacity(VELOCITY_MAX_SAMPLES);
        let mut vertical = Vec::with_capacity(VELOCITY_MAX_SAMPLES);
        let mut previous_time = *newest_time;
        for (time, position) in self.samples.iter().rev() {
            let age = newest_time.duration_since(*time);
            if age > VELOCITY_WINDOW
                || previous_time.duration_since(*time) > VELOCITY_ASSUME_STOPPED_GAP
            {
                break;
            }
            previous_time = *time;
            times_seconds.push(-age.as_secs_f64());
            horizontal.push(f64::from(f32::from(position.x)));
            vertical.push(f64::from(f32::from(position.y)));
        }

        let endpoint_estimate = |values: &[f64]| -> f32 {
            let elapsed = -times_seconds.last().copied().unwrap_or(0.);
            if elapsed <= f64::EPSILON {
                return 0.;
            }
            ((values.first().copied().unwrap_or(0.) - values.last().copied().unwrap_or(0.))
                / elapsed) as f32
        };
        if times_seconds.len() < 3 {
            return point(endpoint_estimate(&horizontal), endpoint_estimate(&vertical));
        }
        point(
            quadratic_velocity_at_newest(&times_seconds, &horizontal).map_or_else(
                || endpoint_estimate(&horizontal),
                |velocity| velocity as f32,
            ),
            quadratic_velocity_at_newest(&times_seconds, &vertical)
                .map_or_else(|| endpoint_estimate(&vertical), |velocity| velocity as f32),
        )
    }
}

/// Least-squares fit of `value = a0 + a1·t + a2·t²` returning `a1`: the fitted
/// curve's velocity at `t = 0`, which callers place at the newest sample.
/// `None` when the samples are too degenerate to fit.
fn quadratic_velocity_at_newest(times: &[f64], values: &[f64]) -> Option<f64> {
    let count = times.len() as f64;
    let (mut sum_t1, mut sum_t2, mut sum_t3, mut sum_t4) = (0., 0., 0., 0.);
    let (mut sum_v, mut sum_vt, mut sum_vt2) = (0., 0., 0.);
    for (&time, &value) in times.iter().zip(values) {
        let time_squared = time * time;
        sum_t1 += time;
        sum_t2 += time_squared;
        sum_t3 += time_squared * time;
        sum_t4 += time_squared * time_squared;
        sum_v += value;
        sum_vt += value * time;
        sum_vt2 += value * time_squared;
    }
    // Cramer's rule on the 3×3 normal equations, solved for the linear
    // coefficient only.
    let determinant = count * (sum_t2 * sum_t4 - sum_t3 * sum_t3)
        - sum_t1 * (sum_t1 * sum_t4 - sum_t3 * sum_t2)
        + sum_t2 * (sum_t1 * sum_t3 - sum_t2 * sum_t2);
    if determinant.abs() < 1e-12 {
        return None;
    }
    let linear_determinant = count * (sum_vt * sum_t4 - sum_t3 * sum_vt2)
        - sum_v * (sum_t1 * sum_t4 - sum_t3 * sum_t2)
        + sum_t2 * (sum_t1 * sum_vt2 - sum_vt * sum_t2);
    Some(linear_determinant / determinant)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tuning() -> GestureTuning {
        GestureTuning {
            scroll_physics: ScrollPhysics::android(),
            ..GestureTuning::default()
        }
    }

    #[test]
    fn a_fast_release_glides_and_a_slow_one_does_not() {
        let mut fling = PointerFling::new(tuning());
        for _ in 0..5 {
            fling.scrolled(point(px(0.), px(40.)));
            std::thread::sleep(Duration::from_millis(8));
        }
        fling.release(point(px(10.), px(10.)));
        assert!(fling.is_gliding());
        let step = fling.tick().expect("a gliding fling steps every frame");
        assert_eq!(step.position, point(px(10.), px(10.)));
        assert_eq!(step.source, ScrollSource::Pointer);

        let mut fling = PointerFling::new(tuning());
        fling.scrolled(point(px(0.), px(40.)));
        std::thread::sleep(VELOCITY_ASSUME_STOPPED_GAP + Duration::from_millis(20));
        fling.release(point(px(10.), px(10.)));
        assert!(!fling.is_gliding());
        assert!(fling.tick().is_none());
    }

    #[test]
    fn a_new_scroll_step_or_a_stop_ends_the_glide() {
        let mut fling = PointerFling::new(tuning());
        for _ in 0..5 {
            fling.scrolled(point(px(0.), px(40.)));
            std::thread::sleep(Duration::from_millis(8));
        }
        fling.release(Point::default());
        assert!(fling.is_gliding());
        fling.scrolled(point(px(0.), px(1.)));
        assert!(!fling.is_gliding());

        for _ in 0..5 {
            fling.scrolled(point(px(0.), px(40.)));
            std::thread::sleep(Duration::from_millis(8));
        }
        fling.release(Point::default());
        assert!(fling.is_gliding());
        fling.stop();
        assert!(!fling.is_gliding());
    }

    #[test]
    fn the_curve_ends_at_its_duration_for_both_physics() {
        for physics in [ScrollPhysics::android(), ScrollPhysics::ios()] {
            let speed = 2000.;
            let duration = fling_duration(physics, speed);
            assert!(duration > Duration::ZERO);
            let total = fling_distance(physics, speed, duration);
            assert!(total > 0.);
            let halfway = fling_distance(physics, speed, duration / 2);
            assert!(halfway > 0. && halfway < total);
            assert_eq!(fling_distance(physics, speed, duration * 2), total);
        }
    }
}
