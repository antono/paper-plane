//! How a search query finds a name, shared by the searches of chats (the
//! sidebar search, the chat picker).
//!
//! TDLib, which the sidebar search asks, ignores the case and the diacritics
//! (`ё` is `е`); the searches here do the same, and they also try the query
//! as if it was typed in the other keyboard layout (QWERTY ↔ ЙЦУКЕН):
//! "ghbdtn" finds "привет", "руддщ" finds "hello".

use gtk::glib;

/// The keys of the QWERTY layout and the letters of the ЙЦУКЕН layout on the
/// same keys, in lower case (the query is put in lower case first).
const LAYOUT: [(char, char); 40] = [
    ('`', 'ё'),
    ('q', 'й'),
    ('w', 'ц'),
    ('e', 'у'),
    ('r', 'к'),
    ('t', 'е'),
    ('y', 'н'),
    ('u', 'г'),
    ('i', 'ш'),
    ('o', 'щ'),
    ('p', 'з'),
    ('[', 'х'),
    (']', 'ъ'),
    ('a', 'ф'),
    ('s', 'ы'),
    ('d', 'в'),
    ('f', 'а'),
    ('g', 'п'),
    ('h', 'р'),
    ('j', 'о'),
    ('k', 'л'),
    ('l', 'д'),
    (';', 'ж'),
    ('\'', 'э'),
    ('z', 'я'),
    ('x', 'ч'),
    ('c', 'с'),
    ('v', 'м'),
    ('b', 'и'),
    ('n', 'т'),
    ('m', 'ь'),
    (',', 'б'),
    ('.', 'ю'),
    // The same keys with Shift
    ('~', 'ё'),
    ('{', 'х'),
    ('}', 'ъ'),
    (':', 'ж'),
    ('"', 'э'),
    ('<', 'б'),
    ('>', 'ю'),
];

/// The query as if it was typed in the other keyboard layout, in lower case:
/// the Latin keys become the Cyrillic letters on them and the other way
/// round. `None` when that changes nothing (no letter of either layout).
pub(crate) fn other_layout(query: &str) -> Option<String> {
    let query = query.to_lowercase();
    let swapped: String = query
        .chars()
        .map(|c| {
            LAYOUT
                .iter()
                .find_map(|&(latin, cyrillic)| {
                    if c == latin {
                        Some(cyrillic)
                    } else if c == cyrillic {
                        // The first key of the letter: no Shift
                        Some(latin)
                    } else {
                        None
                    }
                })
                .unwrap_or(c)
        })
        .collect();
    (swapped != query).then_some(swapped)
}

/// The text as a search compares it: in lower case, without diacritics (`ё`
/// is `е`, `é` is `e`) and with compatibility characters decomposed.
pub(crate) fn normalize(text: &str) -> String {
    glib::normalize(text.to_lowercase(), glib::NormalizeMode::All)
        .chars()
        .filter(|c| !is_combining_mark(*c))
        .collect()
}

fn is_combining_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    )
}

/// A search query, prepared once to be compared with many names.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Query {
    /// The query and the query in the other layout, normalized.
    variants: Vec<String>,
}

impl Query {
    pub(crate) fn new(query: &str) -> Self {
        let query = query.trim();
        if query.is_empty() {
            return Self::default();
        }
        let mut variants = vec![normalize(query)];
        if let Some(other) = other_layout(query).map(|other| normalize(&other)) {
            if !variants.contains(&other) {
                variants.push(other);
            }
        }
        Self { variants }
    }

    /// Whether the query is empty: it finds everything.
    pub(crate) fn is_empty(&self) -> bool {
        self.variants.is_empty()
    }

    /// Whether the query finds the name: the name contains it, in any case,
    /// with or without diacritics, typed in either layout.
    pub(crate) fn matches(&self, name: &str) -> bool {
        if self.is_empty() {
            return true;
        }
        let name = normalize(name);
        self.variants.iter().any(|query| name.contains(query))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_layout_swaps_latin_and_cyrillic_keys() {
        assert_eq!(other_layout("ghbdtn").as_deref(), Some("привет"));
        assert_eq!(other_layout("GhBdTn").as_deref(), Some("привет"));
        assert_eq!(other_layout("руддщ").as_deref(), Some("hello"));
        assert_eq!(other_layout("Ершс").as_deref(), Some("thic"));
        assert_eq!(other_layout("rfr ltkf?").as_deref(), Some("как дела?"));
        assert_eq!(other_layout("137"), None);
        assert_eq!(other_layout(""), None);
    }

    #[test]
    fn normalize_ignores_case_and_diacritics() {
        assert_eq!(normalize("Ёлка"), "елка");
        assert_eq!(normalize("Café Ÿ"), "cafe y");
        assert_eq!(normalize("ПРИВЕТ"), "привет");
    }

    #[test]
    fn query_finds_names_in_any_case_and_layout() {
        let names = ["Привет", "Hello World", "Ёжик", "Zoë", "Alice"];
        let found = |query: &str| -> Vec<&str> {
            let query = Query::new(query);
            names
                .iter()
                .copied()
                .filter(|name| query.matches(name))
                .collect()
        };

        assert_eq!(found("привет"), ["Привет"]);
        assert_eq!(found("ПРИВ"), ["Привет"]);
        assert_eq!(found("ghbdtn"), ["Привет"]);
        assert_eq!(found("GHB"), ["Привет"]);
        assert_eq!(found("руддщ"), ["Hello World"]);
        assert_eq!(found("hello w"), ["Hello World"]);
        assert_eq!(found("ежик"), ["Ёжик"]);
        assert_eq!(found(";br"), ["Ёжик"]);
        assert_eq!(found("zoe"), ["Zoë"]);
        assert_eq!(found("ALI"), ["Alice"]);
        assert_eq!(found("zzz"), [] as [&str; 0]);
        assert_eq!(found("  ").len(), names.len());
    }
}
