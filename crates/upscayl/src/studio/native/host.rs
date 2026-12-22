use super::{Control, Icon, sheets::ZOOM_LEVELS};
use anyhow::{Context, Result};
use async_channel::Sender;
use gpui::{App, Hsla, NativeView, Window};
use objc2::{
    AnyThread, DefinedClass, MainThreadOnly, Message, available, define_class, msg_send,
    rc::Retained, runtime::Sel, sel,
};
use objc2_app_kit::{
    NSAccessibility, NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua,
    NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSBezelStyle, NSButton, NSButtonType,
    NSCellImagePosition, NSColor, NSControl, NSControlBorderShape, NSControlSize, NSImage,
    NSImageScaling, NSPopUpButton, NSSegmentDistribution, NSSegmentStyle, NSSegmentSwitchTracking,
    NSSegmentedControl, NSSlider, NSSwitch, NSTintProminence, NSView,
};
use objc2_foundation::{
    MainThreadMarker, NSData, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr::NonNull,
};

type Templates = HashMap<(Icon, u8, Option<&'static str>), Retained<NSImage>>;

fn appkit_image(bytes: &[u8]) -> Option<Retained<NSImage>> {
    NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes))
        .filter(|image| image.isValid())
}

fn retina_image(svg: &[u8], points: u8) -> Option<Retained<NSImage>> {
    use gpui::{DevicePixels, SvgRenderer, SvgSize, size};
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    thread_local! {
        static RENDERER: SvgRenderer = SvgRenderer::new(std::sync::Arc::new(crate::theme::Assets));
    }
    let edge = u32::from(points) * 2;
    let pixels = DevicePixels(edge as i32);
    let bitmap = RENDERER.with(|renderer| {
        let tree = renderer.parse_svg(svg).ok()?;
        renderer
            .render_parsed(&tree, SvgSize::ExactSize(size(pixels, pixels)))
            .ok()
    })?;
    let mask = bitmap
        .as_bytes(0)?
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| [0, p[3]])
        .collect::<Vec<_>>();
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(mask.as_flattened(), edge, edge, ExtendedColorType::La8)
        .ok()?;
    appkit_image(&png)
}

fn template(icon: Icon, points: u8, label: Option<&'static str>) -> Option<Retained<NSImage>> {
    thread_local! {
        static IMAGES: RefCell<Templates> = RefCell::new(HashMap::new());
    }
    IMAGES.with_borrow_mut(|images| {
        let key = (icon, points, label);
        if let Some(image) = images.get(&key) {
            return Some(image.clone());
        }
        let svg = icon.svg().replace("currentColor", "#000000");
        let image =
            appkit_image(svg.as_bytes()).or_else(|| retina_image(svg.as_bytes(), points))?;
        image.setSize(NSSize::new(points.into(), points.into()));
        image.setTemplate(true);
        if let Some(label) = label {
            image.setAccessibilityDescription(Some(&NSString::from_str(label)));
        }
        images.insert(key, image.clone());
        Some(image)
    })
}

struct Events {
    sender: Sender<i32>,
    applying: Cell<bool>,
    last: Cell<Option<i32>>,
    pending: Cell<bool>,
}

impl Events {
    fn new(sender: Sender<i32>) -> Self {
        Self {
            sender,
            applying: Cell::new(false),
            last: Cell::new(None),
            pending: Cell::new(false),
        }
    }

    fn synced(&self, value: Option<i32>) {
        self.last.set(value);
        self.pending.set(false);
    }

    fn changed(&self, value: i32) {
        if self.last.get() != Some(value) {
            self.selected(value);
        }
    }

    fn selected(&self, value: i32) {
        if !self.applying.get() {
            self.pending.set(true);
            if self.sender.try_send(value).is_ok() {
                self.last.set(Some(value));
            }
        }
    }

    fn pressed(&self) {
        if !self.applying.get() {
            let _ = self.sender.try_send(1);
        }
    }
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "UpscaylGPUIControlTarget"]
    #[ivars = Events]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(switchChanged:))]
        fn switched(&self, sender: &NSSwitch) {
            if sender.isEnabled() {
                self.ivars().changed(i32::from(sender.state() == 1));
            }
        }

        #[unsafe(method(sliderChanged:))]
        fn slid(&self, sender: &NSSlider) {
            if sender.isEnabled() {
                self.ivars().changed(sender.doubleValue().round() as i32);
            }
        }

        #[unsafe(method(segmentChanged:))]
        fn selected(&self, sender: &NSSegmentedControl) {
            let selected = sender.selectedSegment();
            if sender.isEnabled() && selected >= 0 && selected < sender.segmentCount() {
                self.ivars().selected(selected as i32);
            }
        }

        #[unsafe(method(buttonPressed:))]
        fn pressed(&self, sender: &NSButton) {
            if sender.isEnabled() {
                self.ivars().pressed();
            }
        }

        #[unsafe(method(zoomSelected:))]
        fn zoom(&self, sender: &NSPopUpButton) {
            let index = sender.indexOfSelectedItem();
            if sender.isEnabled() && (1..sender.numberOfItems()).contains(&index) {
                self.ivars().selected(index as i32 - 1);
            }
        }
    }
);

impl Target {
    fn with_sender(mtm: MainThreadMarker, sender: Sender<i32>) -> Retained<Self> {
        let object = Self::alloc(mtm).set_ivars(Events::new(sender));
        unsafe { msg_send![super(object), init] }
    }
}

enum Widget {
    Switch(Retained<NSSwitch>),
    Slider(Retained<NSSlider>),
    Button(Retained<NSButton>),
    Zoom(Retained<NSPopUpButton>),
    Segments(Retained<NSSegmentedControl>),
}

impl Control {
    pub(super) fn outset(&self) -> (f32, f32) {
        match self {
            Self::Button { .. } => (4., 5.),
            Self::Tool { .. } => (0., 3.),
            Self::Switch { .. } => (4., 1.),
            Self::Slider { .. } => (2., 3.),
            Self::Segments { .. } | Self::Zoom { .. } => (0., 0.),
        }
    }

    pub(super) fn insets(&self) -> (f32, f32) {
        match self {
            Self::Tool { .. } => (2., 5.),
            _ => self.outset(),
        }
    }
}

impl Widget {
    fn new(spec: &Control, mtm: MainThreadMarker) -> (Self, Sel) {
        match spec {
            Control::Switch { .. } => {
                let switch = NSSwitch::new(mtm);
                switch.setControlSize(NSControlSize::Small);
                (Self::Switch(switch), sel!(switchChanged:))
            }
            Control::Slider { .. } => {
                let slider = NSSlider::new(mtm);
                slider.setVertical(false);
                slider.setContinuous(true);
                slider.setAltIncrementValue(1.);
                (Self::Slider(slider), sel!(sliderChanged:))
            }
            Control::Zoom { .. } => {
                let zoom = NSPopUpButton::new(mtm);
                zoom.setPullsDown(true);
                zoom.setUsesItemFromMenu(true);
                zoom.setImagePosition(NSCellImagePosition::NoImage);
                zoom.setBordered(false);
                zoom.setControlSize(NSControlSize::Small);
                zoom.setAutoenablesItems(false);
                zoom.setAccessibilityLabel(Some(&NSString::from_str("Zoom")));
                zoom.addItemWithTitle(&NSString::from_str("Fit"));
                for percent in ZOOM_LEVELS {
                    let label = if percent == 0 {
                        "Fit image".to_owned()
                    } else {
                        format!("{percent}%")
                    };
                    zoom.addItemWithTitle(&NSString::from_str(&label));
                }
                (Self::Zoom(zoom), sel!(zoomSelected:))
            }
            Control::Button { .. } | Control::Tool { .. } => {
                let button = NSButton::new(mtm);
                let tool = matches!(spec, Control::Tool { .. });
                button.setButtonType(NSButtonType::MomentaryPushIn);
                button.setImageScaling(NSImageScaling::ScaleProportionallyDown);
                button.setBordered(true);
                button.setShowsBorderOnlyWhileMouseInside(tool);
                button.setBezelStyle(if available!(macos = 26.0) {
                    NSBezelStyle::Glass
                } else {
                    NSBezelStyle::Push
                });
                if available!(macos = 26.0) {
                    button.setBorderShape(if tool {
                        NSControlBorderShape::Circle
                    } else {
                        NSControlBorderShape::Capsule
                    });
                }
                (Self::Button(button), sel!(buttonPressed:))
            }
            Control::Segments { .. } => {
                let segments = NSSegmentedControl::new(mtm);
                segments.setTrackingMode(NSSegmentSwitchTracking::SelectOne);
                segments.setSegmentStyle(NSSegmentStyle::Rounded);
                if available!(macos = 26.0) {
                    segments.setBorderShape(NSControlBorderShape::Capsule);
                }
                segments.setSegmentDistribution(NSSegmentDistribution::FillProportionally);
                (Self::Segments(segments), sel!(segmentChanged:))
            }
        }
    }

    fn control(&self) -> &NSControl {
        match self {
            Self::Switch(v) => v,
            Self::Slider(v) => v,
            Self::Button(v) => v,
            Self::Zoom(v) => v,
            Self::Segments(v) => v,
        }
    }

    fn container(&self, spec: &Control, mtm: MainThreadMarker) -> Retained<NSView> {
        let (dx, dy) = spec.insets();
        let control = self.control();
        if dx == 0. && dy == 0. {
            control.setWantsLayer(true);
            let view: &NSView = control;
            return view.retain();
        }
        let (x, y) = (f64::from(dx), f64::from(dy));
        let view = NSView::initWithFrame(
            NSView::alloc(mtm),
            NSRect::new(NSPoint::new(0., 0.), NSSize::new(128., 48.)),
        );
        view.setWantsLayer(true);
        let resize = NSAutoresizingMaskOptions::ViewWidthSizable
            | NSAutoresizingMaskOptions::ViewHeightSizable;
        let size = NSSize::new(128. - 2. * x, 48. - 2. * y);
        control.setAutoresizingMask(resize);
        if available!(macos = 26.0)
            && !available!(macos = 27.0)
            && matches!(spec, Control::Tool { .. } | Control::Button { .. })
        {
            let clip = NSView::initWithFrame(
                NSView::alloc(mtm),
                NSRect::new(
                    NSPoint::new(x - 1., y - 1.),
                    NSSize::new(size.width + 2., size.height + 2.),
                ),
            );
            clip.setWantsLayer(true);
            clip.setAutoresizingMask(resize);
            if let Some(layer) = clip.layer() {
                layer.setCornerRadius(if matches!(spec, Control::Tool { .. }) {
                    13.
                } else {
                    20.
                });
                layer.setMasksToBounds(true);
            }
            control.setFrame(NSRect::new(NSPoint::new(1., 1.), size));
            clip.addSubview(control);
            view.addSubview(&clip);
        } else {
            control.setFrame(NSRect::new(NSPoint::new(x, y), size));
            view.addSubview(control);
        }
        view
    }

    fn theme(&self, container: &NSView, light: bool, background: Hsla) {
        let name = unsafe {
            if light {
                NSAppearanceNameAqua
            } else {
                NSAppearanceNameDarkAqua
            }
        };
        let control = self.control();
        control.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        if let Some(layer) = container.layer() {
            let rgb = background.to_rgb();
            let color = NSColor::colorWithSRGBRed_green_blue_alpha(
                rgb.r.into(),
                rgb.g.into(),
                rgb.b.into(),
                1.,
            );
            layer.setBackgroundColor(Some(&color.CGColor()));
        }
    }

    fn apply(&self, previous: Option<&Control>, spec: &Control, events: &Events) {
        events.applying.set(true);
        let control = self.control();
        let enabled = match spec {
            Control::Switch { enabled, .. }
            | Control::Zoom { enabled, .. }
            | Control::Button { enabled, .. }
            | Control::Tool { enabled, .. }
            | Control::Segments { enabled, .. } => *enabled,
            Control::Slider {
                min, max, enabled, ..
            } => *enabled && min < max,
        };
        if control.isEnabled() != enabled {
            control.setEnabled(enabled);
        }
        match (self, spec) {
            (Self::Zoom(v), Control::Zoom { percent, .. }) => {
                let label = percent.map_or_else(|| "Fit".into(), |p| format!("{p}%"));
                if let Some(title) = v.itemAtIndex(0) {
                    title.setTitle(&NSString::from_str(&label));
                    v.synchronizeTitleAndSelectedItem();
                }
                let selected = ZOOM_LEVELS.iter().position(|&p| p == percent.unwrap_or(0));
                let old = match previous {
                    Some(Control::Zoom { percent, .. }) => {
                        ZOOM_LEVELS.iter().position(|&p| p == percent.unwrap_or(0))
                    }
                    _ => None,
                };
                if old != selected {
                    for index in old.into_iter().chain(selected) {
                        if let Some(item) = v.itemAtIndex(index as isize + 1) {
                            item.setState(isize::from(Some(index) == selected));
                        }
                    }
                }
                events.synced(selected.map(|i| i as i32));
            }
            (Self::Switch(v), Control::Switch { label, on, .. }) => {
                if !matches!(previous, Some(Control::Switch { label: old, .. }) if old == label) {
                    v.setAccessibilityLabel(Some(&NSString::from_str(label)));
                }
                if (v.state() == 1) != *on {
                    v.setState(isize::from(*on));
                }
                events.synced(Some(i32::from(*on)));
            }
            (
                Self::Slider(v),
                Control::Slider {
                    label,
                    min,
                    max,
                    value,
                    ..
                },
            ) => {
                if !matches!(previous, Some(Control::Slider { label: old, .. }) if old == label) {
                    v.setAccessibilityLabel(Some(&NSString::from_str(label)));
                }
                let high = (*max).max(*min);
                let value = (*value).clamp(*min, high);
                if !matches!(previous, Some(Control::Slider { min: a, max: b, .. }) if a == min && b == max)
                {
                    let (min, max) = (f64::from(*min), f64::from(high));
                    let old_max = v.maxValue();
                    if old_max < min {
                        v.setMaxValue(max);
                    }
                    if v.minValue() != min {
                        v.setMinValue(min);
                    }
                    if old_max >= min && old_max != max {
                        v.setMaxValue(max);
                    }
                }
                if v.doubleValue().round() as i32 == value {
                    events.synced(Some(value));
                } else if v.isHighlighted() && enabled {
                    events.pending.set(true);
                } else {
                    v.setDoubleValue(value.into());
                    events.synced(Some(value));
                }
            }
            (
                Self::Segments(v),
                Control::Segments {
                    labels, selected, ..
                },
            ) => {
                let old = match previous {
                    Some(Control::Segments { labels, .. }) => labels.as_slice(),
                    _ => &[],
                };
                if v.segmentCount() != labels.len() as isize {
                    v.setSegmentCount(labels.len() as isize);
                }
                for (index, label) in labels.iter().enumerate() {
                    if old.get(index) != Some(label) {
                        v.setLabel_forSegment(&NSString::from_str(label), index as isize);
                    }
                }
                let index = selected.filter(|&i| i < labels.len());
                let current = v.selectedSegment();
                if let Some(index) = index {
                    if current != index as isize {
                        v.setSelectedSegment(index as isize);
                    }
                } else if (0..labels.len() as isize).contains(&current) {
                    v.setSelected_forSegment(false, current);
                }
                events.synced(index.map(|i| i as i32));
            }
            (
                Self::Button(v),
                Control::Button {
                    title,
                    icon,
                    primary,
                    ..
                },
            ) => {
                if !matches!(previous, Some(Control::Button { title: old, .. }) if old == title) {
                    v.setTitle(&NSString::from_str(title));
                }
                if !matches!(previous, Some(Control::Button { icon: old, title: text, primary: large, .. }) if old == icon && large == primary && text.is_empty() == title.is_empty())
                {
                    let image = icon
                        .and_then(|glyph| template(glyph, if *primary { 17 } else { 15 }, None));
                    v.setImage(image.as_deref());
                    v.setImagePosition(if image.is_none() {
                        NSCellImagePosition::NoImage
                    } else if title.is_empty() {
                        NSCellImagePosition::ImageOnly
                    } else {
                        NSCellImagePosition::ImageLeading
                    });
                }
                if !matches!(previous, Some(Control::Button { primary: old, .. }) if old == primary)
                {
                    v.setControlSize(if *primary {
                        NSControlSize::Large
                    } else {
                        NSControlSize::Regular
                    });
                    if available!(macos = 26.0) {
                        v.setTintProminence(if *primary {
                            NSTintProminence::Primary
                        } else {
                            NSTintProminence::Automatic
                        });
                    } else {
                        v.setBezelColor(primary.then(NSColor::controlAccentColor).as_deref());
                    }
                }
            }
            (Self::Button(v), Control::Tool { label, icon, .. }) => {
                if !matches!(previous, Some(Control::Tool { icon: old, .. }) if old == icon) {
                    v.setTitle(&NSString::new());
                    v.setImage(template(*icon, 16, None).as_deref());
                    v.setImagePosition(NSCellImagePosition::ImageOnly);
                }
                if !matches!(previous, Some(Control::Tool { label: old, .. }) if old == label) {
                    let description = NSString::from_str(label);
                    v.setAccessibilityLabel(Some(&description));
                    v.setToolTip(Some(&description));
                }
            }
            _ => debug_assert!(false, "Changing control type requires a new native host"),
        }
        events.applying.set(false);
    }
}

fn set_icons(segments: &NSSegmentedControl, icons: &[(Icon, &'static str)]) -> Result<()> {
    for (index, &(icon, label)) in icons.iter().enumerate() {
        let image =
            template(icon, 14, Some(label)).with_context(|| format!("Missing icon for {label}"))?;
        let index = index as isize;
        segments.setImageScaling_forSegment(NSImageScaling::ScaleProportionallyDown, index);
        segments.setImage_forSegment(Some(&image), index);
        segments.setToolTip_forSegment(Some(&NSString::from_str(label)), index);
    }
    Ok(())
}

pub(super) struct Host {
    widget: Widget,
    container: Retained<NSView>,
    target: Retained<Target>,
    view: NativeView,
    previous: RefCell<Control>,
    theme: Cell<(bool, Hsla)>,
}

impl Host {
    pub(super) fn new(
        id: &str,
        spec: &Control,
        light: bool,
        background: Hsla,
        sender: Sender<i32>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Self> {
        let mtm = MainThreadMarker::new().context("AppKit controls require the main thread")?;
        let (widget, action) = Widget::new(spec, mtm);
        let target = Target::with_sender(mtm, sender);
        let control = widget.control();
        control.setAccessibilityIdentifier(Some(&NSString::from_str(id)));
        widget.apply(None, spec, target.ivars());
        if matches!(
            spec,
            Control::Tool { .. } | Control::Button { icon: Some(_), .. }
        ) && let Widget::Button(button) = &widget
        {
            anyhow::ensure!(button.image().is_some(), "Missing icon for {id}");
        }
        if let Widget::Segments(segments) = &widget {
            match id {
                "display" => segments.setControlSize(NSControlSize::Small),
                "mode" => set_icons(
                    segments,
                    &[(Icon::Image, "Single"), (Icon::Images, "Batch")],
                )?,
                "comparison" | "comparison-compact" => set_icons(
                    segments,
                    &[
                        (Icon::SeparatorVertical, "Split"),
                        (Icon::Search, "Lens"),
                        (Icon::Columns2, "Side by side"),
                    ],
                )?,
                _ => {}
            }
        }
        let container = widget.container(spec, mtm);
        let view = unsafe { NativeView::new(NonNull::from(&*container).cast(), window, cx) }?;
        widget.theme(&container, light, background);
        view.set_background(background, cx);
        unsafe {
            control.setTarget(Some(&target));
            control.setAction(Some(action));
        }
        Ok(Self {
            widget,
            container,
            target,
            view,
            previous: RefCell::new(spec.clone()),
            theme: Cell::new((light, background)),
        })
    }

    pub(super) fn sync(&self, spec: &Control, light: bool, background: Hsla) {
        if self.theme.get() != (light, background) {
            self.widget.theme(&self.container, light, background);
            self.theme.set((light, background));
        }
        let mut previous = self.previous.borrow_mut();
        let events = self.target.ivars();
        let changed = *previous != *spec;
        if changed || events.pending.get() {
            self.widget.apply(Some(&previous), spec, events);
        }
        if changed {
            previous.clone_from(spec);
        }
    }

    pub(super) fn set_zoom(&self, percent: Option<u16>) {
        let Control::Zoom { enabled, .. } = *self.previous.borrow() else {
            return;
        };
        let (light, background) = self.theme.get();
        self.sync(&Control::Zoom { percent, enabled }, light, background);
    }

    pub(super) fn view(&self) -> NativeView {
        self.view.clone()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        unsafe {
            self.widget.control().setAction(None);
            self.widget.control().setTarget(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Events, Icon, NSSize, retina_image, template};

    #[test]
    fn native_templates_reuse_the_right_size_and_accessibility_description() {
        objc2::rc::autoreleasepool(|_| {
            let lens = template(Icon::Search, 14, Some("Lens")).unwrap();
            let cached = template(Icon::Search, 14, Some("Lens")).unwrap();
            assert!(std::ptr::eq(&*lens, &*cached));
            assert!(lens.isTemplate());
            assert_eq!(lens.size(), NSSize::new(14., 14.));
            assert_eq!(lens.accessibilityDescription().unwrap().to_string(), "Lens");
            let button = template(Icon::Search, 16, None).unwrap();
            assert!(!std::ptr::eq(&*lens, &*button));
            assert_eq!(button.size(), NSSize::new(16., 16.));
            let retina = retina_image(Icon::ImageUpscale.svg().as_bytes(), 17).unwrap();
            assert!(retina.isValid());
        });
    }

    #[test]
    fn continuous_values_only_send_distinct_steps() {
        let (tx, rx) = async_channel::unbounded();
        let events = Events::new(tx);
        events.synced(Some(64));
        for value in [64, 65, 65, 66, 65, 65] {
            events.changed(value);
        }
        assert_eq!(rx.try_recv(), Ok(65));
        assert_eq!(rx.try_recv(), Ok(66));
        assert_eq!(rx.try_recv(), Ok(65));
        assert!(rx.is_empty());
        assert!(events.pending.get());
    }

    #[test]
    fn cancelled_selection_can_be_reopened() {
        let (tx, rx) = async_channel::unbounded();
        let events = Events::new(tx);
        events.synced(Some(0));
        events.selected(4);
        assert_eq!(rx.try_recv(), Ok(4));
        assert!(events.pending.get());
        events.synced(Some(0));
        assert!(!events.pending.get());
        events.selected(4);
        assert_eq!(rx.try_recv(), Ok(4));
        events.synced(Some(4));
        events.selected(4);
        assert_eq!(rx.try_recv(), Ok(4));
    }

    #[test]
    fn syncing_skips_actions_and_preserves_subsequent_clicks() {
        let (tx, rx) = async_channel::unbounded();
        let events = Events::new(tx);
        events.applying.set(true);
        events.changed(1);
        events.selected(2);
        events.pressed();
        assert!(rx.is_empty());
        assert!(!events.pending.get());
        events.applying.set(false);
        events.pressed();
        events.pressed();
        assert_eq!(rx.try_recv(), Ok(1));
        assert_eq!(rx.try_recv(), Ok(1));
    }
}
