//! System icons and thumbnails.
//!
//! Not implemented yet: a real icon needs XDG icon-theme lookup plus rendering (many
//! theme icons are SVG), which is a separate project from the rest of this port. `None`
//! is a fully supported answer — the UI just draws blank space where an icon would go
//! (see `explore-ui/src/icons.rs`) — so the file manager works, just without icons.

use std::path::Path;

use explore_platform::{IconImage, IconSpec};

pub(crate) fn icon(_spec: &IconSpec, _px: u32) -> Option<IconImage> {
    None
}

pub(crate) fn thumbnail(_path: &Path, _px: u32) -> Option<IconImage> {
    None
}
