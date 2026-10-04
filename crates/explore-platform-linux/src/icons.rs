//! System icons and thumbnails.
//!
//! There is no "give me this file's icon" call on Linux: real icons mean XDG icon-theme
//! lookup plus rendering (many theme icons are SVG), a separate project from the rest of
//! this port. Until then Explore draws its own (`explore_platform::builtin_icons`), which
//! look the same on every desktop but don't follow the user's theme. Thumbnails are still
//! not implemented: `None` leaves the icon view showing the item's icon instead.

use std::path::Path;

use explore_platform::{IconImage, IconSpec, builtin_icons};

pub(crate) fn icon(spec: &IconSpec, px: u32) -> Option<IconImage> {
    Some(builtin_icons::icon(spec, px))
}

pub(crate) fn thumbnail(_path: &Path, _px: u32) -> Option<IconImage> {
    None
}
