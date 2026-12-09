//! The system photo picker (the SwiftUI app's `PhotosPicker` in
//! ComposerSheets.swift).
//!
//! # API
//!
//! [`pick_photos`] presents the picker over the GPUI window (images only, up
//! to `limit`, [`PHOTO_LIMIT`] in the composer) and resolves to the photos
//! picked, in the order picked; cancelling resolves to none. Each
//! [`PickedPhoto`] carries its bytes and type: a PNG stays a PNG, anything
//! else (HEIC, JPEG, ...) is re-encoded as JPEG at quality 0.9 for the
//! server, and it is named `photo-<n>.png|jpg` as the SwiftUI app names it.
//! The caller closes its own sheet first, as the SwiftUI composer does.
//!
//! On macOS the development window offers the desktop's open panel for PNG
//! and JPEG files instead.
use gpui::{App, Task, Window};

/// How many photos the composer attaches at once.
pub const PHOTO_LIMIT: usize = 10;
/// JPEG quality of re-encoded photos.
pub const JPEG_QUALITY: f64 = 0.9;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageType {
    Png,
    Jpeg,
}

impl ImageType {
    pub fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
        }
    }

    /// The type the bytes declare (their magic number).
    pub fn of(data: &[u8]) -> Option<Self> {
        if data.starts_with(&[0x89, b'P', b'N', b'G']) {
            Some(Self::Png)
        } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedPhoto {
    pub data: Vec<u8>,
    pub image_type: ImageType,
    /// `photo-1.png`, `photo-2.jpg`, ...
    pub name: String,
    /// The library's identifier of the photo (a fresh UUID where it has none),
    /// so the same photo picked twice is recognized.
    pub identifier: String,
}

/// The photo the server gets for the `index`th picked item: PNG kept,
/// anything else re-encoded as JPEG by `to_jpeg` (the item is dropped when
/// that fails and the bytes are no JPEG either).
pub fn prepared(
    index: usize,
    data: Vec<u8>,
    identifier: Option<String>,
    to_jpeg: impl FnOnce(&[u8]) -> Option<Vec<u8>>,
) -> Option<PickedPhoto> {
    let (data, image_type) = match ImageType::of(&data) {
        Some(ImageType::Png) => (data, ImageType::Png),
        _ => match to_jpeg(&data) {
            Some(jpeg) => (jpeg, ImageType::Jpeg),
            None if ImageType::of(&data) == Some(ImageType::Jpeg) => (data, ImageType::Jpeg),
            None => return None,
        },
    };
    Some(PickedPhoto {
        name: format!("photo-{}.{}", index + 1, image_type.extension()),
        identifier: identifier.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        data,
        image_type,
    })
}

/// Presents the picker; resolves to the photos picked (none when cancelled).
pub fn pick_photos(limit: usize, window: &Window, cx: &mut App) -> Task<Vec<PickedPhoto>> {
    #[cfg(target_os = "ios")]
    {
        uikit::pick(limit, window, cx)
    }
    #[cfg(not(target_os = "ios"))]
    {
        use gpui::AppContext as _;
        let _ = window;
        let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: limit > 1,
            prompt: Some("Add photos".into()),
        });
        cx.background_spawn(async move {
            let Ok(Ok(Some(paths))) = paths.await else {
                return Vec::new();
            };
            paths
                .into_iter()
                .take(limit)
                .filter_map(|path| std::fs::read(path).ok())
                .filter(|data| ImageType::of(data).is_some())
                .enumerate()
                .filter_map(|(index, data)| prepared(index, data, None, |_| None))
                .collect()
        })
    }
}

#[cfg(target_os = "ios")]
mod uikit {
    use super::{prepared, PickedPhoto, JPEG_QUALITY};
    use crate::bridge::native::{main_thread, presenting_controller};
    use block2::RcBlock;
    use futures::channel::oneshot;
    use gpui::{App, Task, Window};
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_foundation::{
        NSArray, NSData, NSError, NSItemProvider, NSObject, NSObjectProtocol, NSString,
    };
    use objc2_photos_ui::{
        PHPickerConfiguration, PHPickerFilter, PHPickerResult, PHPickerViewControllerDelegate,
    };
    use objc2_ui_kit::{UIImage, UIResponder, UIViewController};
    use std::cell::RefCell;
    use std::sync::Mutex;

    type Picked = Vec<(Retained<NSItemProvider>, Option<String>)>;

    objc2::extern_class!(
        /// PhotosUI's picker. The bindings crate declares it for AppKit only;
        /// on iOS it is a `UIViewController`.
        #[unsafe(super(UIViewController, UIResponder, NSObject))]
        #[thread_kind = MainThreadOnly]
        pub(super) struct PHPickerViewController;
    );

    pub(super) struct DelegateState {
        picked: RefCell<Option<oneshot::Sender<Picked>>>,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; the picker calls
        // its delegate on the main thread.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ChroPhotoPickerDelegate"]
        #[ivars = DelegateState]
        pub(super) struct PickerDelegate;

        unsafe impl NSObjectProtocol for PickerDelegate {}

        unsafe impl PHPickerViewControllerDelegate for PickerDelegate {
            #[unsafe(method(picker:didFinishPicking:))]
            fn did_finish(
                &self,
                picker: &PHPickerViewController,
                results: &NSArray<PHPickerResult>,
            ) {
                picker.dismissViewControllerAnimated_completion(true, None);
                let picked = results
                    .iter()
                    .map(|result| unsafe {
                        (
                            result.itemProvider(),
                            result.assetIdentifier().map(|id| id.to_string()),
                        )
                    })
                    .collect();
                if let Some(sender) = self.ivars().picked.borrow_mut().take() {
                    let _ = sender.send(picked);
                }
            }
        }
    );

    impl PickerDelegate {
        fn new(picked: oneshot::Sender<Picked>, mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(DelegateState {
                picked: RefCell::new(Some(picked)),
            });
            unsafe { msg_send![super(this), init] }
        }
    }

    pub(super) fn pick(limit: usize, window: &Window, cx: &mut App) -> Task<Vec<PickedPhoto>> {
        let mtm = main_thread();
        let Some(presenter) = presenting_controller(window) else {
            return Task::ready(Vec::new());
        };
        let configuration = unsafe { PHPickerConfiguration::new() };
        unsafe {
            configuration.setSelectionLimit(limit as isize);
            configuration.setFilter(Some(&PHPickerFilter::imagesFilter()));
        }
        let picker: Retained<PHPickerViewController> = unsafe {
            msg_send![PHPickerViewController::alloc(mtm), initWithConfiguration: &*configuration]
        };
        let (picked, chosen) = oneshot::channel();
        let delegate = PickerDelegate::new(picked, mtm);
        unsafe {
            let delegate: &ProtocolObject<dyn PHPickerViewControllerDelegate> =
                ProtocolObject::from_ref(&*delegate);
            let _: () = msg_send![&picker, setDelegate: delegate];
            presenter.presentViewController_animated_completion(&picker, true, None);
        }
        cx.spawn(async move |_| {
            // The picker holds its delegate weakly.
            let _delegate = delegate;
            let Ok(items) = chosen.await else {
                return Vec::new();
            };
            let mut photos = Vec::new();
            for (index, (provider, identifier)) in items.into_iter().enumerate() {
                let Some(data) = load(&provider).await else {
                    continue;
                };
                photos.extend(prepared(index, data, identifier, to_jpeg));
            }
            photos
        })
    }

    /// The item's image bytes, as the library holds them.
    async fn load(provider: &NSItemProvider) -> Option<Vec<u8>> {
        let (loaded, data) = oneshot::channel::<Option<Vec<u8>>>();
        let loaded = Mutex::new(Some(loaded));
        // Called on a background queue.
        let handler = RcBlock::new(move |data: *mut NSData, _: *mut NSError| {
            let bytes = unsafe { data.as_ref() }.map(|d| d.to_vec());
            if let Some(loaded) = loaded.lock().ok().and_then(|mut l| l.take()) {
                let _ = loaded.send(bytes);
            }
        });
        let _progress = unsafe {
            provider.loadDataRepresentationForTypeIdentifier_completionHandler(
                &NSString::from_str("public.image"),
                &handler,
            )
        };
        data.await.ok().flatten()
    }

    fn to_jpeg(data: &[u8]) -> Option<Vec<u8>> {
        let image = UIImage::imageWithData(&NSData::with_bytes(data))?;
        image
            .jpeg_representation(JPEG_QUALITY)
            .map(|jpeg| jpeg.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 1, 2];
    const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 9];
    const HEIC: &[u8] = &[0, 0, 0, 0x18, b'f', b't', b'y', b'p'];

    #[test]
    fn keeps_a_png_and_names_it() {
        let photo = prepared(0, PNG.to_vec(), Some("A1".into()), |_| {
            panic!("not re-encoded")
        })
        .unwrap();
        assert_eq!(photo.data, PNG);
        assert_eq!(photo.image_type, ImageType::Png);
        assert_eq!(photo.name, "photo-1.png");
        assert_eq!(photo.identifier, "A1");
    }

    #[test]
    fn re_encodes_anything_else_as_jpeg() {
        let photo = prepared(2, HEIC.to_vec(), None, |_| Some(JPEG.to_vec())).unwrap();
        assert_eq!(photo.data, JPEG);
        assert_eq!(photo.image_type, ImageType::Jpeg);
        assert_eq!(photo.name, "photo-3.jpg");
        assert_eq!(photo.image_type.mime(), "image/jpeg");
        assert!(!photo.identifier.is_empty());
    }

    #[test]
    fn keeps_a_jpeg_that_could_not_be_re_encoded_and_drops_what_is_no_image() {
        assert_eq!(
            prepared(0, JPEG.to_vec(), None, |_| None).map(|p| p.image_type),
            Some(ImageType::Jpeg)
        );
        assert_eq!(prepared(0, HEIC.to_vec(), None, |_| None), None);
    }
}
