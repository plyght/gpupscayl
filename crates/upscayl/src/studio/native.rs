mod host;

use super::*;
use anyhow::Context as _;
use gpui::{
    AnyElement, Bounds, Hsla, IntoElement, RenderOnce, canvas, fill, linear_color_stop,
    linear_gradient, point, size,
};
use objc2::{MainThreadMarker, available, rc::Retained};
use objc2_app_kit::{NSView, NSWindow, NSWindowAnimationBehavior};
use objc2_metal::MTLDevice;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::rc::Rc;

pub(crate) fn prepare_window(window: &Window) {
    if let Ok(native) = native_window(window) {
        native.setAnimationBehavior(NSWindowAnimationBehavior::None);
    }
}

pub(crate) fn prepare_metal(profiling: bool) {
    objc2::rc::autoreleasepool(|_| {
        let start = std::time::Instant::now();
        let device = objc2_metal::MTLCopyAllDevices()
            .iter()
            .min_by_key(|d| (d.isRemovable(), !d.isLowPower()))
            .or_else(|| objc2_metal::MTLCreateSystemDefaultDevice());
        if let Some(device) = device {
            let queue = device.newCommandQueue();
            if profiling && queue.is_some() {
                eprintln!(
                    "Metal queue on {} ready after {:.2} ms",
                    device.name(),
                    start.elapsed().as_secs_f64() * 1000.
                );
            }
        }
    });
}

pub(super) fn native_window(window: &Window) -> anyhow::Result<Retained<NSWindow>> {
    MainThreadMarker::new().context("AppKit requires the main thread")?;
    let handle = HasWindowHandle::window_handle(window).map_err(anyhow::Error::msg)?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        anyhow::bail!("Missing AppKit window");
    };
    let view = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
    view.window().context("View is detached from its window")
}

#[derive(Clone, PartialEq)]
enum Control {
    Switch {
        label: String,
        on: bool,
        enabled: bool,
    },
    Slider {
        label: String,
        min: i32,
        max: i32,
        value: i32,
        enabled: bool,
    },
    Button {
        title: String,
        symbol: Option<&'static str>,
        primary: bool,
        enabled: bool,
    },
    Tool {
        label: String,
        symbol: &'static str,
        enabled: bool,
    },
    Zoom {
        percent: Option<u16>,
        enabled: bool,
    },
    Segments {
        labels: Vec<String>,
        selected: Option<usize>,
        enabled: bool,
    },
}

type Handler = Rc<dyn Fn(&i32, &mut Window, &mut App)>;

struct Mounted {
    host: Option<host::Host>,
    handler: Handler,
}

#[derive(IntoElement)]
struct Native {
    id: &'static str,
    spec: Control,
    light: bool,
    background: Hsla,
    handler: Handler,
    fallback: AnyElement,
}

fn shadow_edges(background: Hsla, insets: (f32, f32)) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let (x, y) = (px(insets.0), px(insets.1));
            let width = bounds.size.width;
            let height = bounds.size.height;
            let left = bounds.origin;
            for (origin, area, angle) in [
                (left, size(width, y), 180.),
                (point(left.x, bounds.bottom() - y), size(width, y), 0.),
                (left, size(x, height), 90.),
                (point(bounds.right() - x, left.y), size(x, height), 270.),
            ] {
                let gradient = linear_gradient(
                    angle,
                    linear_color_stop(background, 0.20),
                    linear_color_stop(background.opacity(0.), 1.),
                );
                window.paint_quad(fill(Bounds::new(origin, area), gradient));
            }
        },
    )
    .absolute()
    .inset_0()
}

impl RenderOnce for Native {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let continuous = matches!(self.spec, Control::Slider { .. });
        let mounted = window.use_keyed_state::<Mounted>(self.id, cx, |window, cx| {
            let (tx, rx) = async_channel::unbounded();
            let host = match host::Host::new(
                self.id,
                &self.spec,
                self.light,
                self.background,
                tx,
                window,
                cx,
            ) {
                Ok(host) => Some(host),
                Err(e) => {
                    eprintln!("Cannot attach AppKit control {}. {e:#}", self.id);
                    None
                }
            };
            let weak = cx.weak_entity();
            window
                .spawn(cx, async move |cx| {
                    while let Ok(mut value) = rx.recv().await {
                        if continuous {
                            while let Ok(newer) = rx.try_recv() {
                                value = newer;
                            }
                        }
                        if cx
                            .update(|window, cx| {
                                let Some(state) = weak.upgrade() else {
                                    return false;
                                };
                                let handler = state.read(cx).handler.clone();
                                handler(&value, window, cx);
                                true
                            })
                            .ok()
                            != Some(true)
                        {
                            break;
                        }
                    }
                })
                .detach();
            Mounted {
                host,
                handler: self.handler.clone(),
            }
        });
        mounted.update(cx, |state, cx| {
            state.handler = self.handler;
            let Some(host) = &state.host else {
                return self.fallback;
            };
            host.sync(&self.spec, self.light, self.background);
            let view = host.view();
            view.set_background(self.background, cx);
            let (x, y) = self.spec.outset();
            if x == 0. && y == 0. {
                return view.into_any_element();
            }
            let soften = self.light
                && matches!(self.spec, Control::Button { .. } | Control::Tool { .. })
                && available!(macos = 26.0)
                && !available!(macos = 27.0);
            div()
                .size_full()
                .relative()
                .child(
                    div()
                        .absolute()
                        .left(-px(x))
                        .right(-px(x))
                        .top(-px(y))
                        .bottom(-px(y))
                        .child(view)
                        .when(soften, |v| {
                            v.child(shadow_edges(self.background, self.spec.insets()))
                        }),
                )
                .into_any_element()
        })
    }
}

pub(super) struct Adapter<'a> {
    pub cx: &'a Context<'a, Studio>,
    pub light: bool,
    pub background: Hsla,
    pub enabled: bool,
}

impl Adapter<'_> {
    fn attach(
        &self,
        id: &'static str,
        spec: Control,
        fallback: impl IntoElement,
        f: impl Fn(&mut Studio, i32, &mut Window, &mut Context<Studio>) + 'static,
    ) -> AnyElement {
        let enabled = self.enabled;
        let handler = Rc::new(self.cx.listener(move |s, value: &i32, window, cx| {
            if enabled {
                f(s, *value, window, cx);
                s.changed(cx);
            }
        }));
        Native {
            id,
            spec,
            light: self.light,
            background: self.background,
            handler,
            fallback: fallback.into_any_element(),
        }
        .into_any_element()
    }

    pub fn toggle(
        &self,
        id: &'static str,
        label: &'static str,
        on: bool,
        fallback: impl IntoElement,
        f: impl Fn(&mut Studio, bool) + 'static,
    ) -> gpui::Div {
        let spec = Control::Switch {
            label: label.into(),
            on,
            enabled: self.enabled,
        };
        div().w(px(43.)).h(px(28.)).flex_none().child(self.attach(
            id,
            spec,
            fallback,
            move |s, v, _, _| f(s, v != 0),
        ))
    }

    pub fn slider(
        &self,
        id: &'static str,
        label: &'static str,
        range: std::ops::RangeInclusive<i32>,
        value: i32,
        fallback: impl IntoElement,
        f: impl Fn(&mut Studio, i32) + 'static,
    ) -> gpui::Div {
        let spec = Control::Slider {
            label: label.into(),
            min: *range.start(),
            max: *range.end(),
            value,
            enabled: self.enabled,
        };
        div().h(px(28.)).flex_1().min_w_0().child(self.attach(
            id,
            spec,
            fallback,
            move |s, v, _, _| f(s, v.clamp(*range.start(), *range.end())),
        ))
    }

    pub fn segments(
        &self,
        id: &'static str,
        labels: Vec<String>,
        selected: Option<usize>,
        fallback: impl IntoElement,
        f: impl Fn(&mut Studio, usize, &mut Context<Studio>) + 'static,
    ) -> AnyElement {
        let count = labels.len();
        let spec = Control::Segments {
            labels,
            selected,
            enabled: self.enabled,
        };
        self.attach(id, spec, fallback, move |s, v, _, cx| {
            if let Ok(index) = usize::try_from(v)
                && index < count
            {
                f(s, index, cx);
            }
        })
    }

    pub fn zoom(&self, scale: Option<f32>, fallback: impl IntoElement) -> gpui::Div {
        let spec = Control::Zoom {
            percent: scale.map(|s| (s * 100.).round() as u16),
            enabled: self.enabled,
        };
        div().w(px(70.)).h(px(26.)).flex_none().child(self.attach(
            "zoom",
            spec,
            fallback,
            |s, index, _, _| {
                if let Some(&percent) = sheets::ZOOM_LEVELS.get(index as usize) {
                    s.zoom_to((percent != 0).then_some(f32::from(percent) / 100.));
                }
            },
        ))
    }

    pub fn button(
        &self,
        id: &'static str,
        title: String,
        symbol: Option<&'static str>,
        primary: bool,
        fallback: impl IntoElement,
        f: impl Fn(&mut Studio, &mut Window, &mut Context<Studio>) + 'static,
    ) -> AnyElement {
        let spec = Control::Button {
            title,
            symbol,
            primary,
            enabled: self.enabled,
        };
        self.attach(id, spec, fallback, move |s, _, w, cx| f(s, w, cx))
    }

    pub fn tool(
        &self,
        id: &'static str,
        label: String,
        symbol: &'static str,
        fallback: impl IntoElement,
        f: impl Fn(&mut Studio, &mut Window, &mut Context<Studio>) + 'static,
    ) -> AnyElement {
        let spec = Control::Tool {
            label,
            symbol,
            enabled: self.enabled,
        };
        self.attach(id, spec, fallback, move |s, _, w, cx| f(s, w, cx))
    }
}
