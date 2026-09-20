//! System file icons, rasterized to RGBA for the UI's texture cache.

use explore_platform::{IconImage, IconSpec};
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage,
    NSWorkspace,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

pub(crate) fn icon(spec: &IconSpec, px: u32) -> Option<IconImage> {
    MainThreadMarker::new()?;
    let workspace = NSWorkspace::sharedWorkspace();
    // `iconForFileType` is deprecated in favour of a UTType-based call that needs another
    // framework binding; it still accepts both UTIs and bare extensions.
    #[allow(deprecated)]
    let by_type = |t: &str| workspace.iconForFileType(&NSString::from_str(t));
    let image = match spec {
        IconSpec::Path(p) => workspace.iconForFile(&NSString::from_str(&p.to_string_lossy())),
        IconSpec::Folder => by_type("public.folder"),
        IconSpec::Extension(ext) => by_type(ext),
        IconSpec::File => by_type("public.data"),
    };

    rasterize(&image, px, px)
}

/// Draw `image` into a fresh `width` x `height` RGBA bitmap.
pub(crate) fn rasterize(image: &NSImage, width: u32, height: u32) -> Option<IconImage> {
    // SAFETY: null planes ask AppKit to allocate the pixel buffer; the remaining
    // arguments describe a plain 8-bit RGBA layout.
    let rep: Retained<NSBitmapImageRep> = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            width as isize,
            height as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }?;

    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    let dest = NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(width as f64, height as f64),
    );
    image.drawInRect_fromRect_operation_fraction(
        dest,
        NSRect::ZERO,
        NSCompositingOperation::SourceOver,
        1.0,
    );
    context.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();

    let data = rep.bitmapData();
    if data.is_null() {
        return None;
    }
    let stride = rep.bytesPerRow() as usize;
    let row_bytes = width as usize * 4;
    let mut rgba = Vec::with_capacity(row_bytes * height as usize);
    for y in 0..height as usize {
        // SAFETY: `data` points at `bytesPerRow * pixelsHigh` bytes owned by `rep`.
        rgba.extend_from_slice(unsafe {
            std::slice::from_raw_parts(data.add(y * stride), row_bytes)
        });
    }
    Some(IconImage {
        width,
        height,
        rgba,
    })
}

/// The image at `path` scaled to fit inside `px` x `px` (never enlarged). `None` if the
/// file isn't an image AppKit can read.
pub(crate) fn thumbnail(path: &std::path::Path, px: u32) -> Option<IconImage> {
    MainThreadMarker::new()?;
    let image = NSImage::initWithContentsOfFile(
        NSImage::alloc(),
        &NSString::from_str(&path.to_string_lossy()),
    )?;
    let size = image.size();
    if size.width < 1.0 || size.height < 1.0 {
        return None;
    }
    let scale = (px as f64 / size.width)
        .min(px as f64 / size.height)
        .min(1.0);
    let width = ((size.width * scale).round() as u32).max(1);
    let height = ((size.height * scale).round() as u32).max(1);
    rasterize(&image, width, height)
}
