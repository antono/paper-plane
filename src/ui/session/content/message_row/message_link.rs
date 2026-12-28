//! What the menu of a message copies of the link it was opened on.

use gtk::glib;

/// The kinds of links with an item in the menu, as in Telegram Desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LinkKind {
    Url,
    Username,
    Email,
    Phone,
}

impl LinkKind {
    pub(super) const ALL: [Self; 4] = [Self::Url, Self::Username, Self::Email, Self::Phone];

    /// The action of the item that copies such a link.
    pub(super) fn action(self) -> &'static str {
        match self {
            Self::Url => "message-row.copy-link",
            Self::Username => "message-row.copy-username",
            Self::Email => "message-row.copy-email",
            Self::Phone => "message-row.copy-phone",
        }
    }
}

/// The kind of the link `uri` of a message and the text to copy. The mention
/// of a user without a username has nothing to copy.
pub(super) fn copied_link(uri: &str) -> Option<(LinkKind, String)> {
    let unescape =
        |text: &str| glib::Uri::unescape_string(text, None).map_or(text.to_owned(), Into::into);

    if uri.starts_with("tg://user?id=") {
        None
    } else if let Some(username) = uri
        .strip_prefix("tg://resolve?domain=")
        .filter(|name| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    {
        Some((LinkKind::Username, format!("@{username}")))
    } else if let Some(address) = uri.strip_prefix("mailto:") {
        Some((LinkKind::Email, unescape(address)))
    } else if let Some(number) = uri.strip_prefix("tel:") {
        Some((LinkKind::Phone, unescape(number)))
    } else {
        Some((LinkKind::Url, uri.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_copied_by_their_kind() {
        let copied = copied_link;
        let some = |kind, text: &str| Some((kind, text.to_owned()));

        assert_eq!(
            copied(&crate::utils::username_link("user_137")),
            some(LinkKind::Username, "@user_137")
        );
        assert_eq!(copied(&crate::utils::user_link(137)), None);
        assert_eq!(
            copied("mailto:137@example.com"),
            some(LinkKind::Email, "137@example.com")
        );
        assert_eq!(copied("tel:+137"), some(LinkKind::Phone, "+137"));
        // Any other link is copied as it is, one with more parameters too.
        for uri in [
            "https://example.com/?a=1&b=137",
            "https://t.me/user137",
            "tg://resolve?domain=user137&start=1",
        ] {
            assert_eq!(copied(uri), some(LinkKind::Url, uri));
        }
    }
}
