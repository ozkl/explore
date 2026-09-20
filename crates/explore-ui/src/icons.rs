//! Turns platform icons into egui textures, loading lazily and a few per frame.

use std::collections::HashMap;
use std::sync::Arc;

use eframe::egui::{self, ColorImage, Context, TextureHandle, TextureId, TextureOptions};
use explore_core::entry::FileEntry;
use explore_platform::{IconSpec, Platform};

/// Rasterizing an icon costs about a millisecond; spread a cold folder over a few frames.
const MAX_LOADS_PER_FRAME: usize = 6;

pub struct IconCache {
    platform: Arc<dyn Platform>,
    /// `None` records a failed load so we don't retry every frame.
    textures: HashMap<(IconSpec, u32), Option<TextureHandle>>,
    loads_left: usize,
}

impl IconCache {
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        Self {
            platform,
            textures: HashMap::new(),
            loads_left: MAX_LOADS_PER_FRAME,
        }
    }

    pub fn begin_frame(&mut self) {
        self.loads_left = MAX_LOADS_PER_FRAME;
    }

    /// The texture for `spec` drawn `points` wide, or `None` if it isn't ready (yet).
    pub fn get(&mut self, ctx: &Context, spec: &IconSpec, points: f32) -> Option<TextureId> {
        let px = (points * ctx.pixels_per_point()).ceil() as u32;
        let key = (spec.clone(), px);
        if let Some(cached) = self.textures.get(&key) {
            return cached.as_ref().map(TextureHandle::id);
        }
        if self.loads_left == 0 {
            ctx.request_repaint();
            return None;
        }
        self.loads_left -= 1;
        let handle = self.platform.icon(spec, px).map(|img| {
            let image = ColorImage::from_rgba_premultiplied(
                [img.width as usize, img.height as usize],
                &img.rgba,
            );
            ctx.load_texture(format!("icon-{spec:?}-{px}"), image, TextureOptions::LINEAR)
        });
        let id = handle.as_ref().map(TextureHandle::id);
        self.textures.insert(key, handle);
        id
    }
}

/// Which icon a listing entry gets. Apps, packages and links keep their own; everything
/// else shares the icon of its type.
pub fn spec_for(entry: &FileEntry) -> IconSpec {
    if entry.is_package || entry.is_symlink {
        IconSpec::Path(entry.path.clone())
    } else if entry.is_folder() {
        IconSpec::Folder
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

/// Picture thumbnails for the icon view, loaded a couple per frame (decoding an image is
/// far slower than fetching a file-type icon).
pub struct ThumbCache {
    platform: Arc<dyn Platform>,
    /// `None` records a failed load. Keyed by modification time so an edited image refreshes.
    textures:
        HashMap<(std::path::PathBuf, u32, Option<std::time::SystemTime>), Option<TextureHandle>>,
    loads_left: usize,
}

const MAX_THUMBS_PER_FRAME: usize = 2;

impl ThumbCache {
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        Self {
            platform,
            textures: HashMap::new(),
            loads_left: MAX_THUMBS_PER_FRAME,
        }
    }

    pub fn begin_frame(&mut self) {
        self.loads_left = MAX_THUMBS_PER_FRAME;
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
        if let Some(cached) = self.textures.get(&key) {
            return cached
                .as_ref()
                .map(|t| (t.id(), t.size_vec2() / ctx.pixels_per_point()));
        }
        if self.loads_left == 0 {
            ctx.request_repaint();
            return None;
        }
        self.loads_left -= 1;
        let handle = self.platform.thumbnail(&entry.path, px).map(|img| {
            let image = ColorImage::from_rgba_premultiplied(
                [img.width as usize, img.height as usize],
                &img.rgba,
            );
            ctx.load_texture(
                format!("thumb-{}", entry.path.display()),
                image,
                TextureOptions::LINEAR,
            )
        });
        let result = handle
            .as_ref()
            .map(|t| (t.id(), t.size_vec2() / ctx.pixels_per_point()));
        self.textures.insert(key, handle);
        result
    }
}
