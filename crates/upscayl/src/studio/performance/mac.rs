use crate::studio::native::native_window;
use anyhow::{Context, Result, bail, ensure};
use block2::RcBlock;
use gpui::{AsyncWindowContext, Keystroke};
use objc2::{AnyThread, MainThreadMarker, available, rc::Retained};
use objc2_app_kit::{
    NSAccessibility, NSApplication, NSBezelStyle, NSButton, NSControl, NSPopUpButton,
    NSSegmentedControl, NSSlider, NSSwitch, NSView, NSWindowButton, NSWindowOcclusionState,
};
use objc2_core_foundation::{CFMutableData, CFString};
use objc2_core_graphics::{CGImage, CGPreflightScreenCaptureAccess};
use objc2_foundation::{NSError, NSPoint, NSString};
use objc2_image_io::CGImageDestination;
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};
use std::{
    fs,
    io::Write,
    path::Path,
    process::Command,
    sync::mpsc::{self, Sender},
    time::{Duration, Instant},
};

pub(super) fn capture(
    window: &gpui::Window,
    destination: &Path,
) -> impl Future<Output = Result<()>> + 'static + use<> {
    let id = window_id(window);
    let destination = destination.to_owned();
    async move {
        let id = id?;
        let (send, receive) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("Window capture".into())
            .spawn(move || {
                let result = objc2::rc::autoreleasepool(|_| save(id, &destination));
                let _ = send.try_send(result);
            })?;
        receive
            .recv()
            .await
            .context("Window capture worker stopped")?
    }
}

pub(super) fn window_id(window: &gpui::Window) -> Result<u32> {
    let native = native_window(window)?;
    let id = u32::try_from(native.windowNumber())?;
    ensure!(native.isVisible() && id > 0, "Window is not visible");
    Ok(id)
}

pub(super) async fn settings_window(
    main: &mut AsyncWindowContext,
    main_id: u32,
) -> Result<(AsyncWindowContext, u32)> {
    let start = Instant::now();
    loop {
        let windows = main.update(|_, app| app.windows())?;
        ensure!(windows.len() <= 2, "Duplicate Settings windows");
        if let Some(handle) = windows.into_iter().find(|w| *w != main.window_handle()) {
            let mut child = handle.update(main, |_, window, app| window.to_async(app))?;
            let native = child.update(|window, _| native_window(window))??;
            if native.isVisible()
                && native.windowNumber() > 0
                && native
                    .occlusionState()
                    .contains(NSWindowOcclusionState::Visible)
            {
                let id = u32::try_from(native.windowNumber())?;
                ensure!(
                    id != main_id
                        && native.sheetParent().is_none()
                        && native.title() == NSString::from_str("Settings"),
                    "Expected an independent Settings window"
                );
                return Ok((child, id));
            }
        }
        ensure!(
            start.elapsed() < Duration::from_secs(10),
            "Settings did not open in a separate window"
        );
        main.background_executor()
            .timer(Duration::from_millis(16))
            .await;
    }
}

pub(super) fn shortcut(cx: &mut AsyncWindowContext, key: &'static str) -> Result<()> {
    let stroke = Keystroke::parse(key)?;
    ensure!(
        cx.update(|window, app| window.dispatch_keystroke(stroke, app))?,
        "Window did not handle {key}"
    );
    Ok(())
}

pub(super) fn close_settings(cx: &mut AsyncWindowContext) -> Result<()> {
    let window = cx.update(|window, _| native_window(window))??;
    let button = window
        .standardWindowButton(NSWindowButton::CloseButton)
        .context("Settings is missing the native close button")?;
    ensure!(
        button.isEnabled() && !button.isHiddenOrHasHiddenAncestor(),
        "Settings close button is unavailable"
    );
    window.performClose(None);
    Ok(())
}

pub(super) async fn wait_for_close(
    main: &mut AsyncWindowContext,
    main_id: u32,
    id: u32,
) -> Result<()> {
    let start = Instant::now();
    let app =
        NSApplication::sharedApplication(MainThreadMarker::new().context("Expected main thread")?);
    loop {
        let closed = main.update(|window, app| app.windows() == [window.window_handle()])?;
        if closed
            && app
                .windowWithWindowNumber(id as isize)
                .is_none_or(|window| !window.isVisible())
        {
            ensure!(
                main.update(|window, _| window_id(window))?? == main_id,
                "Closing Settings replaced the editor"
            );
            return Ok(());
        }
        ensure!(
            start.elapsed() < Duration::from_secs(10),
            "Settings window {id} remained open"
        );
        main.background_executor()
            .timer(Duration::from_millis(16))
            .await;
    }
}

pub(super) fn verify_settings(
    cx: &mut AsyncWindowContext,
    size: i32,
    selection: isize,
) -> Result<()> {
    let window = cx.update(|window, _| native_window(window))??;
    let root = window
        .contentView()
        .context("Missing Settings content view")?;
    let slider = find_control(root.clone(), &NSString::from_str("lens-size"))
        .context("Missing lens slider after reopening Settings")?;
    let appearance = find_control(root, &NSString::from_str("appearance"))
        .context("Missing appearance selector after reopening Settings")?;
    ensure!(
        slider
            .downcast_ref::<NSSlider>()
            .is_some_and(|s| s.integerValue() == size as isize)
            && appearance
                .downcast_ref::<NSSegmentedControl>()
                .is_some_and(|s| s.selectedSegment() == selection),
        "Reopened Settings did not reflect the changed preferences"
    );
    Ok(())
}

fn find_control(root: Retained<NSView>, id: &NSString) -> Option<Retained<NSView>> {
    if root.isHiddenOrHasHiddenAncestor() {
        return None;
    }
    if let Some(control) = root.downcast_ref::<NSControl>()
        && control.accessibilityIdentifier().as_deref() == Some(id)
    {
        return Some(root);
    }
    root.subviews()
        .to_vec()
        .into_iter()
        .find_map(|view| find_control(view, id))
}

pub(super) enum Interaction {
    Press,
    Toggle(bool),
    Slide(i32),
    Select(usize),
    Zoom(usize, &'static str),
}

pub(super) fn interact(
    cx: &mut gpui::AsyncWindowContext,
    id: &str,
    action: Interaction,
) -> Result<()> {
    let window = cx.update(|window, _| native_window(window))??;
    let root = window.contentView().context("Missing content view")?;
    let view = find_control(root.clone(), &NSString::from_str(id))
        .with_context(|| format!("No visible AppKit control for {id}"))?;
    let control = view
        .downcast_ref::<NSControl>()
        .context("Expected NSControl")?;
    ensure!(control.isEnabled(), "Disabled control {id}");
    let bounds = view.visibleRect();
    ensure!(
        bounds.size.width > 0. && bounds.size.height > 0.,
        "Empty AppKit control {id}"
    );
    let center = NSPoint::new(
        bounds.origin.x + bounds.size.width / 2.,
        bounds.origin.y + bounds.size.height / 2.,
    );
    let parent = unsafe { root.superview() };
    let position = view.convertPoint_toView(center, parent.as_deref());
    let hit = root
        .hitTest(position)
        .with_context(|| format!("No pointer target for {id}"))?;
    ensure!(
        hit.isDescendantOf(&view),
        "Pointer cannot reach AppKit control {id}, found {hit:?}"
    );
    match action {
        Interaction::Zoom(index, expected) => {
            let popup = view
                .downcast_ref::<NSPopUpButton>()
                .context("Expected NSPopUpButton")?;
            ensure!(
                popup.pullsDown()
                    && popup.usesItemFromMenu()
                    && index + 1 < popup.numberOfItems() as usize,
                "Invalid zoom menu"
            );
            let title = popup.title().to_string();
            ensure!(
                title == expected,
                "Zoom title was {title:?}, expected {expected:?}"
            );
            popup.selectItemAtIndex(index as isize + 1);
        }
        Interaction::Press => {
            let button = view
                .downcast_ref::<NSButton>()
                .context("Expected NSButton")?;
            if available!(macos = 26.0) {
                ensure!(
                    button.bezelStyle() == NSBezelStyle::Glass,
                    "Expected a glass button"
                );
            }
        }
        Interaction::Toggle(value) => {
            let toggle = view
                .downcast_ref::<NSSwitch>()
                .context("Expected NSSwitch")?;
            toggle.setState(isize::from(value));
        }
        Interaction::Slide(value) => {
            let slider = view
                .downcast_ref::<NSSlider>()
                .context("Expected NSSlider")?;
            ensure!(slider.isContinuous(), "Expected a continuous slider");
            slider.setDoubleValue(value.into());
        }
        Interaction::Select(index) => {
            let segments = view
                .downcast_ref::<NSSegmentedControl>()
                .context("Expected NSSegmentedControl")?;
            ensure!(
                (index as isize) < segments.segmentCount(),
                "Invalid segment"
            );
            segments.setSelectedSegment(index as isize);
        }
    }
    let target = control.target().context("Missing control target")?;
    let selector = control.action().context("Missing control action")?;
    ensure!(
        unsafe { control.sendAction_to(Some(selector), Some(&target)) },
        "Action failed for {id}"
    );
    eprintln!("Exercised AppKit control {id}");
    Ok(())
}

fn save(id: u32, destination: &Path) -> Result<()> {
    let bytes = capture_process_window(id).or_else(|error| {
        if !CGPreflightScreenCaptureAccess() {
            return Err(error);
        }
        capture_number(id).with_context(|| format!("ScreenCaptureKit failed ({error:#})"))
    })?;
    let destination = std::path::absolute(destination)?;
    let folder = destination.parent().context("Missing screenshot folder")?;
    fs::create_dir_all(folder)?;
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(&bytes)?;
    file.persist(&destination)?;
    Ok(())
}

fn capture_process_window(id: u32) -> Result<Vec<u8>> {
    ensure!(
        available!(macos = 14.4),
        "Current-process capture requires macOS 14.4"
    );
    let (send, receive) = mpsc::channel();
    let callback = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| {
            let result = unsafe {
                with_reply(content, error, |content| {
                    capture_filtered(content, id, send.clone())
                })
            };
            if let Err(error) = result {
                let _ = send.send(Err(error));
            }
        },
    );
    unsafe {
        SCShareableContent::getCurrentProcessShareableContentWithCompletionHandler(&callback);
    }
    receive
        .recv_timeout(Duration::from_secs(5))
        .context("No ScreenCaptureKit reply")?
        .and_then(validate)
}

unsafe fn with_reply<T, U>(
    value: *mut T,
    error: *mut NSError,
    process: impl FnOnce(&T) -> Result<U>,
) -> Result<U> {
    if let Some(error) = unsafe { error.as_ref() } {
        bail!("Window capture failed. {error}");
    }
    process(unsafe { value.as_ref() }.context("Window capture returned no data")?)
}

fn capture_filtered(
    content: &SCShareableContent,
    id: u32,
    send: Sender<Result<Vec<u8>>>,
) -> Result<()> {
    let target = unsafe { content.windows() }
        .to_vec()
        .into_iter()
        .find(|window| unsafe { window.windowID() == id })
        .context("The app window is unavailable to ScreenCaptureKit")?;
    let filter = unsafe {
        SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &target)
    };
    let size = unsafe { filter.contentRect() }.size;
    let scale = f64::from(unsafe { filter.pointPixelScale() });
    let width = (size.width * scale).round() as usize;
    let height = (size.height * scale).round() as usize;
    ensure!(
        width > 0 && height > 0 && width.saturating_mul(height) <= 100_000_000,
        "Invalid capture size"
    );
    let config = unsafe { SCStreamConfiguration::new() };
    let callback = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
        let _ = send.send(unsafe { with_reply(image, error, encode) });
    });
    unsafe {
        config.setWidth(width);
        config.setHeight(height);
        config.setIgnoreShadowsSingleWindow(true);
        config.setShowsCursor(false);
        SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
            &filter,
            &config,
            Some(&callback),
        );
    }
    Ok(())
}

fn encode(image: &CGImage) -> Result<Vec<u8>> {
    let data = CFMutableData::new(None, 0).context("Could not allocate screenshot buffer")?;
    let kind = CFString::from_static_str("public.png");
    let writer = unsafe { CGImageDestination::with_data(&data, &kind, 1, None) }
        .context("ImageIO PNG encoder is unavailable")?;
    unsafe { writer.add_image(image, None) };
    ensure!(unsafe { writer.finalize() }, "PNG encoding failed");
    Ok(data.to_vec())
}

fn capture_number(id: u32) -> Result<Vec<u8>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("window.png");
    let output = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-o", "-t", "png"])
        .arg(format!("-l{id}"))
        .arg(&path)
        .output()?;
    ensure!(
        output.status.success(),
        "Window-only screencapture failed. {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    validate(fs::read(path)?)
}

fn validate(bytes: Vec<u8>) -> Result<Vec<u8>> {
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)?.into_rgba8();
    let mut pixels = image
        .rows()
        .skip(image.height() as usize / 8)
        .take(image.height() as usize * 3 / 4)
        .flatten()
        .filter(|pixel| pixel[3] == 255);
    let first = pixels.next().context("Transparent window capture")?;
    ensure!(
        pixels.any(|pixel| (0..3).any(|i| pixel[i].abs_diff(first[i]) > 16)),
        "Blank window capture"
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    use std::io::Cursor;

    fn png(image: &RgbaImage) -> Vec<u8> {
        let mut data = Cursor::new(Vec::new());
        image.write_to(&mut data, image::ImageFormat::Png).unwrap();
        data.into_inner()
    }

    #[test]
    fn rejects_missing_content_below_titlebar() {
        assert!(validate(Vec::new()).is_err());
        assert!(validate(png(&RgbaImage::new(128, 128))).is_err());
        let mut window = RgbaImage::from_pixel(128, 128, Rgba([24, 24, 24, 255]));
        let white = Rgba([255; 4]);
        window.put_pixel(30, 5, white);
        assert!(validate(png(&window)).is_err());
        window.put_pixel(30, 50, white);
        let output = png(&window);
        assert_eq!(validate(output.clone()).unwrap(), output);
    }
}
