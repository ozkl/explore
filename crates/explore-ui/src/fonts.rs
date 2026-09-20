//! Use the operating system's UI font when it offers one.

use std::sync::Arc;

use eframe::egui::{Context, FontData, FontDefinitions, FontFamily};
use explore_platform::FontFile;

/// Put `fonts` in front of egui's built-in font (so text looks native) while keeping the
/// built-in ones as fallbacks for any glyph the system font lacks. The last system font
/// is added at the end of the list as a symbol fallback rather than a first choice.
pub fn install(ctx: &Context, fonts: Vec<FontFile>) {
    if fonts.is_empty() {
        return;
    }
    let mut defs = FontDefinitions::default();
    let count = fonts.len();
    for (i, font) in fonts.into_iter().enumerate() {
        defs.font_data
            .insert(font.name.clone(), Arc::new(FontData::from_owned(font.data)));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            let list = defs.families.entry(family.clone()).or_default();
            if i + 1 == count && count > 1 {
                list.push(font.name.clone()); // symbol fallback: last resort
            } else if family == FontFamily::Proportional {
                list.insert(i, font.name.clone());
            }
        }
    }
    ctx.set_fonts(defs);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_system_fonts_leaves_the_defaults_alone() {
        let ctx = Context::default();
        install(&ctx, Vec::new());
        // Nothing to assert beyond "doesn't panic": the built-in fonts stay in effect.
    }
}
