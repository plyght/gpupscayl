use crate::prefs::Appearance;
use gpui::{
    AssetSource, Div, ElementId, FontWeight, Hsla, MouseButton, Role, SharedString, Stateful, Svg,
    Window, WindowAppearance, WindowControlArea, div, prelude::*, px, rgb, svg,
};
pub use lucide_static_svg::Icon;
use std::borrow::Cow;

pub const TOP: f32 = 48.;
pub const STATUS: f32 = 34.;
pub const EDGE: f32 = 10.;
pub const RADIUS: f32 = 14.;

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(lucide_static_svg::asset_bytes(path).map(Cow::Borrowed))
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Icon::all()
            .iter()
            .map(|i| i.asset_path())
            .filter(|p| p.starts_with(path))
            .map(SharedString::from)
            .collect())
    }
}

#[derive(Clone, Copy)]
pub struct Theme {
    pub light: bool,
    pub ink: Hsla,
    pub paper: Hsla,
    pub pane: Hsla,
    pub panel: Hsla,
    pub accent: Hsla,
    pub inverse: Hsla,
    pub good: Hsla,
    pub bad: Hsla,
    pub selected: Hsla,
}

fn color(code: u32) -> Hsla {
    rgb(code).into()
}

impl Theme {
    pub fn new(appearance: Appearance, window: &Window) -> Self {
        let light = match appearance {
            Appearance::Light => true,
            Appearance::Dark => false,
            Appearance::System => matches!(
                window.appearance(),
                WindowAppearance::Light | WindowAppearance::VibrantLight
            ),
        };
        if light {
            Self {
                light,
                ink: color(0x181c22),
                paper: color(0xf1f3f6),
                pane: color(0xffffff),
                panel: color(0xffffff),
                accent: color(0x096ada),
                inverse: color(0xffffff),
                good: color(0x08794d),
                bad: color(0xc1332f),
                selected: color(0xffffff),
            }
        } else {
            Self {
                light,
                ink: color(0xf5f6f8),
                paper: color(0x1b1c20),
                pane: color(0x101114),
                panel: color(0x28292e),
                accent: color(0x72b8ff),
                inverse: color(0x07192e),
                good: color(0x72d6a0),
                bad: color(0xff8784),
                selected: color(0x45474e),
            }
        }
    }

    pub fn ink(self, value: f32) -> Hsla {
        self.ink.opacity(value)
    }
    pub fn secondary(self) -> Hsla {
        self.ink(0.69)
    }

    pub fn divider(self) -> Div {
        div().flex_none().w_full().h(px(1.)).bg(self.ink(0.09))
    }

    pub fn separator(self) -> Div {
        div()
            .flex_none()
            .h(px(16.))
            .w(px(1.))
            .bg(self.ink(0.12))
            .mx(px(5.))
    }

    pub fn glyph(self, icon: Icon, size: f32) -> Svg {
        svg()
            .path(icon.asset_path())
            .size(px(size))
            .text_color(self.ink(0.76))
            .flex_none()
    }
    pub fn small(self, text: impl Into<SharedString>) -> Div {
        label(text, 12.).text_color(self.secondary())
    }

    pub fn icon_btn(
        self,
        id: impl Into<ElementId>,
        icon: Icon,
        tip: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let tip = tip.into();
        row()
            .id(id)
            .justify_center()
            .size(px(28.))
            .flex_none()
            .rounded_full()
            .role(Role::Button)
            .aria_label(tip.clone())
            .cursor_pointer()
            .text_color(self.ink(0.74))
            .hover(move |s| s.bg(self.ink(0.10)).text_color(self.ink))
            .active(move |s| s.bg(self.ink(0.17)))
            .tooltip(move |_, cx| cx.new(|_| Tip(self, tip.clone())).into())
            .child(self.glyph(icon, 16.))
    }

    pub fn button(self, id: impl Into<ElementId>, primary: bool) -> Stateful<Div> {
        row()
            .id(id)
            .role(Role::Button)
            .justify_center()
            .cursor_pointer()
            .flex_none()
            .rounded_full()
            .h(px(30.))
            .px(px(14.))
            .gap(px(6.))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .when(primary, |b| {
                b.bg(self.accent)
                    .text_color(self.inverse)
                    .hover(move |s| s.bg(self.accent.opacity(0.90)))
                    .active(move |s| s.bg(self.accent.opacity(0.8)))
            })
            .when(!primary, |b| {
                b.bg(self.ink(0.085))
                    .text_color(self.ink)
                    .hover(move |s| s.bg(self.ink(0.145)))
                    .active(move |s| s.bg(self.ink(0.20)))
            })
    }

    pub fn field(self, id: impl Into<ElementId>) -> Stateful<Div> {
        row()
            .id(id)
            .flex_none()
            .role(Role::Button)
            .cursor_pointer()
            .h(px(34.))
            .gap(px(9.))
            .px(px(12.))
            .rounded_full()
            .border_1()
            .border_color(self.ink(0.10))
            .bg(self.ink(0.045))
            .hover(move |s| s.bg(self.ink(0.09)))
            .active(move |s| s.bg(self.ink(0.14)))
    }

    pub fn track(self) -> Div {
        row()
            .flex_none()
            .h(px(32.))
            .p(px(3.))
            .rounded_full()
            .bg(if self.light {
                self.ink(0.075)
            } else {
                self.ink(0.065)
            })
    }

    pub fn segment(self, id: impl Into<ElementId>, active: bool) -> Stateful<Div> {
        row()
            .id(id)
            .role(Role::Button)
            .cursor_pointer()
            .flex_1()
            .h_full()
            .rounded_full()
            .justify_center()
            .gap(px(6.))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .when(active, |s| {
                s.bg(self.selected).shadow_sm().text_color(self.ink)
            })
            .when(!active, |s| {
                s.text_color(self.secondary())
                    .hover(move |s| s.text_color(self.ink).bg(self.ink(0.05)))
            })
    }

    pub fn switch(self, checked: bool) -> Div {
        row()
            .flex_none()
            .rounded_full()
            .w(px(32.))
            .h(px(19.))
            .p(px(2.))
            .bg(if checked { self.accent } else { self.ink(0.21) })
            .when(checked, |s| s.justify_end())
            .child(
                div()
                    .size(px(15.))
                    .rounded_full()
                    .shadow_sm()
                    .bg(rgb(0xffffff)),
            )
    }

    pub fn plate(self) -> Div {
        column()
            .rounded(px(RADIUS))
            .bg(self.panel)
            .border_1()
            .border_color(self.ink(0.12))
            .shadow_xl()
            .overflow_hidden()
    }

    pub fn menu_row(self, id: impl Into<ElementId>, selected: bool) -> Stateful<Div> {
        row()
            .id(id)
            .role(Role::Button)
            .gap(px(10.))
            .w_full()
            .px(px(10.))
            .h(px(32.))
            .flex_none()
            .rounded(px(8.))
            .cursor_pointer()
            .when(selected, |s| s.bg(self.ink(0.12)))
            .hover(move |s| s.bg(self.ink(if selected { 0.16 } else { 0.075 })))
    }

    pub fn key(self, key: impl Into<SharedString>) -> Div {
        row()
            .flex_none()
            .h(px(19.))
            .min_w(px(19.))
            .px(px(6.))
            .justify_center()
            .rounded(px(5.))
            .bg(self.ink(0.075))
            .text_size(px(11.))
            .text_color(self.ink(0.72))
            .child(key.into())
    }

    pub fn meter(self, fraction: f32) -> Div {
        div()
            .w_full()
            .h(px(5.))
            .rounded_full()
            .bg(self.ink(0.14))
            .overflow_hidden()
            .child(
                div()
                    .h_full()
                    .rounded_full()
                    .w(gpui::relative(fraction.clamp(0., 1.)))
                    .bg(self.accent),
            )
    }
}

pub fn row() -> Div {
    div().flex().flex_row().items_center()
}
pub fn column() -> Div {
    div().flex().flex_col()
}
pub fn spacer() -> Div {
    div().flex_1().min_w_0()
}
pub fn label(text: impl Into<SharedString>, size: f32) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(size))
        .child(text.into())
}
pub fn title(text: impl Into<SharedString>) -> Div {
    label(text, 13.).font_weight(FontWeight::SEMIBOLD)
}

pub fn draggable() -> Div {
    row()
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |event, window, cx| {
            cx.stop_propagation();
            if event.click_count == 2 {
                window.zoom_window();
            } else {
                window.start_window_move();
            }
        })
}

struct Tip(Theme, SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = self.0;
        row()
            .px(px(10.))
            .h(px(26.))
            .rounded(px(7.))
            .bg(t.panel)
            .text_color(t.ink)
            .text_size(px(12.))
            .border_1()
            .border_color(t.ink(0.15))
            .shadow_md()
            .child(self.1.clone())
    }
}
