//! Type-to-select: typing "dow" jumps to the first item starting with "dow".

use std::time::{Duration, Instant};

const RESET_AFTER: Duration = Duration::from_millis(1000);

#[derive(Debug, Default)]
pub struct TypeAhead {
    buffer: String,
    last: Option<Instant>,
}

impl TypeAhead {
    /// Add typed text; the buffer starts over if you paused for a second.
    pub fn push(&mut self, text: &str, now: Instant) {
        if self
            .last
            .is_none_or(|t| now.duration_since(t) > RESET_AFTER)
        {
            self.buffer.clear();
        }
        // A space can continue a name ("my f…") but can't start a search.
        if self.buffer.is_empty() && text.trim().is_empty() {
            return;
        }
        self.buffer.push_str(&text.to_lowercase());
        self.last = Some(now);
    }

    /// Whether a search is in progress (typed within the last second), in which case a
    /// space belongs to the name being typed rather than being a command.
    pub fn is_active(&self, now: Instant) -> bool {
        !self.buffer.is_empty()
            && self
                .last
                .is_some_and(|t| now.duration_since(t) <= RESET_AFTER)
    }

    /// Index of the item to select. `current` is the currently focused item: typing more
    /// letters of a prefix keeps it if it still matches, and pressing one letter repeatedly
    /// cycles through the items starting with it.
    pub fn find<'a>(
        &self,
        names: impl Iterator<Item = &'a str> + Clone,
        current: Option<usize>,
    ) -> Option<usize> {
        if self.buffer.is_empty() {
            return None;
        }
        let first = self.buffer.chars().next()?;
        let cycling = self.buffer.chars().count() > 1 && self.buffer.chars().all(|c| c == first);
        let (needle, start) = if cycling {
            (first.to_string(), current.map_or(0, |c| c + 1))
        } else {
            (self.buffer.clone(), current.unwrap_or(0))
        };
        let count = names.clone().count();
        (0..count).map(|k| (start + k) % count).find(|&i| {
            names
                .clone()
                .nth(i)
                .is_some_and(|n| n.to_lowercase().starts_with(&needle))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [&str; 5] = ["Alpha", "Apple", "Bravo", "beta", "Delta"];

    fn typed(s: &str, at: Instant) -> TypeAhead {
        let mut t = TypeAhead::default();
        t.push(s, at);
        t
    }

    #[test]
    fn prefix_match_is_case_insensitive() {
        let now = Instant::now();
        assert_eq!(typed("b", now).find(NAMES.into_iter(), None), Some(2));
        assert_eq!(typed("BE", now).find(NAMES.into_iter(), None), Some(3));
        assert_eq!(typed("z", now).find(NAMES.into_iter(), None), None);
    }

    #[test]
    fn extending_a_prefix_keeps_the_current_item_if_it_matches() {
        let now = Instant::now();
        let mut t = typed("a", now);
        assert_eq!(t.find(NAMES.into_iter(), None), Some(0));
        t.push("p", now);
        assert_eq!(t.find(NAMES.into_iter(), Some(0)), Some(1));
    }

    #[test]
    fn repeating_a_letter_cycles() {
        let now = Instant::now();
        let mut t = typed("a", now);
        t.push("a", now);
        assert_eq!(t.find(NAMES.into_iter(), Some(0)), Some(1));
        t.push("a", now);
        assert_eq!(t.find(NAMES.into_iter(), Some(1)), Some(0), "wraps around");
    }

    #[test]
    fn a_leading_space_is_ignored_but_a_middle_one_counts() {
        let now = Instant::now();
        let names = ["my file", "myfile", "zed"];
        let mut t = typed(" ", now);
        assert_eq!(t.find(names.into_iter(), None), None);
        t.push("my", now);
        t.push(" ", now);
        assert_eq!(t.find(names.into_iter(), None), Some(0));
    }

    #[test]
    fn is_active_only_shortly_after_typing() {
        let start = Instant::now();
        let mut t = TypeAhead::default();
        assert!(!t.is_active(start));
        t.push("a", start);
        assert!(t.is_active(start + Duration::from_millis(500)));
        assert!(!t.is_active(start + Duration::from_secs(2)));
    }

    #[test]
    fn a_pause_starts_a_new_search() {
        let start = Instant::now();
        let mut t = typed("d", start);
        t.push("a", start + Duration::from_secs(2));
        assert_eq!(
            t.find(NAMES.into_iter(), None),
            Some(0),
            "searching 'a', not 'da'"
        );
    }
}
