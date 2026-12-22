use super::*;
use gpui::{Div, Hsla, Stateful};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(super) struct Widgets<'a> {
    t: Theme,
    enabled: bool,
    cx: &'a Context<'a, Studio>,
}

impl<'a> Widgets<'a> {
    pub fn new(t: Theme, cx: &'a Context<'a, Studio>) -> Self {
        Self {
            t,
            enabled: true,
            cx,
        }
    }

    pub fn on(self, background: Hsla) -> Self {
        Self {
            t: Theme {
                panel: background,
                ..self.t
            },
            ..self
        }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    #[cfg(target_os = "macos")]
    pub fn appkit(self) -> native::Adapter<'a> {
        native::Adapter {
            cx: self.cx,
            light: self.t.light,
            background: self.t.panel,
            enabled: self.enabled,
        }
    }

    pub fn toggle(
        self,
        id: &'static str,
        text: &'static str,
        checked: bool,
        set: impl Fn(&mut Studio, bool) + Copy + 'static,
    ) -> Stateful<Div> {
        let toggle = self.t.switch(checked);
        #[cfg(target_os = "macos")]
        let toggle = self.appkit().toggle(id, text, checked, toggle, set);
        row()
            .id(id)
            .role(gpui::Role::Button)
            .aria_label(text)
            .gap(px(8.))
            .justify_between()
            .h(px(28.))
            .child(label(text, 13.))
            .child(toggle)
            .when(!self.enabled, |v| v.opacity(0.5).cursor_default())
            .when(self.enabled, |v| {
                v.cursor_pointer()
                    .on_click(click(self.cx, move |s, _, _| set(s, !checked)))
            })
    }

    pub fn segments<T: Copy + PartialEq + 'static>(
        self,
        id: &'static str,
        items: impl IntoIterator<Item = (T, &'static str)>,
        selected: T,
        set: impl Fn(&mut Studio, T, &mut Context<Studio>) + Copy + 'static,
    ) -> Div {
        let items: Vec<_> = items.into_iter().collect();
        let t = self.t;
        let fallback =
            t.track()
                .children(items.iter().enumerate().map(|(index, &(value, text))| {
                    let item = t.segment((id, index), selected == value);
                    item.when(id == "mode", |v| {
                        v.child(t.glyph(
                            if index == 0 {
                                Icon::Image
                            } else {
                                Icon::Images
                            },
                            14.,
                        ))
                    })
                    .when(id == "scale" && text == "Custom", |v| {
                        v.flex_none().w(px(69.))
                    })
                    .child(text)
                    .when(self.enabled, |v| {
                        v.on_click(click(self.cx, move |s, _, cx| set(s, value, cx)))
                    })
                }));
        #[cfg(target_os = "macos")]
        {
            let selected = items.iter().position(|(value, _)| *value == selected);
            let labels = items.iter().map(|(_, text)| text.to_string()).collect();
            div().h(px(32.)).flex_none().child(self.appkit().segments(
                id,
                labels,
                selected,
                fallback,
                move |s, index, cx| set(s, items[index].0, cx),
            ))
        }
        #[cfg(not(target_os = "macos"))]
        fallback
    }

    pub fn button(self, id: &'static str, text: impl Into<String>, width: f32) -> Button<'a> {
        Button {
            widgets: self,
            id,
            text: text.into(),
            width,
            height: 30.,
            icon: None,
            primary: false,
        }
    }

    pub fn tool(
        self,
        id: &'static str,
        glyph: Icon,
        symbol: &'static str,
        label: impl Into<String>,
        f: impl Fn(&mut Studio, &mut Window, &mut Context<Studio>) + Copy + 'static,
    ) -> Div {
        let label = label.into();
        let fallback = self
            .t
            .icon_btn(id, glyph, label.clone())
            .when(self.enabled, |v| v.on_click(click(self.cx, f)))
            .when(!self.enabled, |v| v.opacity(0.5).cursor_default());
        #[cfg(target_os = "macos")]
        let content = self.appkit().tool(id, label, symbol, fallback, f);
        #[cfg(not(target_os = "macos"))]
        let content = {
            let _ = symbol;
            fallback
        };
        div().size(px(28.)).flex_none().child(content)
    }
}

pub(super) struct Button<'a> {
    widgets: Widgets<'a>,
    id: &'static str,
    text: String,
    width: f32,
    height: f32,
    icon: Option<(Icon, &'static str)>,
    primary: bool,
}

impl Button<'_> {
    pub fn height(self, height: f32) -> Self {
        Self { height, ..self }
    }

    pub fn primary(self) -> Self {
        Self {
            primary: true,
            ..self
        }
    }

    pub fn icon(self, icon: Icon, name: &'static str) -> Self {
        Self {
            icon: Some((icon, name)),
            ..self
        }
    }

    pub fn press(
        self,
        f: impl Fn(&mut Studio, &mut Window, &mut Context<Studio>) + 'static,
    ) -> Div {
        let Button {
            widgets,
            id,
            text,
            width,
            height,
            icon,
            primary,
        } = self;
        let t = widgets.t;
        let action = Rc::new(f);
        let handler = action.clone();
        let fallback = t
            .button(id, primary)
            .h(px(height))
            .when_some(icon, |v, (glyph, _)| {
                v.child(
                    t.glyph(glyph, if height >= 36. { 17. } else { 15. })
                        .when(primary, |v| v.text_color(t.inverse)),
                )
            })
            .child(label(text.clone(), if height >= 36. { 14. } else { 13. }))
            .when(!widgets.enabled, |b| b.opacity(0.42).cursor_default())
            .when(widgets.enabled, |b| {
                b.on_click(click(widgets.cx, move |s, w, cx| handler(s, w, cx)))
            });
        let container = column()
            .h(px(height))
            .flex_none()
            .when(width > 0. && cfg!(target_os = "macos"), |v| v.w(px(width)));
        #[cfg(target_os = "macos")]
        {
            container.child(widgets.appkit().button(
                id,
                text,
                icon.map(|(_, symbol)| symbol),
                primary,
                fallback,
                move |s, w, cx| action(s, w, cx),
            ))
        }
        #[cfg(not(target_os = "macos"))]
        container.child(fallback)
    }
}
