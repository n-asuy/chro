//! Native pasteboard reads and the image picker behind composer
//! attachments: the macOS pasteboard keeps every item and its file URL, and
//! the image picker filters to image types on every platform.

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    use block2::RcBlock;
    use futures::channel::oneshot;
    use gpui::{Image, ImageFormat};
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::{NSArray, NSData, NSString};

    pub fn clipboard_files() -> Vec<PathBuf> {
        unsafe {
            let board: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
            let items: Option<Retained<NSArray<AnyObject>>> = msg_send![board, pasteboardItems];
            items.into_iter().flat_map(|items| items.iter().filter_map(|item| {
                let value: Option<Retained<NSString>> = msg_send![&*item, stringForType: &*NSString::from_str("public.file-url")];
                crate::composer_io::clipboard_file_url(&value?.to_string())
            }).collect::<Vec<_>>()).collect()
        }
    }

    pub fn clipboard_images() -> Vec<Image> {
        unsafe {
            let board: *mut AnyObject = msg_send![class!(NSPasteboard), generalPasteboard];
            let items: Option<Retained<NSArray<AnyObject>>> = msg_send![board, pasteboardItems];
            items
                .into_iter()
                .flat_map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            let file_url: Option<Retained<NSString>> = msg_send![&*item, stringForType: &*NSString::from_str("public.file-url")];
                            if !crate::composer_io::clipboard_bitmap_fallback(file_url.as_ref().map(|url| url.to_string()).as_deref()) {
                                return None;
                            }
                            for (name, format) in [
                                ("public.png", ImageFormat::Png),
                                ("public.jpeg", ImageFormat::Jpeg),
                                ("org.webmproject.webp", ImageFormat::Webp),
                                ("com.compuserve.gif", ImageFormat::Gif),
                                ("public.svg-image", ImageFormat::Svg),
                                ("com.microsoft.bmp", ImageFormat::Bmp),
                                ("public.tiff", ImageFormat::Tiff),
                            ] {
                                let data: Option<Retained<NSData>> =
                                    msg_send![&*item, dataForType: &*NSString::from_str(name)];
                                if let Some(data) = data.filter(|data| data.length() > 0) {
                                    return Some(Image::from_bytes(format, data.to_vec()));
                                }
                            }
                            None
                        })
                        .collect::<Vec<_>>()
                })
                .collect()
        }
    }

    pub fn choose_images(prompt: &str) -> oneshot::Receiver<anyhow::Result<Option<Vec<PathBuf>>>> {
        let (sender, receiver) = oneshot::channel();
        let sender = Rc::new(RefCell::new(Some(sender)));
        unsafe {
            let panel: Retained<AnyObject> = msg_send![class!(NSOpenPanel), openPanel];
            let _: () = msg_send![&*panel, setCanChooseFiles: true];
            let _: () = msg_send![&*panel, setCanChooseDirectories: false];
            let _: () = msg_send![&*panel, setAllowsMultipleSelection: true];
            let _: () = msg_send![&*panel, setAllowsOtherFileTypes: false];
            let types = NSArray::from_slice(&[&*NSString::from_str("public.image")]);
            let _: () = msg_send![&*panel, setAllowedFileTypes: &*types];
            let _: () = msg_send![&*panel, setPrompt: &*NSString::from_str(prompt)];
            let completion_panel = panel.clone();
            let completion = RcBlock::new(move |response: isize| {
                let paths = if response == 1 {
                    let urls: Retained<NSArray<AnyObject>> = msg_send![&*completion_panel, URLs];
                    Some(
                        urls.iter()
                            .filter_map(|url| {
                                let path: Option<Retained<NSString>> = msg_send![&*url, path];
                                path.map(|path| PathBuf::from(path.to_string()))
                            })
                            .collect(),
                    )
                } else {
                    None
                };
                if let Some(sender) = sender.borrow_mut().take() {
                    let _ = sender.send(Ok(paths));
                }
            });
            let _: () = msg_send![&*panel, beginWithCompletionHandler: &*completion];
        }
        receiver
    }
}

#[cfg(target_os = "macos")]
pub(crate) use mac::{clipboard_files, clipboard_images};

#[cfg(target_os = "macos")]
pub(crate) async fn choose_images(prompt: &str) -> anyhow::Result<Option<Vec<std::path::PathBuf>>> {
    mac::choose_images(prompt).await?
}

#[cfg(not(target_os = "macos"))]
pub(crate) async fn choose_images(prompt: &str) -> anyhow::Result<Option<Vec<std::path::PathBuf>>> {
    let files = rfd::AsyncFileDialog::new()
        .set_title(prompt)
        .add_filter(
            prompt,
            &[
                "png", "jpg", "jpeg", "webp", "gif", "svg", "bmp", "tif", "tiff", "heic", "heif",
                "avif", "ico",
            ],
        )
        .pick_files()
        .await;
    Ok(files.map(|files| {
        files
            .into_iter()
            .map(|file| file.path().to_path_buf())
            .collect()
    }))
}
