//! Turning what a model wrote into a name this crate can store.
//!
//! The rule is about **shape**, never meaning: lower case, ASCII letters, digits
//! and single underscores, at most [`crate::MAX_NAME`] characters, starting with a
//! letter. `Works for` and `works-for` both become `works_for`; `→` cannot become
//! a predicate at all. There is no list of allowed words — a vocabulary rule here
//! would be the second vocabulary this layer exists to avoid.

use crate::{Error, Result, MAX_NAME};

/// The stored spelling of a predicate or type, or `None` when the text cannot be
/// one.
pub fn key(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(MAX_NAME));
    let mut gap = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            if gap && !out.is_empty() && out.len() < MAX_NAME {
                out.push('_');
            }
            gap = false;
            if out.len() < MAX_NAME {
                out.push(ch.to_ascii_lowercase());
            }
        } else {
            gap = true;
        }
    }
    if out.is_empty() || !out.as_bytes()[0].is_ascii_alphabetic() {
        return None;
    }
    Some(out)
}

/// [`key`] with the sentence a model can act on.
pub fn require(raw: &str, what: &str) -> Result<String> {
    key(raw).ok_or_else(|| {
        Error::Invalid(format!(
            "{raw:?} cannot be a {what}: it needs at least one ASCII letter, and may hold letters, \
             digits and single underscores ({MAX_NAME} characters at most)"
        ))
    })
}

/// A name as a stored entity has it: trimmed, control characters out, capped.
///
/// Case is *kept*: `Xi Jinping` is the spelling the archive holds, and a lookup
/// compares case-insensitively rather than rewriting the row.
pub fn entity(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .split_whitespace()
        .collect::<Vec<&str>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .take(crate::MAX_NAME * 3)
        .collect();
    let cleaned = cleaned.trim().to_string();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// A literal value for `object_text`: control characters out, collapsed, capped.
pub fn literal(raw: &str, cap: usize) -> String {
    raw.split_whitespace()
        .collect::<Vec<&str>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .take(cap)
        .collect::<String>()
}

/// A quote out of an article, cut at a word boundary where one is near the cap.
pub fn quote(raw: &str) -> String {
    let cleaned = literal(raw, crate::MAX_QUOTE);
    if cleaned.chars().count() < crate::MAX_QUOTE {
        return cleaned;
    }
    let mut cut = cleaned.clone();
    if let Some(index) = cut.rfind(' ') {
        cut.truncate(index);
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_predicate_is_lowercase_ascii_with_single_underscores() {
        assert_eq!(key("Works for").as_deref(), Some("works_for"));
        assert_eq!(key(" works-for ").as_deref(), Some("works_for"));
        assert_eq!(key("part__of").as_deref(), Some("part_of"));
        assert_eq!(key("LOC").as_deref(), Some("loc"));
        // ASCII only, deliberately: an accented letter is a separator, so `Börse`
        // cannot silently become a different key than the model meant.
        assert_eq!(key("Börse").as_deref(), Some("b_rse"));
        assert_eq!(key("→"), None);
        assert_eq!(key("2nd"), None);
        assert_eq!(key(""), None);
    }

    #[test]
    fn a_key_never_exceeds_the_cap() {
        let long = "a".repeat(200);
        let keyed = key(&long).expect("a long letter run is still a key");
        assert_eq!(keyed.len(), MAX_NAME);
    }

    #[test]
    fn an_entity_keeps_its_case_and_loses_control_characters() {
        assert_eq!(entity("  Xi   Jinping ").as_deref(), Some("Xi Jinping"));
        assert_eq!(entity("a\u{7}b").as_deref(), Some("ab"));
        assert_eq!(entity("   "), None);
    }

    #[test]
    fn a_quote_is_cut_between_words() {
        let long = "word ".repeat(200);
        let cut = quote(&long);
        assert!(cut.chars().count() <= crate::MAX_QUOTE);
        assert!(!cut.ends_with(' '));
    }
}
