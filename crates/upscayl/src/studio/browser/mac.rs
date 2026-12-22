use super::Pick;
use anyhow::{Context, Result, ensure};
use block2::RcBlock;
use objc2::{MainThreadMarker, class, msg_send, rc::Retained};
use objc2_app_kit::{
    NSApplication, NSModalResponse, NSModalResponseCancel, NSModalResponseOK, NSOpenPanel,
};
use objc2_foundation::{NSArray, NSString, NSURL};
use objc2_uniform_type_identifiers::UTType;
use std::path::PathBuf;

fn content_types(kind: Pick) -> Result<Vec<Retained<UTType>>> {
    let mut types = Vec::new();
    for ext in kind.extensions() {
        let content_type = UTType::typeWithFilenameExtension(&NSString::from_str(ext))
            .with_context(|| format!("No file type for .{ext}"))?;
        if !types.contains(&content_type) {
            types.push(content_type);
        }
    }
    Ok(types)
}

pub(super) async fn prompt(kind: Pick, directory: Option<PathBuf>) -> Result<Option<Vec<PathBuf>>> {
    let main = MainThreadMarker::new().context("Open panel requires the main thread")?;
    let app = NSApplication::sharedApplication(main);
    let parent = app.mainWindow().or_else(|| app.keyWindow());
    if parent
        .as_ref()
        .is_some_and(|window| window.attachedSheet().is_some() || window.sheetParent().is_some())
    {
        return Ok(None);
    }
    let panel: Option<Retained<NSOpenPanel>> = unsafe { msg_send![class!(NSOpenPanel), openPanel] };
    let panel = panel.context("macOS could not open the file picker")?;
    panel.setMessage(Some(&NSString::from_str(kind.title())));
    panel.setCanChooseDirectories(kind.folders());
    panel.setCanChooseFiles(!kind.folders());
    panel.setAllowsMultipleSelection(!kind.folders());
    panel.setCanCreateDirectories(kind == Pick::Output);
    panel.setResolvesAliases(true);
    if !kind.folders() {
        panel.setAllowedContentTypes(&NSArray::from_retained_slice(&content_types(kind)?));
    }
    if let Some(url) = directory.and_then(NSURL::from_directory_path) {
        panel.setDirectoryURL(Some(&url));
    }
    let (send, receive) = async_channel::bounded(1);
    let handler = RcBlock::new(move |response: NSModalResponse| {
        let _ = send.try_send(response);
    });
    if let Some(window) = parent {
        panel.beginSheetModalForWindow_completionHandler(&window, &handler);
    } else {
        panel.beginWithCompletionHandler(&handler);
    }
    let response = receive.recv().await?;
    if response == NSModalResponseCancel {
        return Ok(None);
    }
    ensure!(response == NSModalResponseOK, "Open panel failed");
    let paths: Vec<_> = panel
        .URLs()
        .iter()
        .filter(|url| url.isFileURL())
        .filter_map(|url| url.to_file_path())
        .filter(|path| kind.folders() || kind.allows(path))
        .collect();
    ensure!(!paths.is_empty(), "No supported files selected");
    Ok(Some(paths))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appkit_can_resolve_the_supported_extensions() {
        objc2::rc::autoreleasepool(|_| {
            assert!(!content_types(Pick::Images).unwrap().is_empty());
            assert_eq!(content_types(Pick::Models).unwrap().len(), 1);
            assert!(content_types(Pick::Folder).unwrap().is_empty());
        });
    }
}
