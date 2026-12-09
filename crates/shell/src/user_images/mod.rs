//! View-scoped user images. Never enter GPUI's process-lifetime asset map.
//!
//! Element state holds a lease; the last lease releases encoded bytes, decoded
//! frames and every GPU atlas tile through App::drop_image. Only painted images
//! decode, at their laid-out physical size. The cache is shared by all windows.
mod decode;
mod policy;

use futures::AsyncReadExt as _;
use gpui::{
    prelude::*, App, Bounds, Context, Element, ElementId, Entity, Global, GlobalElementId,
    ImageCacheError, ImageSource, Img, InspectorElementId, Interactivity, LayoutId, Pixels,
    RenderImage, Resource, SharedString, StatefulInteractiveElement, StyleRefinement, StyledImage,
    Task, Window,
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    rc::Rc,
    sync::Arc,
};

#[derive(Clone)]
struct Owner(Entity<Cache>);
impl Global for Owner {}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    source: u64,
    size: (u32, u32),
    turns: u8,
}
struct Cached {
    image: Arc<RenderImage>,
    bytes: u64,
    used: u64,
}
const ENCODED_CACHE_LIMIT: usize = 32 * 1024 * 1024;
const ENCODED_INPUT_LIMIT: usize = 512 * 1024 * 1024;

#[derive(Clone)]
enum EncodedSource {
    /// A server-relative path, read through the host transport.
    Backend(String),
    Resource(Resource),
    Image(Arc<gpui::Image>),
    Unsupported,
}

#[derive(Clone)]
enum EncodedBytes {
    Buffer(Arc<Vec<u8>>),
    Image(Arc<gpui::Image>),
}

impl AsRef<[u8]> for EncodedBytes {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Buffer(bytes) => bytes.as_slice(),
            Self::Image(image) => &image.bytes,
        }
    }
}

fn cache_encoded(bytes: EncodedBytes) -> Option<EncodedBytes> {
    (bytes.as_ref().len() <= ENCODED_CACHE_LIMIT).then_some(bytes)
}

async fn read_encoded(
    source: EncodedSource,
    client: Arc<dyn gpui_http_client::HttpClient>,
    assets: Arc<dyn gpui::AssetSource>,
) -> anyhow::Result<EncodedBytes> {
    let bytes = match source {
        EncodedSource::Backend(_) => {
            anyhow::bail!("backend images are read through the host transport")
        }
        EncodedSource::Image(image) => EncodedBytes::Image(image),
        EncodedSource::Resource(resource) => {
            let bytes = match resource {
                Resource::Path(path) => {
                    anyhow::ensure!(
                        std::fs::metadata(&path)?.len() <= ENCODED_INPUT_LIMIT as u64,
                        "encoded image exceeds 512 MiB"
                    );
                    std::fs::read(path)?
                }
                Resource::Uri(uri) => {
                    if uri
                        .as_ref()
                        .get(..5)
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
                    {
                        let (header, body) = uri
                            .as_ref()
                            .split_once(',')
                            .ok_or_else(|| anyhow::anyhow!("invalid data image"))?;
                        if header.ends_with(";base64") {
                            use base64::Engine as _;
                            base64::engine::general_purpose::STANDARD.decode(body)?
                        } else {
                            percent_encoding::percent_decode_str(body).collect()
                        }
                    } else {
                        // Keep the installed client's existing exact-origin authorization.
                        let mut response = client.get(uri.as_ref(), ().into(), true).await?;
                        anyhow::ensure!(
                            response.status().is_success(),
                            "image HTTP status {}",
                            response.status()
                        );
                        let mut bytes = Vec::new();
                        response
                            .body_mut()
                            .take((ENCODED_INPUT_LIMIT + 1) as u64)
                            .read_to_end(&mut bytes)
                            .await?;
                        bytes
                    }
                }
                Resource::Embedded(path) => assets
                    .load(&path)?
                    .ok_or_else(|| anyhow::anyhow!("missing image"))?
                    .to_vec(),
            };
            EncodedBytes::Buffer(Arc::new(bytes))
        }
        EncodedSource::Unsupported => anyhow::bail!("user image must be an encoded source"),
    };
    anyhow::ensure!(
        bytes.as_ref().len() <= ENCODED_INPUT_LIMIT,
        "encoded image exceeds 512 MiB"
    );
    Ok(bytes)
}

struct Source {
    leases: usize,
    views: HashSet<gpui::EntityId>,
    input: EncodedSource,
    bytes: Option<EncodedBytes>,
    metadata: Option<Result<decode::Metadata, ImageCacheError>>,
    frame_count: Option<usize>,
    _task: Option<Task<()>>,
}
#[derive(Default)]
struct Cache {
    /// Reads backend images; the first shell installs it.
    transport: Option<Rc<dyn ui_core::host::Transport>>,
    sources: HashMap<u64, Source>,
    images: HashMap<Key, Cached>,
    references: HashMap<Key, usize>,
    clock: u64,
    pending: Option<Key>,
    decode_task: Option<Task<()>>,
}
struct Lease {
    owner: Entity<Cache>,
    source: u64,
    key: Option<Key>,
    presented: bool,
}

fn owner(cx: &mut App) -> Entity<Cache> {
    if !cx.has_global::<Owner>() {
        let cache = cx.new(|_| Cache::default());
        cx.set_global(Owner(cache));
    }
    cx.global::<Owner>().0.clone()
}

/// Makes `transport` the reader of server-relative image paths, unless one is
/// installed already. Every window of a process talks to the same backend.
pub fn install_transport(transport: Rc<dyn ui_core::host::Transport>, cx: &mut App) {
    owner(cx).update(cx, |cache, _| {
        cache.transport.get_or_insert(transport);
    });
}

/// Where a user image comes from: a backend resource, read through the host
/// transport, or a source GPUI describes.
#[derive(Clone)]
enum UserSource {
    Backend(SharedString),
    Gpui(ImageSource),
}

fn encoded_source(source: UserSource) -> EncodedSource {
    match source {
        UserSource::Backend(path) => EncodedSource::Backend(path.to_string()),
        UserSource::Gpui(ImageSource::Resource(resource)) => EncodedSource::Resource(resource),
        UserSource::Gpui(ImageSource::Image(image)) => EncodedSource::Image(image),
        UserSource::Gpui(_) => EncodedSource::Unsupported,
    }
}

fn release_image(image: Arc<RenderImage>, cx: &mut App) {
    // An LRU victim may already have a tile in the scene currently being built.
    // Keep it alive until that frame is submitted and App.windows is restored.
    cx.defer(move |cx| cx.drop_image(image, None));
}

fn source_id(source: &UserSource) -> u64 {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    match source {
        UserSource::Backend(path) => ("backend", path).hash(&mut hash),
        UserSource::Gpui(ImageSource::Resource(resource)) => resource.hash(&mut hash),
        UserSource::Gpui(ImageSource::Image(image)) => image.id().hash(&mut hash),
        UserSource::Gpui(ImageSource::Render(image)) => image.id.hash(&mut hash),
        UserSource::Gpui(ImageSource::Custom(_)) => {
            panic!("custom sources must not bypass the user image owner")
        }
    }
    hash.finish()
}

impl Cache {
    /// The encoded bytes of `input`: backend paths through the host
    /// transport on this thread, everything else off it.
    fn fetch_encoded(
        &self,
        input: EncodedSource,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<EncodedBytes>> {
        match input {
            EncodedSource::Backend(path) => {
                let Some(transport) = self.transport.clone() else {
                    return Task::ready(Err(anyhow::anyhow!(
                        "no host transport reads backend images"
                    )));
                };
                let response = transport.asset(path);
                cx.spawn(async move |_, _| {
                    let response = response.await?;
                    anyhow::ensure!(
                        (200..300).contains(&response.status),
                        "image HTTP status {}",
                        response.status
                    );
                    anyhow::ensure!(
                        response.body.len() <= ENCODED_INPUT_LIMIT,
                        "encoded image exceeds 512 MiB"
                    );
                    Ok(EncodedBytes::Buffer(Arc::new(response.body)))
                })
            }
            input => {
                let client = cx.http_client();
                let assets = cx.asset_source().clone();
                cx.background_executor()
                    .spawn(read_encoded(input, client, assets))
            }
        }
    }

    fn acquire(
        &mut self,
        id: u64,
        source: UserSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(entry) = self.sources.get_mut(&id) {
            entry.leases += 1;
            entry.views.insert(window.current_view());
            return;
        }
        let input = encoded_source(source);
        let fetch = self.fetch_encoded(input.clone(), cx);
        let view = window.current_view();
        let task = cx.spawn(async move |cache, cx| {
            let result = async {
                let bytes = fetch.await?;
                cx.background_executor()
                    .spawn(async move {
                        let metadata = decode::metadata(bytes.as_ref())?;
                        Ok::<_, anyhow::Error>((cache_encoded(bytes), metadata))
                    })
                    .await
            }
            .await;
            let _ = cache.update(cx, |cache, cx| {
                if let Some(entry) = cache.sources.get_mut(&id) {
                    match result {
                        Ok((bytes, metadata)) => {
                            entry.bytes = bytes;
                            entry.metadata = Some(Ok(metadata));
                        }
                        Err(error) => entry.metadata = Some(Err(error.into())),
                    }
                    entry._task = None;
                    for view in entry.views.clone() {
                        gpui::App::notify(cx, view);
                    }
                }
            });
        });
        self.sources.insert(
            id,
            Source {
                input,
                leases: 1,
                views: HashSet::from([view]),
                bytes: None,
                metadata: None,
                frame_count: None,
                _task: Some(task),
            },
        );
    }

    fn change_variant(&mut self, old: Option<Key>, new: Option<Key>, cx: &mut Context<Self>) {
        if let Some(key) = policy::change_reference(&mut self.references, old, new) {
            if let Some(image) = self.images.remove(&key) {
                release_image(image.image, cx);
            }
            if self.pending == Some(key) {
                self.decode_task = None;
                self.pending = None;
            }
        }
    }

    fn release(&mut self, id: u64, key: Option<Key>, cx: &mut Context<Self>) {
        self.change_variant(key, None, cx);
        let Some(source) = self.sources.get_mut(&id) else {
            return;
        };
        source.leases -= 1;
        if source.leases != 0 {
            return;
        }
        self.sources.remove(&id);
        tracing::debug!(
            source = id,
            remaining_sources = self.sources.len(),
            "released user image source"
        );
        let keys = self
            .images
            .keys()
            .filter(|key| key.source == id)
            .copied()
            .collect::<Vec<_>>();
        for key in keys {
            if let Some(image) = self.images.remove(&key) {
                release_image(image.image, cx);
            }
        }
        tracing::debug!(
            remaining_sources = self.sources.len(),
            decoded_bytes = self.images.values().map(|image| image.bytes).sum::<u64>(),
            "released user image pixels and atlas frames"
        );
        if self.pending.is_some_and(|key| key.source == id) {
            // Cancellation drops the future's output; a CPU job already running
            // may finish, but it can never upload a texture or resurrect a source.
            self.decode_task = None;
            self.pending = None;
        }
    }

    fn request(
        &mut self,
        key: Key,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        self.clock += 1;
        if let Some(cached) = self.images.get_mut(&key) {
            cached.used = self.clock;
            return Some(Ok(cached.image.clone()));
        }
        let source = self.sources.get(&key.source)?;
        if let Some(Err(error)) = &source.metadata {
            return Some(Err(error.clone()));
        }
        let bytes = source.bytes.clone();
        let input = source.input.clone();
        if self.pending.is_some() {
            window.request_animation_frame();
            return None;
        }
        let incoming = if source
            .metadata
            .as_ref()
            .and_then(|meta| meta.as_ref().ok())
            .is_some_and(|meta| meta.animated)
        {
            // The first decode discovers animation length. Remember it so that
            // loading another animation does not repeatedly evict this one.
            source
                .frame_count
                .map(|frames| policy::pixel_bytes(key.size, frames))
                .unwrap_or(decode::BUDGET)
        } else {
            policy::pixel_bytes(key.size, 1)
        };
        let entries = self
            .images
            .iter()
            .map(|(key, image)| (*key, image.bytes, image.used))
            .collect::<Vec<_>>();
        let Some(evicted) = policy::eviction_plan(&entries, incoming, decode::BUDGET) else {
            return Some(Err(anyhow::anyhow!(
                "image exceeds the 512 MiB decoded budget"
            )
            .into()));
        };
        for key in evicted {
            if let Some(image) = self.images.remove(&key) {
                release_image(image.image, cx);
                if let Some(source) = self.sources.get(&key.source) {
                    for view in source.views.clone() {
                        gpui::App::notify(cx, view);
                    }
                }
            }
        }
        self.pending = Some(key);
        let fetch = match bytes {
            Some(bytes) => Task::ready(Ok(bytes)),
            None => self.fetch_encoded(input, cx),
        };
        self.decode_task = Some(cx.spawn(async move |cache, cx| {
            let result = async {
                let bytes = fetch.await?;
                cx.background_executor()
                    .spawn(async move { decode::decode(bytes.as_ref(), key.size, key.turns) })
                    .await
            }
            .await;
            let _ = cache.update(cx, |cache, cx| {
                if cache.pending != Some(key) {
                    return;
                }
                cache.pending = None;
                cache.decode_task = None;
                if !cache.sources.contains_key(&key.source) {
                    return;
                }
                match result {
                    Ok(image) => {
                        if let Some(source) = cache.sources.get_mut(&key.source) {
                            source.frame_count = Some(image.frame_count());
                        }
                        let bytes = policy::pixel_bytes(key.size, image.frame_count());
                        let entries = cache
                            .images
                            .iter()
                            .map(|(key, image)| (*key, image.bytes, image.used))
                            .collect::<Vec<_>>();
                        if let Some(evicted) =
                            policy::eviction_plan(&entries, bytes, decode::BUDGET)
                        {
                            for key in evicted {
                                if let Some(image) = cache.images.remove(&key) {
                                    release_image(image.image, cx);
                                    if let Some(source) = cache.sources.get(&key.source) {
                                        for view in source.views.clone() {
                                            gpui::App::notify(cx, view);
                                        }
                                    }
                                }
                            }
                            tracing::debug!(
                                source = key.source,
                                width = key.size.0,
                                height = key.size.1,
                                frames = image.frame_count(),
                                bytes,
                                "decoded user image"
                            );
                            cache.images.insert(
                                key,
                                Cached {
                                    image,
                                    bytes,
                                    used: cache.clock,
                                },
                            );
                        }
                    }
                    Err(error) => {
                        if let Some(source) = cache.sources.get_mut(&key.source) {
                            source.metadata = Some(Err(error.into()));
                        }
                    }
                }
                if let Some(source) = cache.sources.get(&key.source) {
                    for view in source.views.clone() {
                        gpui::App::notify(cx, view);
                    }
                }
            });
        }));
        None
    }
}

/// Drop-in styled image element for encoded user content.
type ImageResult = Option<Result<Arc<RenderImage>, ImageCacheError>>;
pub struct UserImage {
    inner: Img,
    source: UserSource,
    revision: u64,
    id: ElementId,
    turns: u8,
    cover: bool,
    live: bool,
    data: Rc<RefCell<ImageResult>>,
}
pub fn user_img(source: impl Into<ImageSource>) -> UserImage {
    user_image(UserSource::Gpui(source.into()))
}

/// A backend resource (`path_and_query` is server-relative), read through the
/// host transport.
pub fn backend_img(path_and_query: impl Into<SharedString>) -> UserImage {
    user_image(UserSource::Backend(path_and_query.into()))
}

fn user_image(source: UserSource) -> UserImage {
    let id = ElementId::Name(SharedString::from(format!(
        "user-image-{}",
        source_id(&source)
    )));
    let data = Rc::new(RefCell::new(None));
    let callback_data = data.clone();
    UserImage {
        inner: gpui::img(move |_: &mut Window, _: &mut App| callback_data.borrow().clone()),
        source,
        revision: 0,
        id,
        turns: 0,
        cover: false,
        live: false,
        data,
    }
}
impl UserImage {
    pub fn live(mut self) -> Self {
        self.live = true;
        self
    }
    /// A changing local-file signature invalidates metadata and decoded variants.
    pub fn revision(mut self, revision: u64) -> Self {
        self.revision = revision;
        self
    }
    pub fn rotated(mut self, degrees: u16) -> Self {
        self.turns = (degrees / 90 % 4) as u8;
        self
    }
    pub fn object_fit(mut self, fit: gpui::ObjectFit) -> Self {
        self.cover = matches!(fit, gpui::ObjectFit::Cover);
        self.inner = self.inner.object_fit(fit);
        self
    }
}
impl Styled for UserImage {
    fn style(&mut self) -> &mut StyleRefinement {
        self.inner.style()
    }
}
impl InteractiveElement for UserImage {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.inner.interactivity()
    }
}
impl StatefulInteractiveElement for UserImage {}
impl StyledImage for UserImage {
    fn image_style(&mut self) -> &mut gpui::ImageStyle {
        self.inner.image_style()
    }
}

struct PersistentState {
    lease: Entity<Lease>,
    fallback: Option<Entity<Lease>>,
}

pub struct LayoutState {
    inner: <Img as Element>::RequestLayoutState,
    lease: Entity<Lease>,
    metadata: Option<decode::Metadata>,
    fallback: Option<Entity<Lease>>,
    key: Option<Key>,
}
impl Element for UserImage {
    type RequestLayoutState = LayoutState;
    type PrepaintState = <Img as Element>::PrepaintState;
    fn id(&self) -> Option<ElementId> {
        let id = Element::id(&self.inner).unwrap_or_else(|| self.id.clone());
        if self.live {
            Some(id)
        } else {
            // GPUI keeps an animation frame index in element state. A new file
            // generation must not inherit an index from a longer animation.
            Some(ElementId::Name(
                format!("{id:?}-{}-{}", source_id(&self.source), self.revision).into(),
            ))
        }
    }
    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.inner.source_location()
    }
    fn request_layout(
        &mut self,
        global: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, LayoutState) {
        let id = source_id(&self.source).wrapping_add(self.revision);
        let cache = owner(cx);
        let (lease, fallback) = window.with_element_state(
            global.expect("user image has an id"),
            |state: Option<PersistentState>, window| {
                let mut fallback = state.as_ref().and_then(|state| state.fallback.clone());
                let previous = state.map(|state| state.lease);
                if self.live {
                    if let Some(previous) = &previous {
                        if previous.read(cx).presented {
                            fallback = if previous.read(cx).source != id {
                                Some(previous.clone())
                            } else {
                                None
                            };
                        }
                    }
                }
                let lease = previous
                    .filter(|lease| {
                        lease.read(cx).source == id || (self.live && !lease.read(cx).presented)
                    })
                    .unwrap_or_else(|| {
                        cache.update(cx, |cache, cx| {
                            cache.acquire(id, self.source.clone(), window, cx)
                        });
                        cx.new(|cx| {
                            cx.on_release(|lease: &mut Lease, cx| {
                                let owner = lease.owner.clone();
                                let source = lease.source;
                                let key = lease.key;
                                // Defer until the current window has returned to App.windows.
                                cx.defer(move |cx| {
                                    owner.update(cx, |cache, cx| cache.release(source, key, cx))
                                });
                            })
                            .detach();
                            Lease {
                                owner: cache.clone(),
                                source: id,
                                key: None,
                                presented: false,
                            }
                        })
                    });
                (
                    (lease.clone(), fallback.clone()),
                    PersistentState { lease, fallback },
                )
            },
        );
        let id = lease.read(cx).source;
        let metadata = cache
            .read(cx)
            .sources
            .get(&id)
            .and_then(|source| source.metadata.as_ref())
            .and_then(|result| result.as_ref().ok())
            .copied();
        *self.data.borrow_mut() = lease
            .read(cx)
            .key
            .and_then(|key| {
                cache
                    .read(cx)
                    .images
                    .get(&key)
                    .map(|cached| Ok(cached.image.clone()))
            })
            .or_else(|| {
                cache
                    .read(cx)
                    .sources
                    .get(&id)
                    .and_then(|source| source.metadata.as_ref())
                    .and_then(|result| result.as_ref().err())
                    .map(|error| Err(error.clone()))
            });
        // Lay out at the encoded size, not the downsampled pixel buffer's, and
        // hold it while pixels are pending: a box that changed size when they
        // arrived would release the variant decoded for it before it painted.
        let natural_size = metadata.map(|meta| {
            let (width, height) = if self.turns % 2 == 1 {
                (meta.dimensions.1, meta.dimensions.0)
            } else {
                meta.dimensions
            };
            gpui::size(gpui::px(width as f32), gpui::px(height as f32))
        });
        self.inner.image_style().set_natural_size(natural_size);
        let (layout, inner) = self.inner.request_layout(global, inspector, window, cx);
        *self.data.borrow_mut() = None;
        (
            layout,
            LayoutState {
                inner,
                lease,
                metadata,
                fallback,
                key: None,
            },
        )
    }
    fn prepaint(
        &mut self,
        global: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut LayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if let Some(meta) = state.metadata {
            let size = decode::target(
                meta,
                (bounds.size.width.into(), bounds.size.height.into()),
                window.scale_factor(),
                self.cover,
                self.turns,
            );
            state.key = Some(Key {
                source: state.lease.read(cx).source,
                size,
                turns: self.turns,
            });
        }
        self.inner
            .prepaint(global, inspector, bounds, &mut state.inner, window, cx)
    }
    fn paint(
        &mut self,
        global: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut LayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let visible = bounds.intersects(&window.content_mask().bounds);
        let result = if visible {
            if let Some(key) = state.key {
                let (cache, previous) = state
                    .lease
                    .update(cx, |lease, _| (lease.owner.clone(), lease.key.replace(key)));
                cache.update(cx, |cache, cx| {
                    cache.change_variant(previous, Some(key), cx);
                    cache.request(key, window, cx)
                })
            } else {
                let lease = state.lease.read(cx);
                lease
                    .owner
                    .read(cx)
                    .sources
                    .get(&lease.source)
                    .and_then(|source| source.metadata.as_ref())
                    .and_then(|result| result.as_ref().err())
                    .map(|error| Err(error.clone()))
            }
        } else {
            None
        };
        if result.is_some() {
            state.lease.update(cx, |lease, _| lease.presented = true);
        }
        let result = result.or_else(|| {
            state.fallback.as_ref().and_then(|lease| {
                let lease = lease.read(cx);
                lease.key.and_then(|key| {
                    lease
                        .owner
                        .read(cx)
                        .images
                        .get(&key)
                        .map(|cached| Ok(cached.image.clone()))
                })
            })
        });
        *self.data.borrow_mut() = result;
        self.inner.paint(
            global,
            inspector,
            bounds,
            &mut state.inner,
            hitbox,
            window,
            cx,
        );
        *self.data.borrow_mut() = None;
    }
}

/// File viewer metadata does not allocate decoded pixels or rotation variants.
/// The pixel size of an encoded image.
pub fn dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    decode::metadata(bytes)
        .map(|meta| meta.dimensions)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod source_tests {
    use super::*;

    #[test]
    fn backend_sources_are_distinct_from_gpui_sources_of_the_same_text() {
        let backend = UserSource::Backend("/rpc/images/id/file".into());
        assert!(matches!(
            encoded_source(backend.clone()),
            EncodedSource::Backend(path) if path == "/rpc/images/id/file"
        ));
        let embedded = UserSource::Gpui(ImageSource::from("/rpc/images/id/file".to_owned()));
        assert!(matches!(
            encoded_source(embedded.clone()),
            EncodedSource::Resource(_)
        ));
        assert_ne!(source_id(&backend), source_id(&embedded));
    }

    #[gpui::test]
    async fn backend_images_are_read_from_the_installed_transport(cx: &mut gpui::TestAppContext) {
        struct Assets;
        impl ui_core::host::Transport for Assets {
            fn request(
                &self,
                _: ui_core::host::Request,
            ) -> ui_core::host::HostFuture<ui_core::host::Response> {
                unreachable!()
            }
            fn subscribe(
                &self,
                _: String,
            ) -> ui_core::host::HostFuture<ui_core::host::HostStream<ui_core::host::FeedFrame>>
            {
                unreachable!()
            }
            fn send(
                &self,
                _: ui_core::host::Handle,
                _: ui_core::host::FeedFrame,
            ) -> ui_core::host::HostFuture<()> {
                unreachable!()
            }
            fn connect(
                &self,
                _: String,
            ) -> ui_core::host::HostFuture<(
                ui_core::host::Handle,
                ui_core::host::HostStream<ui_core::host::FeedFrame>,
            )> {
                unreachable!()
            }
            fn asset(
                &self,
                path_and_query: String,
            ) -> ui_core::host::HostFuture<ui_core::host::Response> {
                let status = if path_and_query == "/rpc/images/a/file" {
                    200
                } else {
                    404
                };
                Box::pin(futures::future::ready(Ok(ui_core::host::Response {
                    status,
                    content_type: Some("image/png".into()),
                    revision: None,
                    body: b"encoded".to_vec(),
                })))
            }
            fn submit_feedback(
                &self,
                _: serde_json::Value,
            ) -> ui_core::host::HostFuture<ui_core::host::Response> {
                unreachable!()
            }
        }
        cx.update(|cx| install_transport(Rc::new(Assets), cx));
        let read = |path: &'static str, cx: &mut gpui::TestAppContext| {
            let cache = cx.update(owner);
            cache.update(cx, |cache, cx| {
                cache.fetch_encoded(EncodedSource::Backend(path.into()), cx)
            })
        };
        let bytes = read("/rpc/images/a/file", cx).await.unwrap();
        assert_eq!(bytes.as_ref(), b"encoded");
        let missing = read("/rpc/images/b/file", cx).await;
        assert!(missing.is_err_and(|error| error.to_string().contains("404")));
    }

    /// Records where the image it wraps was laid out.
    struct LaidOut {
        image: UserImage,
        bounds: Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    }
    impl Element for LaidOut {
        type RequestLayoutState = LayoutState;
        type PrepaintState = <Img as Element>::PrepaintState;
        fn id(&self) -> Option<ElementId> {
            Element::id(&self.image)
        }
        fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
            None
        }
        fn request_layout(
            &mut self,
            global: Option<&GlobalElementId>,
            inspector: Option<&InspectorElementId>,
            window: &mut Window,
            cx: &mut App,
        ) -> (LayoutId, LayoutState) {
            self.image.request_layout(global, inspector, window, cx)
        }
        fn prepaint(
            &mut self,
            global: Option<&GlobalElementId>,
            inspector: Option<&InspectorElementId>,
            bounds: Bounds<Pixels>,
            state: &mut LayoutState,
            window: &mut Window,
            cx: &mut App,
        ) -> Self::PrepaintState {
            self.bounds.set(Some(bounds));
            self.image
                .prepaint(global, inspector, bounds, state, window, cx)
        }
        fn paint(
            &mut self,
            global: Option<&GlobalElementId>,
            inspector: Option<&InspectorElementId>,
            bounds: Bounds<Pixels>,
            state: &mut LayoutState,
            hitbox: &mut Self::PrepaintState,
            window: &mut Window,
            cx: &mut App,
        ) {
            self.image
                .paint(global, inspector, bounds, state, hitbox, window, cx)
        }
    }

    /// What an image's wrapper sits in.
    #[derive(Clone, Copy)]
    enum Container {
        /// A flex column `width` wide that stretches its children.
        FlexColumn { width: f32 },
        /// A block `width` wide.
        Block { width: f32 },
        /// A box as wide as its content, as a popover is.
        ContentSized,
    }

    /// An image styled by `style` in a padded wrapper, and a line of text
    /// after it, inside `container`.
    struct ImageThenText {
        image: Arc<gpui::Image>,
        container: Container,
        style: fn(UserImage) -> UserImage,
        image_bounds: Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
        text_bounds: Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    }
    impl gpui::Render for ImageThenText {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let text_bounds = self.text_bounds.clone();
            let column = match self.container {
                Container::FlexColumn { width } => gpui::div().w(gpui::px(width)).flex().flex_col(),
                Container::Block { width } => gpui::div().w(gpui::px(width)),
                Container::ContentSized => gpui::div(),
            }
            .child(gpui::div().py(gpui::px(3.0)).child(LaidOut {
                image: (self.style)(user_img(self.image.clone())),
                bounds: self.image_bounds.clone(),
            }))
            .child(
                gpui::div().relative().child("text").child(
                    gpui::canvas(
                        move |bounds, _, _| text_bounds.set(Some(bounds)),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                ),
            );
            gpui::div().flex().items_start().child(column)
        }
    }

    /// Where an image of `dimensions` and the text after it are laid out,
    /// once the image's size is known.
    fn image_then_text(
        dimensions: (u32, u32),
        container: Container,
        style: fn(UserImage) -> UserImage,
        cx: &mut gpui::TestAppContext,
    ) -> (Bounds<Pixels>, Bounds<Pixels>) {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(
            dimensions.0,
            dimensions.1,
            image::Rgba([200, 200, 210, 255]),
        )
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        let image_bounds = Rc::new(std::cell::Cell::new(None));
        let text_bounds = Rc::new(std::cell::Cell::new(None));
        let (view, cx) = cx.add_window_view(|_, _| ImageThenText {
            image: Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png)),
            container,
            style,
            image_bounds: image_bounds.clone(),
            text_bounds: text_bounds.clone(),
        });
        cx.simulate_resize(gpui::size(gpui::px(1000.0), gpui::px(1200.0)));
        cx.run_until_parked();
        cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
        cx.run_until_parked();
        (image_bounds.get().unwrap(), text_bounds.get().unwrap())
    }

    /// Layout rounds edges to device pixels.
    fn assert_close(actual: Pixels, expected: f32) {
        assert!(
            (f32::from(actual) - expected).abs() <= 0.5,
            "{actual:?} is not {expected}px"
        );
    }

    /// The box is exactly the picture, and the text starts below it.
    fn assert_laid_out((image, text): (Bounds<Pixels>, Bounds<Pixels>), width: f32, height: f32) {
        assert_close(image.size.width, width);
        assert_close(image.size.height, height);
        // The image's wrapper pads it by 3px below.
        assert_close(text.top(), f32::from(image.bottom()) + 3.0);
    }

    /// Styled as a reply's image is.
    fn reply_image(image: UserImage) -> UserImage {
        image.max_w_full().max_h(gpui::px(480.0))
    }

    #[gpui::test]
    fn an_image_taller_than_its_cap_ends_where_the_text_starts(cx: &mut gpui::TestAppContext) {
        // The reported screenshot: 738px wide, the column makes it 595px
        // tall, so the 480px cap decides.
        let laid_out = image_then_text(
            (1340, 1080),
            Container::FlexColumn { width: 738.0 },
            reply_image,
            cx,
        );
        assert_laid_out(laid_out, 1340.0 * 480.0 / 1080.0, 480.0);
    }

    #[gpui::test]
    fn the_column_width_scales_an_image_down_in_a_narrow_column(cx: &mut gpui::TestAppContext) {
        let laid_out = image_then_text(
            (1340, 1080),
            Container::FlexColumn { width: 300.0 },
            reply_image,
            cx,
        );
        assert_laid_out(laid_out, 300.0, 300.0 * 1080.0 / 1340.0);
    }

    #[gpui::test]
    fn the_column_width_scales_an_image_down_in_a_block(cx: &mut gpui::TestAppContext) {
        let laid_out = image_then_text(
            (1340, 1080),
            Container::Block { width: 300.0 },
            reply_image,
            cx,
        );
        assert_laid_out(laid_out, 300.0, 300.0 * 1080.0 / 1340.0);
    }

    #[gpui::test]
    fn a_content_sized_container_takes_the_scaled_image_width(cx: &mut gpui::TestAppContext) {
        let laid_out = image_then_text(
            (500, 1000),
            Container::ContentSized,
            |image| image.max_w(gpui::px(320.0)).max_h(gpui::px(288.0)),
            cx,
        );
        assert_laid_out(laid_out, 144.0, 288.0);
    }

    #[gpui::test]
    fn an_image_smaller_than_its_bounds_is_not_enlarged(cx: &mut gpui::TestAppContext) {
        let laid_out = image_then_text(
            (200, 100),
            Container::FlexColumn { width: 738.0 },
            reply_image,
            cx,
        );
        assert_laid_out(laid_out, 200.0, 100.0);
    }

    #[test]
    fn large_encoding_can_decode_without_being_retained() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("large-encoding.png");
        image::RgbaImage::from_pixel(2, 3, image::Rgba([255, 0, 0, 255]))
            .save(&path)
            .unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len((ENCODED_CACHE_LIMIT + 1) as u64)
            .unwrap();
        let client = Arc::new(gpui_http_client::BlockedHttpClient::new());
        let bytes = futures::executor::block_on(read_encoded(
            EncodedSource::Resource(path.into()),
            client,
            Arc::new(crate::icons::Icons),
        ))
        .unwrap();
        assert_eq!(decode::metadata(bytes.as_ref()).unwrap().dimensions, (2, 3));
        assert!(cache_encoded(bytes.clone()).is_none());
        let decoded = decode::decode(bytes.as_ref(), (2, 3), 0).unwrap();
        assert_eq!(decoded.as_bytes(0).unwrap().len(), 24);
    }
}
