use super::*;
use gpui::{MouseDownEvent, MouseMoveEvent, point};
use std::f32::consts::TAU;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Gesture {
    Split,
    Lens,
    Pan,
    Zoom,
}

impl Gesture {
    pub const ALL: [Self; 4] = [Self::Split, Self::Lens, Self::Pan, Self::Zoom];

    pub fn name(self) -> &'static str {
        match self {
            Self::Split => "split",
            Self::Lens => "lens",
            Self::Pan => "pan",
            Self::Zoom => "zoom",
        }
    }

    pub async fn run(
        self,
        studio: &Entity<Studio>,
        cx: &mut AsyncWindowContext,
        frames: u32,
        meter: &Rc<Recording>,
    ) -> Result<Value> {
        cx.update(|window, app| {
            studio.update(app, |s, cx| {
                s.set_compare(if self == Self::Lens {
                    Compare::Lens
                } else {
                    Compare::Split
                });
                s.viewer.split = 0.5;
                if self == Self::Pan {
                    s.viewer.actual();
                    s.viewer.view = View::Result;
                    s.viewer.zoom_by(2.);
                }
                if self == Self::Zoom {
                    s.viewer.view = View::Result;
                    s.viewer.actual();
                }
                if matches!(self, Self::Pan | Self::Split) {
                    let bounds = window.viewport_size();
                    let panel = s.layout(window).sidebar;
                    s.pointer_down(
                        &MouseDownEvent {
                            position: point(
                                (bounds.width + px(panel - EDGE)) / 2.,
                                (bounds.height + px(TOP - EDGE - STATUS)) / 2.,
                            ),
                            button: MouseButton::Left,
                            modifiers: Default::default(),
                            click_count: 1,
                            first_mouse: false,
                        },
                        window,
                        cx,
                    );
                }
                cx.notify();
            });
        })?;
        for _ in 0..3 {
            next_frame(cx).await?;
        }
        let (done, result) = async_channel::bounded(1);
        let motion = Motion {
            studio: studio.clone(),
            gesture: self,
            done,
            frame: 0,
            frames,
            last: None,
            intervals: Vec::with_capacity(frames as usize),
        };
        meter.paint.borrow_mut().clear();
        meter.toolbar_renders.set(0);
        meter.recording.set(true);
        cx.update(|w, _| motion.schedule(w))?;
        let intervals = result
            .recv()
            .await
            .context("Window closed during gesture")?;
        meter.recording.set(false);
        let paints = meter.paint.take();
        studio.update(cx, |s, cx| s.finish_drag(cx));
        let elapsed = intervals.iter().sum::<Duration>();
        let rate = intervals.len() as f64 / elapsed.as_secs_f64();
        let period = cx.update(|w, app| w.refresh_interval(app))?;
        let long_intervals = period.map(|period| {
            intervals
                .iter()
                .filter(|v| **v > period.mul_f64(1.5))
                .count()
        });
        Ok(json!({
            "callback_hz": (rate * 100.).round() / 100.,
            "intervals_over_1_5_refresh_periods": long_intervals,
            "toolbar_renders": meter.toolbar_renders.get(),
            "meets_120hz_timing": meets_120hz(rate, &intervals, &paints),
            "callback_interval": stats(intervals)?,
            "scene_cpu": stats(paints)?,
        }))
    }

    fn apply(
        self,
        progress: f32,
        frames: u32,
        s: &mut Studio,
        w: &mut Window,
        cx: &mut Context<Studio>,
    ) {
        let bounds = w.viewport_size();
        let panel = s.layout(w).sidebar;
        let width = bounds.width - px(panel + EDGE);
        let height = bounds.height - px(TOP + EDGE + STATUS);
        let phase = TAU * progress;
        let position = point(
            px(panel) + width * (0.5 + 0.30 * phase.sin()),
            px(TOP) + height * (0.5 + 0.17 * (phase * 2.).sin()),
        );
        if self == Self::Zoom {
            let previous = (progress - 1. / frames as f32) * TAU;
            s.zoom_point(
                position,
                (0.56 * (phase.sin() - previous.sin())).exp(),
                w,
                cx,
            );
        } else {
            s.move_pointer(
                &MouseMoveEvent {
                    position,
                    pressed_button: (self != Self::Lens).then_some(MouseButton::Left),
                    modifiers: Default::default(),
                },
                w,
                cx,
            );
        }
    }
}

fn meets_120hz(rate: f64, intervals: &[Duration], paints: &[Duration]) -> bool {
    let within = |times: &[Duration], periods: f64| {
        times
            .iter()
            .filter(|t| t.as_secs_f64() > periods / 120.)
            .count()
            * 100
            <= times.len()
    };
    rate.is_finite()
        && rate >= 119.
        && !intervals.is_empty()
        && paints.len() * 100 >= intervals.len() * 99
        && within(intervals, 1.5)
        && within(paints, 1.)
}

struct Motion {
    studio: Entity<Studio>,
    gesture: Gesture,
    done: async_channel::Sender<Vec<Duration>>,
    frame: u32,
    frames: u32,
    last: Option<Instant>,
    intervals: Vec<Duration>,
}

impl Motion {
    fn schedule(mut self, window: &Window) {
        window.on_next_frame(move |w, app| {
            let now = Instant::now();
            if let Some(last) = self.last.replace(now) {
                self.intervals.push(now.saturating_duration_since(last));
            }
            if self.frame == self.frames {
                let _ = self.done.try_send(self.intervals);
                return;
            }
            self.frame += 1;
            self.studio.update(app, |s, cx| {
                self.gesture.apply(
                    self.frame as f32 / self.frames as f32,
                    self.frames,
                    s,
                    w,
                    cx,
                )
            });
            self.schedule(w);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timing_gate_requires_continuous_updates_and_accepts_minor_jitter() {
        let mut frames = [Duration::from_micros(8340); 100];
        let mut paints = [Duration::from_micros(900); 100];
        assert!(!meets_120hz(60., &frames, &paints));
        assert!(!meets_120hz(120., &frames, &paints[..95]));
        assert!(meets_120hz(119.9, &frames, &paints));
        paints[..2].fill(Duration::from_micros(8500));
        assert!(!meets_120hz(120., &frames, &paints));
        paints.fill(Duration::from_micros(900));
        frames[..2].fill(Duration::from_millis(16));
        assert!(!meets_120hz(120., &frames, &paints));
    }
}
