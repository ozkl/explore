//! System icons and thumbnails, via the shell's own icon cache (`SHGetFileInfoW`) and
//! per-file thumbnail generation (`IShellItemImageFactory`).

use std::path::Path;

use explore_platform::{IconImage, IconSpec};
use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject, FillRect, GetDC, GetDIBits, HBITMAP,
    HDC, ReleaseDC, SelectObject,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
    SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{DI_NORMAL, DestroyIcon, DrawIconEx, HICON};
use windows::core::PCWSTR;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A GDI bitmap read back as straight top-down RGBA, scaled to `px` x `px`. Used for
/// thumbnails, which are always real 32-bit ARGB from `IShellItemImageFactory`.
fn bitmap_to_rgba(hbitmap: HBITMAP, px: u32) -> Option<IconImage> {
    unsafe {
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return None;
        }
        let mut header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biBitCount: 32,
            biPlanes: 1,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        // First call with a null buffer fills in the bitmap's real dimensions.
        let mut probe = BITMAPINFO {
            bmiHeader: header,
            ..Default::default()
        };
        if GetDIBits(hdc, hbitmap, 0, 0, None, &mut probe, DIB_RGB_COLORS) == 0 {
            ReleaseDC(None, hdc);
            return None;
        }
        let width = probe.bmiHeader.biWidth.unsigned_abs();
        let height = probe.bmiHeader.biHeight.unsigned_abs();
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            ReleaseDC(None, hdc);
            return None;
        }
        // Negative height asks for a top-down DIB, so row 0 is the top row.
        header.biWidth = width as i32;
        header.biHeight = -(height as i32);
        let mut info = BITMAPINFO {
            bmiHeader: header,
            ..Default::default()
        };
        let mut buffer = vec![0u8; (width * height * 4) as usize];
        let copied = GetDIBits(
            hdc,
            hbitmap,
            0,
            height,
            Some(buffer.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, hdc);
        if copied == 0 {
            return None;
        }
        for pixel in buffer.chunks_exact_mut(4) {
            pixel.swap(0, 2); // BGRA -> RGBA
        }
        Some(scale_to(width, height, buffer, px))
    }
}

/// Nearest-neighbour resize into a `px` x `px` canvas (never enlarged beyond `px`,
/// letterboxed if the source isn't square).
fn scale_to(width: u32, height: u32, rgba: Vec<u8>, px: u32) -> IconImage {
    if width == px && height == px {
        return IconImage {
            width,
            height,
            rgba,
        };
    }
    let mut out = vec![0u8; (px * px * 4) as usize];
    let scale = (px as f32 / width as f32).min(px as f32 / height as f32);
    let (dst_w, dst_h) = (
        ((width as f32 * scale).round() as u32).max(1).min(px),
        ((height as f32 * scale).round() as u32).max(1).min(px),
    );
    let (off_x, off_y) = ((px - dst_w) / 2, (px - dst_h) / 2);
    for y in 0..dst_h {
        let src_y = (y * height / dst_h).min(height - 1);
        for x in 0..dst_w {
            let src_x = (x * width / dst_w).min(width - 1);
            let src = ((src_y * width + src_x) * 4) as usize;
            let dst = (((y + off_y) * px + (x + off_x)) * 4) as usize;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    IconImage {
        width: px,
        height: px,
        rgba: out,
    }
}

/// Render `hicon` at `px` x `px` composited over a flat `background`, and read the
/// result back as BGRA. `DrawIconEx` does the actual compositing (mask or real alpha,
/// whichever the icon has), so nothing here needs to know which kind it is.
fn draw_icon_on(hicon: HICON, px: i32, background: COLORREF) -> Option<Vec<u8>> {
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bitmap = CreateCompatibleBitmap(screen_dc, px, px);
        ReleaseDC(None, screen_dc);
        if mem_dc.is_invalid() || bitmap.is_invalid() {
            if !bitmap.is_invalid() {
                let _ = DeleteObject(bitmap.into());
            }
            return None;
        }
        let previous = SelectObject(mem_dc, bitmap.into());
        let brush = CreateSolidBrush(background);
        let rect = RECT {
            left: 0,
            top: 0,
            right: px,
            bottom: px,
        };
        FillRect(mem_dc, &rect, brush);
        let _ = DeleteObject(brush.into());
        let drawn = DrawIconEx(mem_dc, 0, 0, hicon, px, px, 0, None, DI_NORMAL);
        let bits = drawn.is_ok().then(|| read_bgra(mem_dc, bitmap, px as u32));
        SelectObject(mem_dc, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(mem_dc);
        bits.flatten()
    }
}

/// Read back an already-rendered `px` x `px`, 32-bit bitmap as top-down BGRA.
fn read_bgra(hdc: HDC, hbitmap: HBITMAP, px: u32) -> Option<Vec<u8>> {
    unsafe {
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: px as i32,
                biHeight: -(px as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buffer = vec![0u8; (px * px * 4) as usize];
        let copied = GetDIBits(
            hdc,
            hbitmap,
            0,
            px,
            Some(buffer.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        if copied == 0 { None } else { Some(buffer) }
    }
}

/// Recover alpha and (already-premultiplied) color from renders of the same icon over
/// black and white: compositing over black gives `a * color` directly — exactly what
/// egui's `from_rgba_premultiplied` wants — and `255 - (on_white - on_black)` per
/// channel, averaged, gives the alpha. Works for both real ARGB icons (the two renders
/// come out identical, so this reports fully opaque) and legacy AND-mask icons (the
/// two backgrounds show through differently wherever the mask says "transparent"),
/// without this code needing to know which kind it's looking at.
fn alpha_from_black_and_white(on_black: &[u8], on_white: &[u8], px: u32) -> Vec<u8> {
    let mut rgba = vec![0u8; (px * px * 4) as usize];
    for (i, (black, white)) in on_black
        .chunks_exact(4)
        .zip(on_white.chunks_exact(4))
        .enumerate()
    {
        let diff = (0..3)
            .map(|c| i32::from(white[c]) - i32::from(black[c]))
            .sum::<i32>()
            / 3;
        let alpha = (255 - diff).clamp(0, 255) as u8;
        let out = &mut rgba[i * 4..i * 4 + 4];
        out[0] = black[2]; // R, from GDI's B, G, R, _ order
        out[1] = black[1]; // G
        out[2] = black[0]; // B
        out[3] = alpha;
    }
    rgba
}

fn icon_from_handle(hicon: HICON, px: u32) -> Option<IconImage> {
    let on_black = draw_icon_on(hicon, px as i32, COLORREF(0x0000_0000))?;
    let on_white = draw_icon_on(hicon, px as i32, COLORREF(0x00FF_FFFF))?;
    Some(IconImage {
        width: px,
        height: px,
        rgba: alpha_from_black_and_white(&on_black, &on_white, px),
    })
}

pub(crate) fn icon(spec: &IconSpec, px: u32) -> Option<IconImage> {
    let (path, attrs) = match spec {
        IconSpec::Path(p) => (p.to_string_lossy().into_owned(), FILE_ATTRIBUTE_NORMAL),
        IconSpec::Folder => ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY),
        IconSpec::Extension(ext) => (format!("file.{ext}"), FILE_ATTRIBUTE_NORMAL),
        IconSpec::File => ("file".to_string(), FILE_ATTRIBUTE_NORMAL),
    };
    let use_attributes = !matches!(spec, IconSpec::Path(_));
    let wide_path = wide(&path);
    let mut info = SHFILEINFOW::default();
    // Some shell icon handlers (cloud-sync overlays, custom extensions) use COM
    // internally; ignoring the result the same way `thumbnail` does, since a thread
    // that's already COM-initialized returns a harmless S_FALSE/RPC_E_CHANGED_MODE.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let flags = SHGFI_ICON
        | SHGFI_LARGEICON
        | if use_attributes {
            SHGFI_USEFILEATTRIBUTES
        } else {
            Default::default()
        };
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide_path.as_ptr()),
            attrs,
            Some(&mut info),
            size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    if ok == 0 || info.hIcon.is_invalid() {
        return None;
    }
    let result = icon_from_handle(info.hIcon, px);
    unsafe {
        let _ = DestroyIcon(info.hIcon);
    }
    result
}

/// The image at `path` fitted inside `px` x `px`, via the shell's own thumbnail
/// generation (works for photos, video frames, PDFs, ... whatever handlers are
/// installed) — or `None` if nothing can produce one.
pub(crate) fn thumbnail(path: &Path, px: u32) -> Option<IconImage> {
    unsafe {
        // Ignoring the result: a thread that's already COM-initialized (apartment or
        // not) returns S_FALSE/RPC_E_CHANGED_MODE here, neither of which is fatal.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let wide_path = wide(&path.to_string_lossy());
        let item: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide_path.as_ptr()), None).ok()?;
        let bitmap = item
            .GetImage(
                SIZE {
                    cx: px as i32,
                    cy: px as i32,
                },
                SIIGBF_RESIZETOFIT,
            )
            .ok()?;
        let result = bitmap_to_rgba(bitmap, px);
        let _ = DeleteObject(bitmap.into());
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_a_square_bitmap_to_itself_is_a_no_op() {
        let rgba = vec![1u8; 4 * 4 * 4];
        let scaled = scale_to(4, 4, rgba.clone(), 4);
        assert_eq!((scaled.width, scaled.height), (4, 4));
        assert_eq!(scaled.rgba, rgba);
    }

    #[test]
    fn scaling_up_letterboxes_into_a_square_canvas() {
        let rgba = vec![255u8; 2 * 2 * 4];
        let scaled = scale_to(2, 2, rgba, 8);
        assert_eq!((scaled.width, scaled.height), (8, 8));
        assert_eq!(scaled.rgba.len(), 8 * 8 * 4);
    }

    #[test]
    fn identical_black_and_white_renders_mean_fully_opaque() {
        // A real ARGB icon composites the same way regardless of background.
        let px = 2;
        let pixel = [10u8, 20, 30, 0]; // BGRA order, as GDI would give it
        let same = pixel.repeat((px * px) as usize);
        let rgba = alpha_from_black_and_white(&same, &same, px);
        for pixel in rgba.chunks_exact(4) {
            assert_eq!(pixel[3], 255, "no difference between backgrounds => opaque");
            assert_eq!(
                &pixel[0..3],
                &[30, 20, 10],
                "premultiplied color carried through"
            );
        }
    }

    #[test]
    fn a_hole_in_a_legacy_mask_shows_the_background_and_reports_transparent() {
        // Where the AND mask says "transparent", both renders just show the flat
        // background: black-on-black is [0,0,0], white-on-white is [255,255,255].
        let on_black = [0u8, 0, 0, 0];
        let on_white = [255u8, 255, 255, 0];
        let rgba = alpha_from_black_and_white(&on_black, &on_white, 1);
        assert_eq!(rgba[3], 0, "the hole must be fully transparent");
    }

    #[test]
    fn a_folder_icon_and_an_unrecognised_extension_never_panic() {
        // No display/shell to actually resolve icons against under cross-compilation
        // testing, but the call itself must not panic.
        let _ = icon(&IconSpec::Folder, 32);
        let _ = icon(&IconSpec::Extension("made-up-extension-xyz".into()), 32);
    }
}
