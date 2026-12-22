use super::*;
use gpui::{Action, KeyBinding, Menu, MenuItem, SystemMenuType};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Command {
    Open,
    Folder,
    Output,
    Recents,
    Settings,
    Keys,
    Copy,
    Paste,
    Models,
    Reveal,
    Start,
    Stop,
    Sidebar,
    Fit,
    Actual,
    ZoomIn,
    ZoomOut,
    Fullscreen,
    Minimize,
    Split,
    Lens,
    Pair,
    Hide,
    HideOthers,
    ShowAll,
    Close,
    Quit,
}

#[derive(Action, Clone, Copy, PartialEq, Eq, Debug)]
#[action(namespace=upscayl,no_json)]
pub(super) struct MenuAction(pub(super) Command);

pub(crate) fn install(cx: &mut App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    use Command::*;
    let mut keys = Vec::new();
    let mut item = |text: &'static str, command, key: &'static str| {
        let action = MenuAction(command);
        if !key.is_empty() {
            keys.push(KeyBinding::new(key, action, Some("Upscayl")));
        }
        MenuItem::action(text, action)
    };
    let menus = [
        Menu::new("Upscayl").items([
            item("Settings…", Settings, "cmd-,"),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            item("Hide Upscayl", Hide, "cmd-h"),
            item("Hide Others", HideOthers, "cmd-alt-h"),
            item("Show All", ShowAll, ""),
            MenuItem::separator(),
            item("Quit Upscayl", Quit, "cmd-q"),
        ]),
        Menu::new("File").items([
            item("Open Images…", Open, "cmd-o"),
            item("Open Folder…", Folder, "cmd-shift-o"),
            item("Recent Images", Recents, "cmd-r"),
            MenuItem::separator(),
            item("Select Output Folder…", Output, "cmd-s"),
            item("Show Output in Finder", Reveal, "cmd-shift-r"),
            MenuItem::separator(),
            item("Close Window", Close, "cmd-w"),
        ]),
        Menu::new("Edit").items([
            item("Copy Upscaled Image", Copy, "cmd-c"),
            item("Paste Image", Paste, "cmd-v"),
        ]),
        Menu::new("Image").items([
            item("Choose AI Model…", Models, "cmd-shift-m"),
            item("Upscayl", Start, "cmd-enter"),
            item("Stop", Stop, "cmd-."),
        ]),
        Menu::new("View").items([
            item("Toggle Sidebar", Sidebar, "cmd-b"),
            MenuItem::separator(),
            item("Split", Split, ""),
            item("Lens", Lens, ""),
            item("Side by Side", Pair, ""),
            MenuItem::separator(),
            item("Zoom In", ZoomIn, "cmd-="),
            item("Zoom Out", ZoomOut, "cmd--"),
            item("Actual Size", Actual, "cmd-1"),
            item("Fit Image", Fit, "cmd-0"),
            MenuItem::separator(),
            item("Toggle Full Screen", Fullscreen, "ctrl-cmd-f"),
        ]),
        Menu::new("Window").items([item("Minimize", Minimize, "cmd-m")]),
        Menu::new("Help").items([item("Keyboard Shortcuts", Keys, "cmd-/")]),
    ];
    cx.bind_keys(keys);
    cx.set_menus(menus);
}

impl Studio {
    pub(super) fn handle_menu(
        &mut self,
        action: &MenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Command::*;
        let modal = self.sheet.is_some() || self.picker.is_some();
        match action.0 {
            Close | Quit => self.close(window, cx),
            Hide => cx.hide(),
            HideOthers => cx.hide_other_apps(),
            ShowAll => cx.unhide_other_apps(),
            Minimize => window.minimize_window(),
            Fullscreen => window.toggle_fullscreen(),
            Paste if modal => self.paste_size(cx),
            _ if modal => return,
            Open => self.pick(Pick::Images, cx),
            Folder => self.pick(Pick::Folder, cx),
            Output => self.pick(Pick::Output, cx),
            Recents => self.sheet = Some(Sheet::Recent),
            Settings => self.show_settings(Tab::General, window, cx),
            Keys => self.show_settings(Tab::Keys, window, cx),
            Copy => self.copy_result(cx),
            Paste => self.paste(cx),
            Models if !self.busy() => self.sheet = Some(Sheet::Models),
            Models => return,
            Reveal => self.reveal(cx),
            Start => self.start(cx),
            Stop => self.cancel(cx),
            Sidebar => self.prefs.show_sidebar = !self.prefs.show_sidebar,
            Fit => self.viewer.reset(),
            Actual => self.viewer.actual(),
            ZoomIn => self.viewer.zoom_by(1.25),
            ZoomOut => self.viewer.zoom_by(0.8),
            Split => self.set_compare(Compare::Split),
            Lens => self.set_compare(Compare::Lens),
            Pair => self.set_compare(Compare::SideBySide),
        }
        self.changed(cx);
        cx.stop_propagation();
    }
}
