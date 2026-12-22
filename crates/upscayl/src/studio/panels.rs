use super::*;
use gpui::{Entity, StyleRefinement, WeakEntity};

pub(super) struct Panels {
    #[cfg(target_os = "macos")]
    pub zoom: std::rc::Rc<native::ZoomDisplay>,
    sidebar: Entity<Panel>,
    toolbar: Entity<Panel>,
    footer: Entity<Panel>,
    motion: Entity<()>,
}

struct Panel {
    editor: WeakEntity<Studio>,
    kind: Kind,
}

#[derive(Clone, Copy)]
enum Kind {
    Sidebar,
    Toolbar,
    Footer,
}

impl Panels {
    pub fn new(cx: &mut Context<Studio>) -> Self {
        let editor = cx.weak_entity();
        let mut panel = |kind| {
            cx.new(|_| Panel {
                editor: editor.clone(),
                kind,
            })
        };
        Self {
            #[cfg(target_os = "macos")]
            zoom: Default::default(),
            sidebar: panel(Kind::Sidebar),
            toolbar: panel(Kind::Toolbar),
            footer: panel(Kind::Footer),
            motion: cx.new(|_| ()),
        }
    }

    pub fn refresh(&self, cx: &mut App) {
        for section in [&self.sidebar, &self.toolbar, &self.footer] {
            cx.notify(section.entity_id());
        }
    }

    pub fn track_viewport(&self, cx: &App) {
        self.motion.read(cx);
    }

    pub fn move_viewport(&self, zoom_changed: bool, cx: &mut App) {
        cx.notify(self.motion.entity_id());
        if zoom_changed {
            #[cfg(target_os = "macos")]
            if self.zoom.invalidate() {
                return;
            }
            cx.notify(self.toolbar.entity_id());
        }
    }

    pub fn sidebar(&self, width: f32) -> impl IntoElement + use<> {
        self.sidebar
            .clone()
            .cached(StyleRefinement::default().flex_none().w(px(width)).h_full())
    }

    pub fn toolbar(&self) -> impl IntoElement + use<> {
        self.toolbar
            .clone()
            .cached(StyleRefinement::default().flex_none().w_full().h(px(TOP)))
    }

    pub fn footer(&self, film: f32) -> impl IntoElement + use<> {
        self.footer.clone().cached(
            StyleRefinement::default()
                .flex_none()
                .w_full()
                .h(px(STATUS + film)),
        )
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.editor
            .update(cx, |s, cx| {
                let theme = Theme::new(s.prefs.appearance, window);
                let layout = s.layout(window);
                match self.kind {
                    Kind::Sidebar => s.sidebar(layout, theme, cx),
                    Kind::Toolbar => s.toolbar(layout, theme, window, cx).w_full(),
                    Kind::Footer => column()
                        .size_full()
                        .when(layout.film > 0., |v| {
                            v.child(s.filmstrip(layout, theme, cx))
                        })
                        .child(s.status(layout, theme, cx)),
                }
            })
            .unwrap_or_else(|_| div())
    }
}
