//! Shared motion for transient surfaces and active progress. IDs belong to the appearing item;
//! callers must give each element a stable ID and apply entry motion to its inner card,
//! leaving the anchored outer container responsible for placement.
use std::{collections::HashSet, time::{Duration, Instant}};
use gpui::{Animation, AnimationElement, AnimationExt, App, Element, ElementId, EntityId, Global, IntoElement, RenderOnce, Styled, TimedTransformation, Transformation, Window, px};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionDuration { Instant, Fast, Slow }
impl MotionDuration {
    pub const fn duration(self) -> Duration {
        Duration::from_millis(match self { Self::Instant => 50, Self::Fast => 150, Self::Slow => 300 })
    }
}
#[derive(Clone, Copy, Debug)]
pub enum Direction { FromTop, FromBottom, FromLeft, FromRight }

fn entry_values(direction: Direction, progress: f32) -> (f32, f32, f32) {
    let distance = 4. * (1. - progress);
    let (x, y) = match direction {
        Direction::FromTop => (0., -distance), Direction::FromBottom => (0., distance),
        Direction::FromLeft => (-distance, 0.), Direction::FromRight => (distance, 0.),
    };
    (0.4 + 0.6 * progress, x, y)
}
fn entry_animation() -> Animation {
    Animation::new(MotionDuration::Fast.duration()).with_easing(gpui::ease_out_quint())
}
/// How often motion that goes on as long as its work does moves, a second. It divides 60 and 120 Hz
/// evenly, so each step lasts as long as the last.
const STEPS: u32 = 15;
/// A pulse, there and back.
const PULSE: Duration = Duration::from_secs(2);
/// How strong a pulse is at `share` (0 to 1) of its time.
fn pulse_at(share: f32) -> f32 {
    gpui::pulsating_between(0.4, 0.8)(share)
}
/// The one clock of everything that pulses: the views to draw again at its next step.
#[derive(Default)]
struct Beat {
    since: Option<Instant>,
    views: HashSet<EntityId>,
}
impl Global for Beat {}
/// How strong what pulses is now, in the view being drawn, which is drawn again at the next step:
/// all of them on one timer, and none once nothing pulses. Still with Reduce Motion.
pub(crate) fn pulse(window: &Window, cx: &mut App) -> f32 {
    if cx.reduce_motion() {
        return pulse_at(0.);
    }
    let now = cx.background_executor().now();
    let view = window.current_view();
    let beat = cx.default_global::<Beat>();
    let elapsed = now.saturating_duration_since(*beat.since.get_or_insert(now));
    let waiting = !beat.views.is_empty();
    beat.views.insert(view);
    if !waiting {
        let step = Duration::from_secs(1) / STEPS;
        let wait = step - Duration::from_nanos((elapsed.as_nanos() % step.as_nanos()) as u64);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(wait).await;
            cx.update(|cx| {
                for view in std::mem::take(&mut cx.default_global::<Beat>().views) {
                    cx.notify(view);
                }
            });
        })
        .detach();
    }
    pulse_at(Duration::from_nanos((elapsed.as_nanos() % PULSE.as_nanos()) as u64).as_secs_f32() / PULSE.as_secs_f32())
}
/// An element that pulses while its work goes on ([`MotionExt::pulsing`]).
#[derive(IntoElement)]
pub struct Pulsing<E: IntoElement + Styled + 'static>(E);
impl<E: IntoElement + Styled + 'static> RenderOnce for Pulsing<E> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let strength = pulse(window, cx);
        self.0.opacity(strength)
    }
}
/// A spinner's turn: 24° a step, a third of the gap in its ring, so it reads as turning.
pub(crate) fn spin() -> TimedTransformation {
    TimedTransformation::rotation(Duration::from_millis(900), Transformation::default()).with_max_fps(STEPS as f32)
}
/// Entry motion is finite; GPUI retains completion under the element's stable ID and
/// stops requesting frames. All helpers inherit GPUI's Reduce Motion behavior.
pub trait MotionExt: Element + Styled + Sized + 'static {
    fn animate_in(self, direction: Direction, fade: bool) -> AnimationElement<Self> {
        let id: ElementId = (self.id().expect("entry motion requires a stable element ID"), "motion-entry").into();
        self.with_animation(id, entry_animation(), move |element, progress| {
            let (opacity, x, y) = entry_values(direction, progress);
            let element = element.relative().left(px(x)).top(px(y));
            if fade { element.opacity(opacity) } else { element }
        })
    }
    fn pulsing(self) -> Pulsing<Self> {
        Pulsing(self)
    }
}
impl<E: Element + Styled + 'static> MotionExt for E {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timings_and_easing() {
        for (duration, millis) in [(MotionDuration::Instant,50),(MotionDuration::Fast,150),(MotionDuration::Slow,300)] {
            assert_eq!(duration.duration(), Duration::from_millis(millis));
        }
        let animation = entry_animation();
        assert!(animation.oneshot);
        assert_eq!((animation.easing)(0.), 0.);
        assert_eq!((animation.easing)(1.), 1.);
        assert_eq!((animation.easing)(0.5), 0.96875);
    }
    #[test]
    fn entry_endpoints() {
        for direction in [Direction::FromTop,Direction::FromBottom,Direction::FromLeft,Direction::FromRight] {
            let (opacity,x,y) = entry_values(direction,0.);
            assert_eq!(opacity,0.4); assert_eq!(x.abs()+y.abs(),4.);
            assert_eq!(entry_values(direction,1.),(1.,0.,0.));
        }
    }
    #[test]
    fn pulse_range() {
        for step in 0..=1000 { assert!((0.4..=0.8).contains(&pulse_at(step as f32 / 1000.))); }
        assert_eq!(pulse_at(0.25),0.8);
        assert_eq!(pulse_at(0.75),0.4);
    }
}
