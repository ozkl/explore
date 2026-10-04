//! Icons drawn by Explore itself, for a platform with no single "give me this file's icon"
//! call (Linux, where real icons mean XDG theme lookup plus SVG rendering). A folder, a
//! sheet of paper, and the same sheet with a coloured band for a few broad kinds of file.
//!
//! Pure drawing with no OS calls beyond "is this path a folder", so it is tested on every
//! platform even though only one uses it.

use crate::{IconImage, IconSpec};

type Rgb = [u8; 3];

/// Samples per pixel along each axis, for smooth edges.
const SUBSAMPLES: u32 = 4;

/// The folder's gold: the app icon's own colours, the back a shade deeper than the front.
const FOLDER_BACK: Rgb = [0xD9, 0xAE, 0x3C];
const FOLDER_FRONT: Rgb = [0xEC, 0xC6, 0x58];
/// A sheet light enough for a dark window and grey enough for a light one.
const PAPER: Rgb = [0xD8, 0xDC, 0xE3];
const PAPER_FOLD: Rgb = [0xA4, 0xAB, 0xB8];

/// The broad kinds of file that get their own colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Folder,
    File,
    Image,
    Audio,
    Video,
    Archive,
    Code,
    Document,
}

impl Kind {
    fn of_extension(ext: &str) -> Self {
        match ext.to_ascii_lowercase().as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "tif" | "tiff" | "ico"
            | "heic" | "avif" => Self::Image,
            "mp3" | "wav" | "flac" | "ogg" | "opus" | "m4a" | "aac" | "wma" => Self::Audio,
            "mp4" | "mkv" | "mov" | "avi" | "webm" | "wmv" | "m4v" | "flv" => Self::Video,
            "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "7z" | "rar" | "deb" | "rpm"
            | "iso" => Self::Archive,
            "rs" | "c" | "h" | "cpp" | "hpp" | "cc" | "py" | "js" | "ts" | "tsx" | "jsx" | "go"
            | "java" | "kt" | "swift" | "rb" | "php" | "cs" | "sh" | "bash" | "zsh" | "lua"
            | "html" | "css" | "json" | "toml" | "yaml" | "yml" | "xml" | "sql" => Self::Code,
            "pdf" | "doc" | "docx" | "odt" | "rtf" | "xls" | "xlsx" | "ods" | "ppt" | "pptx"
            | "odp" | "epub" => Self::Document,
            _ => Self::File,
        }
    }

    fn of(spec: &IconSpec) -> Self {
        match spec {
            IconSpec::Folder => Self::Folder,
            IconSpec::File => Self::File,
            IconSpec::Extension(ext) => Self::of_extension(ext),
            // Follows a symlink, so a link to a folder looks like a folder.
            IconSpec::Path(path) if path.is_dir() => Self::Folder,
            IconSpec::Path(path) => path
                .extension()
                .map_or(Self::File, |e| Self::of_extension(&e.to_string_lossy())),
        }
    }

    /// The colour of the band across the sheet, for kinds that have one.
    fn band(self) -> Option<Rgb> {
        match self {
            Self::Folder | Self::File => None,
            Self::Image => Some([0x3F, 0xA9, 0x6B]),
            Self::Audio => Some([0x8E, 0x5C, 0xD6]),
            Self::Video => Some([0xD9, 0x5B, 0x3D]),
            Self::Archive => Some([0xB0, 0x84, 0x3A]),
            Self::Code => Some([0x3B, 0x82, 0xD6]),
            Self::Document => Some([0xC9, 0x45, 0x55]),
        }
    }
}

/// A rectangle with rounded corners, in unit coordinates (0..1 of the icon).
#[derive(Clone, Copy)]
struct Rounded {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    r: f32,
}

impl Rounded {
    fn contains(self, x: f32, y: f32) -> bool {
        if x < self.x0 || x > self.x1 || y < self.y0 || y > self.y1 {
            return false;
        }
        // Distance to the rectangle shrunk by the radius: within `r` of it is inside.
        let cx = x.clamp(self.x0 + self.r, self.x1 - self.r);
        let cy = y.clamp(self.y0 + self.r, self.y1 - self.r);
        (x - cx).powi(2) + (y - cy).powi(2) <= self.r * self.r
    }
}

const TAB: Rounded = Rounded {
    x0: 0.07,
    y0: 0.15,
    x1: 0.47,
    y1: 0.40,
    r: 0.05,
};
const BACK: Rounded = Rounded {
    x0: 0.05,
    y0: 0.24,
    x1: 0.95,
    y1: 0.86,
    r: 0.07,
};
const FRONT: Rounded = Rounded {
    x0: 0.05,
    y0: 0.34,
    x1: 0.95,
    y1: 0.86,
    r: 0.07,
};

const SHEET: Rounded = Rounded {
    x0: 0.19,
    y0: 0.05,
    x1: 0.81,
    y1: 0.95,
    r: 0.06,
};
/// How far the folded corner reaches along the sheet's top and right edges.
const FOLD: f32 = 0.22;
const BAND_TOP: f32 = 0.60;
const BAND_BOTTOM: f32 = 0.80;

/// The colour at a point of the folder, or `None` outside it.
fn folder_at(x: f32, y: f32) -> Option<Rgb> {
    if FRONT.contains(x, y) {
        Some(FOLDER_FRONT)
    } else if TAB.contains(x, y) || BACK.contains(x, y) {
        Some(FOLDER_BACK)
    } else {
        None
    }
}

/// The colour at a point of the sheet of paper, or `None` outside it.
fn sheet_at(x: f32, y: f32, band: Option<Rgb>) -> Option<Rgb> {
    if !SHEET.contains(x, y) {
        return None;
    }
    // The top-right corner is folded over: cut along the diagonal, with the flap below it.
    let (fx, fy) = (x - (SHEET.x1 - FOLD), y - SHEET.y0);
    if fx >= 0.0 && fy <= FOLD {
        return (fx <= fy).then_some(PAPER_FOLD);
    }
    match band {
        Some(color) if (BAND_TOP..=BAND_BOTTOM).contains(&y) => Some(color),
        _ => Some(PAPER),
    }
}

/// Explore's own icon for `spec`, `px` pixels square.
pub fn icon(spec: &IconSpec, px: u32) -> IconImage {
    let kind = Kind::of(spec);
    let px = px.max(1);
    let samples = (SUBSAMPLES * SUBSAMPLES) as f32;
    let step = 1.0 / (px * SUBSAMPLES) as f32;
    let mut rgba = Vec::with_capacity((px * px * 4) as usize);
    for py in 0..px {
        for px_x in 0..px {
            // Summing only the covered samples' colours gives premultiplied alpha directly.
            let (mut sum, mut covered) = ([0.0f32; 3], 0.0f32);
            for sy in 0..SUBSAMPLES {
                for sx in 0..SUBSAMPLES {
                    let x = ((px_x * SUBSAMPLES + sx) as f32 + 0.5) * step;
                    let y = ((py * SUBSAMPLES + sy) as f32 + 0.5) * step;
                    let color = match kind {
                        Kind::Folder => folder_at(x, y),
                        _ => sheet_at(x, y, kind.band()),
                    };
                    if let Some(c) = color {
                        covered += 1.0;
                        for i in 0..3 {
                            sum[i] += f32::from(c[i]);
                        }
                    }
                }
            }
            rgba.extend(sum.map(|c| (c / samples).round() as u8));
            rgba.push((covered / samples * 255.0).round() as u8);
        }
    }
    IconImage {
        width: px,
        height: px,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(img: &IconImage, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * img.width + x) * 4) as usize;
        img.rgba[i..i + 4].try_into().unwrap()
    }

    fn ext(e: &str) -> IconSpec {
        IconSpec::Extension(e.into())
    }

    #[test]
    fn an_icon_is_the_size_asked_for_and_premultiplied() {
        for px in [1, 16, 32, 37, 128] {
            for spec in [IconSpec::Folder, IconSpec::File, ext("png")] {
                let img = icon(&spec, px);
                assert_eq!((img.width, img.height), (px, px));
                assert_eq!(img.rgba.len(), (px * px * 4) as usize);
                assert!(
                    img.rgba
                        .chunks(4)
                        .all(|p| p[..3].iter().all(|c| *c <= p[3])),
                    "{spec:?} at {px}: a colour channel exceeds its alpha"
                );
            }
        }
        assert_eq!(icon(&IconSpec::Folder, 0).width, 1, "zero is not a size");
    }

    #[test]
    fn the_folder_is_gold_with_clear_corners_and_smooth_edges() {
        let img = icon(&IconSpec::Folder, 64);
        assert_eq!(pixel(&img, 32, 40), [0xEC, 0xC6, 0x58, 255], "the front");
        assert_eq!(pixel(&img, 16, 12), [0xD9, 0xAE, 0x3C, 255], "the tab");
        assert_eq!(pixel(&img, 0, 0)[3], 0);
        assert_eq!(pixel(&img, 50, 11)[3], 0, "beside the tab is empty");
        assert!(
            img.rgba.chunks(4).any(|p| p[3] > 0 && p[3] < 255),
            "edges are anti-aliased"
        );
    }

    #[test]
    fn a_plain_file_is_a_sheet_with_a_folded_corner() {
        let img = icon(&IconSpec::File, 64);
        assert_eq!(pixel(&img, 32, 32), [0xD8, 0xDC, 0xE3, 255], "paper");
        assert_eq!(pixel(&img, 32, 45), [0xD8, 0xDC, 0xE3, 255], "no band");
        assert_eq!(pixel(&img, 49, 4)[3], 0, "the corner is cut off");
        assert_eq!(pixel(&img, 41, 14), [0xA4, 0xAB, 0xB8, 255], "the flap");
        assert_eq!(pixel(&img, 4, 32)[3], 0, "narrower than the icon");
    }

    #[test]
    fn kinds_of_file_differ_by_the_colour_of_their_band() {
        let band = |e: &str| pixel(&icon(&ext(e), 64), 32, 45);
        assert_eq!(band("png"), [0x3F, 0xA9, 0x6B, 255]);
        assert_eq!(band("PNG"), band("png"), "whatever the case");
        let all = ["png", "mp3", "mp4", "zip", "rs", "pdf"].map(band);
        for (i, a) in all.iter().enumerate() {
            assert!(all[i + 1..].iter().all(|b| a != b), "each kind has its own");
        }
        assert_eq!(
            icon(&ext("xyz"), 32).rgba,
            icon(&IconSpec::File, 32).rgba,
            "an unknown extension is a plain file"
        );
    }

    #[test]
    fn a_path_gets_the_icon_of_what_is_there() {
        let dir = std::env::temp_dir();
        assert_eq!(
            icon(&IconSpec::Path(dir.clone()), 32).rgba,
            icon(&IconSpec::Folder, 32).rgba
        );
        assert_eq!(
            icon(&IconSpec::Path(dir.join("no-such-file.mp3")), 32).rgba,
            icon(&ext("mp3"), 32).rgba
        );
        assert_eq!(
            icon(&IconSpec::Path(dir.join("no-such-file")), 32).rgba,
            icon(&IconSpec::File, 32).rgba
        );
    }
}
