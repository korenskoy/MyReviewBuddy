use std::{
    cell::OnceCell,
    collections::{hash_map::Entry, HashMap},
    io::Cursor,
    rc::Rc,
    sync::{Arc, OnceLock},
};

use gpui::{
    div, img, prelude::*, px, AnyElement, App, Entity, FontWeight, ObjectFit, RenderImage,
    RenderOnce, SharedString, StyledImage, Task, Window,
};
use image::{DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, Limits};
use review_buddy_core::{
    github::{
        client::GitHubAPI,
        markdown_media::{ImageTarget, MarkdownImageScope, MAX_IMAGE_BYTES},
    },
    PRDetail,
};

use super::{controls::{button, ButtonKind, Palette}, i18n::t};

const MAX_IMAGES: usize = 64;
const MAX_AVATARS: usize = 256;
const MAX_SOURCE_DIMENSION: u32 = 8192;
const MAX_SOURCE_PIXELS: u64 = 12 * 1024 * 1024;
const MAX_RENDER_DIMENSION: u32 = 512;

/// Keep one per displayed PR revision and GitHub client. Clones reuse the same memory-only cache.
#[derive(Clone)]
pub(crate) struct MarkdownMedia {
    scope: MarkdownImageScope,
    github: Arc<dyn GitHubAPI>,
    cache: Rc<OnceCell<Entity<Cache>>>,
    avatars: Rc<OnceCell<Entity<Cache>>>,
}

impl MarkdownMedia {
    pub(crate) fn new(detail: &PRDetail, github: Arc<dyn GitHubAPI>) -> Self {
        Self {
            scope: MarkdownImageScope::new(detail),
            github,
            cache: Rc::default(),
            avatars: Rc::default(),
        }
    }

    pub(crate) fn image(&self, src: &str, alt: &str, width: Option<u32>, link: Option<String>) -> AnyElement {
        MarkdownImage {
            media: self.clone(),
            target: self.scope.resolve(src),
            alt: alt.chars().take(160).collect::<String>().into(),
            width: width
                .filter(|width| *width > 0)
                .map(|width| width.min(MAX_RENDER_DIMENSION)),
            link: link.filter(|url| url.starts_with("https://") || url.starts_with("http://")),
        }
        .into_any_element()
    }

    fn cache(&self, cx: &mut App) -> &Entity<Cache> {
        Self::cache_at(&self.cache, cx)
    }

    fn cache_at<'a>(slot: &'a OnceCell<Entity<Cache>>, cx: &mut App) -> &'a Entity<Cache> {
        slot.get_or_init(|| {
            let cache = cx.new(|_| Cache::default());
            cx.observe_release(&cache, |cache, cx| {
                for image in cache.images.drain().filter_map(|(_, item)| item?.ok()) {
                    cx.drop_image(image, None);
                }
            })
            .detach();
            cache
        })
    }
}

pub(super) fn avatar(
    media: Option<&MarkdownMedia>,
    id: &str,
    author: &str,
    src: Option<&str>,
    palette: Palette,
) -> AnyElement {
    let image = if std::env::var_os("REVIEW_BUDDY_NO_AVATARS").is_some() {
        None
    } else {
        media.zip(src.and_then(ImageTarget::avatar))
            .map(|(media, target)| (media.clone(), target))
    };
    Avatar {
        id: id.to_owned().into(),
        initial: author
            .chars()
            .find(|c| c.is_alphanumeric())
            .unwrap_or('?')
            .to_uppercase()
            .collect::<String>()
            .into(),
        image,
        palette,
    }
    .into_any_element()
}

#[derive(gpui::IntoElement)]
struct Avatar {
    id: SharedString,
    initial: SharedString,
    image: Option<(MarkdownMedia, ImageTarget)>,
    palette: Palette,
}

impl RenderOnce for Avatar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let size = px(20.);
        let image = self.image.and_then(|(media, target)| {
            let cache = MarkdownMedia::cache_at(&media.avatars, cx).clone();
            cache
                .update(cx, |cache, cx| cache.load(target, &media.github, MAX_AVATARS, window, cx))
                .and_then(Result::ok)
        });
        div()
            .debug_selector(|| format!("avatar-{}", self.id))
            .flex_none()
            .size(size)
            .rounded_full()
            .bg(self.palette.panel)
            .flex()
            .items_center()
            .justify_center()
            .child(if let Some(image) = image {
                img(image)
                    .debug_selector(|| format!("avatar-image-{}", self.id))
                    .size(size)
                    .object_fit(ObjectFit::Cover)
                    .rounded_full()
                    .into_any_element()
            } else {
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.palette.muted)
                    .child(self.initial)
                    .into_any_element()
            })
    }
}

#[derive(gpui::IntoElement)]
struct MarkdownImage {
    media: MarkdownMedia,
    target: Option<ImageTarget>,
    alt: SharedString,
    width: Option<u32>,
    link: Option<String>,
}

impl RenderOnce for MarkdownImage {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = match self.target {
            Some(target) => {
                let cache = self.media.cache(cx).clone();
                cache.update(cx, |cache, cx| {
                    cache.load(target, &self.media.github, MAX_IMAGES, window, cx)
                })
            }
            None => Some(Err(())),
        };
        let width = self.width.map(|width| px(width as f32));
        let p = Palette::for_window(window);
        if let Some(Ok(image)) = state {
            let image = img(image).max_w_full();
            let image = image
                .when_some(width, |image, width| image.w(width))
                .debug_selector(|| format!("markdown-loaded-{}", self.alt));
            if let Some(url) = self.link {
                return div().id("markdown-image-link")
                    .max_w_full().tab_index(0).cursor_pointer()
                    .focus(|view| view.border_1().border_color(p.accent))
                    .child(image).on_click(move |_, _, cx| cx.open_url(&url)).into_any_element();
            }
            return image.into_any_element();
        }
        if let (Some(Err(())), Some(url)) = (state.as_ref(), self.link) {
            let label = if self.alt.is_empty() {
                t("Open linked image ↗", "Открыть ссылку изображения ↗").into()
            } else {
                self.alt
            };
            return button("markdown-image-link-fallback", label, ButtonKind::Normal, p)
                .debug_selector(|| "markdown-image-link-fallback".into())
                .max_w_full()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_sm()
                .on_click(move |_, _, cx| cx.open_url(&url))
                .into_any_element();
        }
        let label = if state.is_none() {
            t("Loading image…", "Загрузка изображения…")
        } else {
            t("Image unavailable", "Изображение недоступно")
        };
        let text = if self.alt.is_empty() {
            label.into()
        } else {
            format!("{label} · {}", self.alt)
        };
        let placeholder = div()
            .max_w_full()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_sm()
            .text_color(p.muted)
            .child(text);
        if let Some(width) = width {
            placeholder.w(width)
        } else {
            placeholder
        }
        .into_any_element()
    }
}

type LoadState = Option<Result<Arc<RenderImage>, ()>>;

#[derive(Default)]
struct Cache {
    images: HashMap<ImageTarget, LoadState>,
    tasks: Vec<Task<()>>,
}

impl Cache {
    fn load(
        &mut self,
        target: ImageTarget,
        github: &Arc<dyn GitHubAPI>,
        limit: usize,
        window: &mut Window,
        cx: &mut gpui::Context<Self>,
    ) -> LoadState {
        let full = self.images.len() >= limit;
        match self.images.entry(target.clone()) {
            Entry::Occupied(entry) => return entry.get().clone(),
            // Keep a stable set so documents with many images cannot cause repeated refetches.
            Entry::Vacant(_) if full => return Some(Err(())),
            Entry::Vacant(entry) => entry.insert(None),
        };

        let cache = cx.weak_entity();
        let github = github.clone();
        let source = target.clone();
        self.tasks.push(window.spawn(cx, async move |cx| {
            let permit = DownloadPermit::acquire().await;
            let result = cx
                .background_executor()
                .spawn(async move {
                    let _permit = permit;
                    let bytes = source.read(&*github).ok_or(())?;
                    decode_image(&bytes).ok_or(())
                })
                .await;
            let _ = cx.update(|window, app| {
                if cache
                    .update(app, |cache, _| cache.images.insert(target, Some(result)))
                    .is_ok()
                {
                    window.refresh();
                }
            });
        }));
        None
    }
}

/// Limit blocking fetches and decode allocations even when switching PRs.
struct DownloadPermit(&'static async_channel::Sender<()>);

impl DownloadPermit {
    async fn acquire() -> Self {
        static PERMITS: OnceLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
            OnceLock::new();
        let (send, receive) = PERMITS.get_or_init(|| {
            let (send, receive) = async_channel::bounded(3);
            for _ in 0..3 {
                send.try_send(())
                    .expect("initialize image download permits");
            }
            (send, receive)
        });
        receive
            .recv()
            .await
            .expect("image download permits stay open");
        Self(send)
    }
}

impl Drop for DownloadPermit {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

fn decode_image(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    // Screenshots are raster images. Do not execute or render SVG, HTML or animations.
    if !matches!(
        reader.format(),
        Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)
    ) {
        return None;
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_DIMENSION);
    limits.max_image_height = Some(MAX_SOURCE_DIMENSION);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS {
        return None;
    }
    let image = DynamicImage::from_decoder(decoder).ok()?;
    let mut image = if width.max(height) > MAX_RENDER_DIMENSION {
        image.thumbnail(MAX_RENDER_DIMENSION, MAX_RENDER_DIMENSION)
    } else {
        image
    }
    .into_rgba8();
    for pixel in image.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([Frame::new(image)])))
}

#[cfg(test)]
mod tests;
