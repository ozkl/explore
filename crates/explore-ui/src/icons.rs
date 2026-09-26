//! Turns platform icons into egui textures, loading lazily and a few per frame.
//!
//! Two loading strategies, chosen once at construction from
//! `Platform::icons_may_load_in_background`: on macOS, `icon`/`thumbnail` must run on
//! the UI thread (AppKit), so loads are throttled to a few per frame right there; on
//! Windows/Linux they're safe from any thread, so a [`BackgroundLoader`] does the actual
//! work off the UI thread entirely and the cache just polls for finished results each
//! frame. Either way the public API (`get`) looks the same to callers.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use eframe::egui::{self, ColorImage, Context, TextureHandle, TextureId, TextureOptions};
use explore_core::entry::FileEntry;
use explore_platform::{IconImage, IconSpec, Platform};

use crate::Repaint;
use crate::background_load::BackgroundLoader;

/// Rasterizing an icon costs about a millisecond on macOS (Windows/Linux load in the
/// background instead, so this throttle doesn't apply there); spread a cold folder over
/// a few frames rather than stalling one.
const MAX_LOADS_PER_FRAME: usize = 6;
const MAX_THUMBS_PER_FRAME: usize = 2;

/// A cache entry that hasn't resolved yet vs. one that has (successfully or not).
enum Slot<T> {
    Pending,
    Ready(Option<T>),
}

impl<T> Slot<T> {
    fn ready(&self) -> Option<Option<&T>> {
        match self {
            Slot::Pending => None,
            Slot::Ready(v) => Some(v.as_ref()),
        }
    }
}

fn to_texture(ctx: &Context, name: String, img: IconImage) -> TextureHandle {
    let image =
        ColorImage::from_rgba_premultiplied([img.width as usize, img.height as usize], &img.rgba);
    ctx.load_texture(name, image, TextureOptions::LINEAR)
}

pub struct IconCache {
    platform: Arc<dyn Platform>,
    textures: HashMap<(IconSpec, u32), Slot<TextureHandle>>,
    loads_left: usize,
    background: Option<BackgroundLoader<(IconSpec, u32), Option<IconImage>>>,
}

impl IconCache {
    pub fn new(platform: Arc<dyn Platform>, repaint: Repaint) -> Self {
        let background = platform.icons_may_load_in_background().then(|| {
            let platform = platform.clone();
            BackgroundLoader::new(repaint, move |(spec, px): &(IconSpec, u32)| {
                platform.icon(spec, *px)
            })
        });
        Self {
            platform,
            textures: HashMap::new(),
            loads_left: MAX_LOADS_PER_FRAME,
            background,
        }
    }

    pub fn begin_frame(&mut self, ctx: &Context) {
        self.loads_left = MAX_LOADS_PER_FRAME;
        if let Some(background) = &self.background {
            for ((spec, px), image) in background.poll() {
                let handle = image.map(|img| to_texture(ctx, format!("icon-{spec:?}-{px}"), img));
                self.textures.insert((spec, px), Slot::Ready(handle));
            }
        }
    }

    /// The texture for `spec` drawn `points` wide, or `None` if it isn't ready (yet).
    pub fn get(&mut self, ctx: &Context, spec: &IconSpec, points: f32) -> Option<TextureId> {
        let px = (points * ctx.pixels_per_point()).ceil() as u32;
        let key = (spec.clone(), px);
        if let Some(slot) = self.textures.get(&key) {
            return match slot.ready() {
                Some(handle) => handle.map(TextureHandle::id),
                None => {
                    ctx.request_repaint(); // still pending
                    None
                }
            };
        }

        if let Some(background) = &self.background {
            self.textures.insert(key.clone(), Slot::Pending);
            background.request(key);
            ctx.request_repaint();
            return None;
        }

        // macOS: load right here, throttled to a few per frame.
        if self.loads_left == 0 {
            ctx.request_repaint();
            return None;
        }
        self.loads_left -= 1;
        let handle = self
            .platform
            .icon(spec, px)
            .map(|img| to_texture(ctx, format!("icon-{spec:?}-{px}"), img));
        let id = handle.as_ref().map(TextureHandle::id);
        self.textures.insert(key, Slot::Ready(handle));
        id
    }
}

/// Which icon a listing entry gets. Apps, packages and links keep their own; everything
/// else shares the icon of its type — except `.exe`, which (unlike, say, `.txt`) has no
/// single icon of its own: each executable embeds its own, so it needs its own lookup
/// the same as a package does. Harmless to check unconditionally: elsewhere this
/// extension is rare, and platforms that don't special-case a real path (Linux, for now)
/// just return `None` for it exactly as they would for `IconSpec::Extension`.
pub fn spec_for(entry: &FileEntry) -> IconSpec {
    if entry.is_package || entry.is_symlink {
        IconSpec::Path(entry.path.clone())
    } else if entry.is_folder() {
        IconSpec::Folder
    } else if entry.extension().as_deref() == Some("exe") {
        IconSpec::Path(entry.path.clone())
    } else {
        entry
            .extension()
            .map_or(IconSpec::File, IconSpec::Extension)
    }
}

/// Draw `id` at `size` points, or reserve the space when it isn't loaded yet.
pub fn draw(ui: &mut egui::Ui, id: Option<TextureId>, size: f32) {
    let size = egui::vec2(size, size);
    match id {
        Some(id) => {
            ui.add(egui::Image::new(egui::load::SizedTexture::new(id, size)));
        }
        None => {
            ui.allocate_space(size);
        }
    }
}

/// A thumbnail's cache key: its path, the requested size, and its modification time (so
/// an edited image refreshes instead of keeping a stale thumbnail).
type ThumbKey = (PathBuf, u32, Option<SystemTime>);

/// Picture thumbnails for the icon view. On macOS, loaded a couple per frame (decoding
/// an image is far slower than fetching a file-type icon there); on Windows/Linux, in
/// the background like `IconCache` — see the module doc.
pub struct ThumbCache {
    platform: Arc<dyn Platform>,
    textures: HashMap<ThumbKey, Slot<TextureHandle>>,
    loads_left: usize,
    background: Option<BackgroundLoader<ThumbKey, Option<IconImage>>>,
}

impl ThumbCache {
    pub fn new(platform: Arc<dyn Platform>, repaint: Repaint) -> Self {
        let background = platform.icons_may_load_in_background().then(|| {
            let platform = platform.clone();
            BackgroundLoader::new(repaint, move |(path, px, _modified): &ThumbKey| {
                platform.thumbnail(path, *px)
            })
        });
        Self {
            platform,
            textures: HashMap::new(),
            loads_left: MAX_THUMBS_PER_FRAME,
            background,
        }
    }

    pub fn begin_frame(&mut self, ctx: &Context) {
        self.loads_left = MAX_THUMBS_PER_FRAME;
        if let Some(background) = &self.background {
            for (key, image) in background.poll() {
                let handle =
                    image.map(|img| to_texture(ctx, format!("thumb-{}", key.0.display()), img));
                self.textures.insert(key, Slot::Ready(handle));
            }
        }
    }

    /// The thumbnail of an image entry, or `None` if it isn't ready or can't be made.
    pub fn get(
        &mut self,
        ctx: &Context,
        entry: &FileEntry,
        points: f32,
    ) -> Option<(TextureId, egui::Vec2)> {
        if !entry.is_image() {
            return None;
        }
        let px = (points * ctx.pixels_per_point()).ceil() as u32;
        let key = (entry.path.clone(), px, entry.modified);
        let as_result = |t: &TextureHandle| (t.id(), t.size_vec2() / ctx.pixels_per_point());
        if let Some(slot) = self.textures.get(&key) {
            return match slot.ready() {
                Some(handle) => handle.map(as_result),
                None => {
                    ctx.request_repaint();
                    None
                }
            };
        }

        if let Some(background) = &self.background {
            self.textures.insert(key.clone(), Slot::Pending);
            background.request(key);
            ctx.request_repaint();
            return None;
        }

        // macOS: load right here, throttled to a couple per frame.
        if self.loads_left == 0 {
            ctx.request_repaint();
            return None;
        }
        self.loads_left -= 1;
        let handle = self
            .platform
            .thumbnail(&entry.path, px)
            .map(|img| to_texture(ctx, format!("thumb-{}", entry.path.display()), img));
        let result = handle.as_ref().map(as_result);
        self.textures.insert(key, Slot::Ready(handle));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use explore_core::entry::EntryKind;

    fn file(name: &str) -> FileEntry {
        FileEntry {
            name: name.into(),
            path: PathBuf::from(name),
            kind: EntryKind::File,
            is_symlink: false,
            is_package: false,
            hidden: false,
            size: 0,
            modified: None,
        }
    }

    #[test]
    fn an_exe_gets_its_own_icon_not_a_shared_generic_one() {
        assert_eq!(
            spec_for(&file("app.exe")),
            IconSpec::Path(PathBuf::from("app.exe"))
        );
    }

    #[test]
    fn other_extensions_still_share_one_icon_per_type() {
        assert_eq!(
            spec_for(&file("notes.txt")),
            IconSpec::Extension("txt".into())
        );
    }

    /// When the platform allows background loading (Windows/Linux; macOS never does),
    /// `get` must not block waiting for the platform call: it reports "not ready" on the
    /// first ask, then resolves once the background thread's result is polled in — all
    /// without ever running `Platform::icon` on this (the calling) thread.
    #[test]
    fn an_icon_loads_in_the_background_instead_of_blocking_get() {
        use crate::testing::FakePlatform;
        use std::time::{Duration, Instant};

        let platform = Arc::new(FakePlatform::default());
        *platform.icons_may_load_in_background.lock().unwrap() = true;
        *platform.icon_image.lock().unwrap() = Some(IconImage {
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255],
        });

        let ctx = egui::Context::default();
        let repaint: Repaint = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        let mut cache = IconCache::new(platform, repaint);
        let spec = IconSpec::Folder;

        assert!(
            cache.get(&ctx, &spec, 16.0).is_none(),
            "not ready on the very first ask"
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cache.begin_frame(&ctx);
            if cache.get(&ctx, &spec, 16.0).is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "icon never became ready");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
