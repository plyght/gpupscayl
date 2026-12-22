#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod cli;
mod prefs;
mod studio;
mod theme;

use anyhow::Result;
use clap::Parser;
use gpui::{
    App, Bounds, Focusable, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, point, prelude::*, px, size,
};
use gpui_platform::application;
use prefs::Paths;
use std::{path::PathBuf, time::Instant};
use studio::performance::Session;
use studio::{Launch, Studio};

fn opened_files(urls: Vec<String>) -> Vec<PathBuf> {
    urls.into_iter()
        .filter_map(|s| {
            if let Ok(url) = url::Url::parse(&s)
                && url.scheme() == "file"
            {
                return url.to_file_path().ok();
            }
            let path = PathBuf::from(s);
            path.is_absolute().then_some(path)
        })
        .collect()
}

fn main() -> Result<()> {
    let launched = Instant::now();
    let args = cli::Cli::parse();
    let paths = Paths::new(args.models_dir)?;
    if let Some(command) = args.command {
        return command.run(paths, launched);
    }
    open(paths, args.paths, None)
}

fn open(paths: Paths, inputs: Vec<PathBuf>, session: Option<Session>) -> Result<()> {
    studio::prepare(inputs.is_empty(), session.is_some());
    let launch = Launch::new(inputs);
    let status = session.as_ref().map(Session::status);
    let trace = session.as_ref().map(Session::timer);
    let mark = move |name| {
        if let Some(ref trace) = trace {
            trace.mark(name);
        }
    };
    mark("setup_ms");
    let app = application().with_assets(theme::Assets);
    mark("application_ms");
    let fonts = app.text_system();
    app.background_executor()
        .spawn(async move {
            let weights = [gpui::FontWeight::MEDIUM, gpui::FontWeight::SEMIBOLD];
            fonts.prewarm_fonts(&weights.map(|weight| gpui::Font {
                weight,
                ..gpui::font(theme::UI_FONT)
            }));
        })
        .detach();
    let (incoming, requests) = async_channel::unbounded();
    app.on_open_urls(move |urls| {
        let files = opened_files(urls);
        if !files.is_empty() {
            let _ = incoming.try_send(files);
        }
    });
    app.run(move |cx: &mut App| {
        mark("app_ready_ms");
        let launch = if launch.is_empty()
            && let Ok(files) = requests.try_recv()
        {
            Launch::new(files)
        } else {
            launch
        };
        let size_on_screen = cx
            .primary_display()
            .or_else(|| cx.displays().into_iter().next())
            .map(|d| d.visible_bounds().size);
        let size = size_on_screen
            .map(|s| {
                size(
                    (s.width - px(72.)).clamp(px(820.), px(1320.)),
                    (s.height - px(76.)).clamp(px(596.), px(848.)),
                )
            })
            .unwrap_or_else(|| size(px(1240.), px(804.)));
        let size = if session.as_ref().is_some_and(Session::wide) {
            gpui::size(px(1320.), px(848.))
        } else {
            size
        };
        let bounds = Bounds::centered(None, size, cx);
        let options = WindowOptions {
            show: !cfg!(target_os = "macos"),
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(gpui::size(px(820.), px(596.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Upscayl".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(15.), px(16.))),
            }),
            app_owns_titlebar_drag: true,
            window_decorations: Some(WindowDecorations::Client),
            window_background: WindowBackgroundAppearance::Opaque,
            app_id: Some("org.upscayl.GPUI".into()),
            ..Default::default()
        };
        mark("before_window_ms");
        let opened = cx.open_window(options, |window, cx| {
            mark("window_ready_ms");
            let meter = session.as_ref().map(Session::timer);
            let studio = cx.new(|cx| Studio::new(paths, launch, requests, meter, window, cx));
            if let Some(session) = session {
                session.start(&studio, window, cx);
            }
            window.focus(&studio.focus_handle(cx), cx);
            #[cfg(target_os = "macos")]
            studio::native::prepare_window(window);
            window.activate_window();
            mark("studio_ready_ms");
            studio
        });
        let main = match opened {
            Ok(main) => main.window_id(),
            Err(error) => {
                eprintln!("Could not open Upscayl. {error:#}");
                cx.quit();
                return;
            }
        };
        cx.on_window_closed(move |cx, id| {
            if id == main {
                cx.quit();
            }
        })
        .detach();
        mark("window_opened_ms");
        cx.activate(true);
        studio::menus::install(cx);
        mark("menu_ready_ms");
    });
    status.map_or(Ok(()), |s| s.finish())
}

#[cfg(test)]
mod tests {
    #[test]
    fn open_requests_accept_local_images_only() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("photo #2.png");
        let local = url::Url::from_file_path(&file).unwrap();
        let paths = super::opened_files(vec![
            local.to_string(),
            "https://example.org/image.png".into(),
            "relative.jpg".into(),
        ]);
        assert_eq!(paths, [file]);
    }
}
