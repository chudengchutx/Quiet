//! The emoji table (emoji-mart v5 ids, zh names and keywords): the picker in
//! the UI and the `data-emoji-id` attribute on paste both read it.

use std::borrow::Cow;

/// One line per emoji: category, id, char, zh name, en name, keywords, emoticons.
pub const TSV: &str = include_str!("emoji.tsv");

/// The character for an emoji-mart id (`chestnut` → 🌰).
pub fn by_id(id: &str) -> Option<&'static str> {
    TSV.lines().find_map(|l| {
        let mut f = l.split('\t').skip(1);
        (f.next()? == id).then(|| f.next()).flatten()
    })
}

/// Resolve a callout emoji value: keeps real Unicode emojis as-is, translates
/// Feishu/emoji-mart shortcodes (`pushpin` → 📌, `memo` → 📝), and falls back
/// to `💡` if an unknown ASCII shortcode would otherwise overflow the icon box.
pub fn resolve_callout(raw: &str) -> Cow<'_, str> {
    let s = raw.trim().trim_matches(':');
    if s.is_empty() {
        return Cow::Borrowed("");
    }
    if !s.is_ascii() {
        return Cow::Borrowed(s);
    }
    if let Some(ch) = by_id(s) {
        return Cow::Borrowed(ch);
    }
    let norm = s.to_ascii_lowercase().replace('-', "_");
    if let Some(ch) = by_id(&norm) {
        return Cow::Borrowed(ch);
    }
    if s.len() > 2 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Cow::Borrowed("💡");
    }
    Cow::Borrowed(s)
}

#[cfg(test)]
mod tests {
    use super::resolve_callout;

    #[test]
    fn resolves_feishu_callout_shortcodes() {
        assert_eq!(resolve_callout("pushpin"), "📌");
        assert_eq!(resolve_callout("memo"), "📝");
        assert_eq!(resolve_callout(":bulb:"), "💡");
        assert_eq!(resolve_callout("📌"), "📌");
        assert_eq!(resolve_callout("unknown_feishu_icon"), "💡");
        assert_eq!(resolve_callout(""), "");
    }
}
