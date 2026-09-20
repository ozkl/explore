//! Drag & drop vocabulary shared by the UI and the platform layer.

use std::path::{Path, PathBuf};

use bitflags::bitflags;

bitflags! {
    /// Operations a drag source is willing to have performed on its items.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct DropEffects: u8 {
        const COPY = 1;
        const MOVE = 2;
        const LINK = 4;
    }
}

/// The operation that will actually happen for a drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropEffect {
    Copy,
    Move,
    Link,
    None,
}

/// Modifier keys, named for what they are on the keyboard (not per-OS meaning).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    /// Option on macOS, Alt elsewhere.
    pub alt: bool,
    /// Command on macOS, the Windows key elsewhere.
    pub command: bool,
}

/// Pick the effect for a drop, Explorer-style: move within a volume, copy across
/// volumes; Option/Alt forces copy, Shift or Command forces move. The result is
/// always one of `allowed`, or `None` when nothing fits.
pub fn resolve_effect(allowed: DropEffects, same_volume: bool, mods: Modifiers) -> DropEffect {
    let preferred = if mods.alt {
        DropEffect::Copy
    } else if mods.shift || mods.command || same_volume {
        DropEffect::Move
    } else {
        DropEffect::Copy
    };
    let fits = |e: DropEffect| match e {
        DropEffect::Copy => allowed.contains(DropEffects::COPY),
        DropEffect::Move => allowed.contains(DropEffects::MOVE),
        DropEffect::Link => allowed.contains(DropEffects::LINK),
        DropEffect::None => false,
    };
    [
        preferred,
        DropEffect::Copy,
        DropEffect::Move,
        DropEffect::Link,
    ]
    .into_iter()
    .find(|e| fits(*e))
    .unwrap_or(DropEffect::None)
}

/// Whether a drop of `sources` onto folder `target` should go ahead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropCheck {
    Ok,
    /// Legal but pointless: everything is already there. Silently ignored.
    NoOp,
    /// Not allowed; the reason is shown to the user.
    Invalid(&'static str),
}

/// Judge a drop by paths alone (no disk access), so the UI can preview it while hovering.
pub fn check_drop(sources: &[PathBuf], target: &Path, effect: DropEffect) -> DropCheck {
    if effect == DropEffect::None {
        return DropCheck::Invalid("Can't drop here");
    }
    if sources.iter().any(|s| target.starts_with(s)) {
        return DropCheck::Invalid("Can't drop a folder into itself");
    }
    if effect == DropEffect::Move && sources.iter().all(|s| s.parent() == Some(target)) {
        return DropCheck::NoOp;
    }
    DropCheck::Ok
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: DropEffects = DropEffects::all();

    #[test]
    fn moves_within_volume_copies_across() {
        let m = Modifiers::default();
        assert_eq!(resolve_effect(ALL, true, m), DropEffect::Move);
        assert_eq!(resolve_effect(ALL, false, m), DropEffect::Copy);
    }

    #[test]
    fn modifiers_override_default() {
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        let cmd = Modifiers {
            command: true,
            ..Default::default()
        };
        assert_eq!(resolve_effect(ALL, true, alt), DropEffect::Copy);
        assert_eq!(resolve_effect(ALL, false, cmd), DropEffect::Move);
    }

    #[test]
    fn falls_back_to_an_allowed_effect() {
        let m = Modifiers::default();
        assert_eq!(resolve_effect(DropEffects::COPY, true, m), DropEffect::Copy);
        assert_eq!(resolve_effect(DropEffects::LINK, true, m), DropEffect::Link);
        assert_eq!(
            resolve_effect(DropEffects::empty(), true, m),
            DropEffect::None
        );
    }

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn a_folder_cannot_be_dropped_into_itself_or_below_itself() {
        let src = [p("/a/docs")];
        assert!(matches!(
            check_drop(&src, Path::new("/a/docs"), DropEffect::Move),
            DropCheck::Invalid(_)
        ));
        assert!(matches!(
            check_drop(&src, Path::new("/a/docs/sub"), DropEffect::Copy),
            DropCheck::Invalid(_)
        ));
        // A sibling whose name merely starts the same is fine (path components, not text).
        assert_eq!(
            check_drop(&src, Path::new("/a/docs2"), DropEffect::Move),
            DropCheck::Ok
        );
    }

    #[test]
    fn moving_into_the_folder_an_item_is_already_in_does_nothing() {
        let src = [p("/a/x.txt"), p("/a/y.txt")];
        assert_eq!(
            check_drop(&src, Path::new("/a"), DropEffect::Move),
            DropCheck::NoOp
        );
        // ...but copying there is a real duplicate.
        assert_eq!(
            check_drop(&src, Path::new("/a"), DropEffect::Copy),
            DropCheck::Ok
        );
        // Mixed origins: only a no-op if every item is already there.
        let mixed = [p("/a/x.txt"), p("/b/y.txt")];
        assert_eq!(
            check_drop(&mixed, Path::new("/a"), DropEffect::Move),
            DropCheck::Ok
        );
    }

    #[test]
    fn an_impossible_effect_is_invalid() {
        assert!(matches!(
            check_drop(&[p("/a/x")], Path::new("/b"), DropEffect::None),
            DropCheck::Invalid(_)
        ));
    }
}
