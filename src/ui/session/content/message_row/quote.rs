//! The quote of a selected part of a message, for a reply to it.

use tdlib::enums::MessageContent;
use tdlib::enums::TextEntityType;
use tdlib::types::FormattedText;
use tdlib::types::InputTextQuote;
use tdlib::types::TextEntity;

use crate::model;
use crate::types::MessageId;

/// The length of the longest quote in UTF-16 code units, the default of the
/// option `message_reply_quote_length_max` of TDLib.
const MAX_LENGTH: usize = 1024;

/// The text of `message` that can be quoted, and the message that has it: in
/// a media album, the one with the shown caption.
///
/// Rich messages are left out: the text they show is not the one that TDLib
/// wants quoted.
pub(super) fn quotable_text(message: &model::Message) -> Option<(MessageId, FormattedText)> {
    if let Some(album) = message.media_album().filter(|album| album.len() >= 2) {
        return album.caption_text();
    }
    let text = match message.content().0 {
        MessageContent::MessageText(data) => data.text,
        MessageContent::MessageAnimation(data) => data.caption,
        MessageContent::MessageAudio(data) => data.caption,
        MessageContent::MessageDocument(data) => data.caption,
        MessageContent::MessagePhoto(data) => data.caption,
        MessageContent::MessageVideo(data) => data.caption,
        MessageContent::MessageVoiceNote(data) => data.caption,
        _ => return None,
    };
    Some((message.id(), text))
}

/// The quote of the characters `start..end` of `text`, without the white
/// space around them. `None` if nothing is left, e.g. if only what is shown
/// after the text (the transcript of a voice message) is selected.
pub(super) fn quote(text: &FormattedText, start: usize, end: usize) -> Option<InputTextQuote> {
    let byte_index = |n| {
        text.text
            .char_indices()
            .nth(n)
            .map_or(text.text.len(), |(index, _)| index)
    };
    let (start, end) = (byte_index(start), byte_index(end));
    let selected = text.text.get(start..end)?;
    let quoted = selected.trim();
    if quoted.is_empty() {
        return None;
    }

    // TDLib counts in UTF-16 code units.
    let leading = selected.len() - selected.trim_start().len();
    let position = utf16_length(&text.text[..start + leading]) as i32;
    let length = utf16_length(quoted) as i32;
    let entities = text
        .entities
        .iter()
        .filter(|entity| is_kept(&entity.r#type))
        .filter_map(|entity| {
            let start = entity.offset.max(position);
            let end = (entity.offset + entity.length).min(position + length);
            (start < end).then(|| TextEntity {
                offset: start - position,
                length: end - start,
                r#type: entity.r#type.clone(),
            })
        })
        .collect();

    Some(InputTextQuote {
        text: FormattedText {
            text: quoted.to_owned(),
            entities,
        },
        #[cfg(tdlib_1_8_69)]
        rich_texts: vec![],
        position,
    })
}

/// Whether Telegram refuses the quote for its length.
pub(super) fn is_too_long(quote: &InputTextQuote) -> bool {
    utf16_length(&quote.text.text) > MAX_LENGTH
}

/// Whether the formatting must be kept in a quote; no other is allowed.
fn is_kept(entity: &TextEntityType) -> bool {
    matches!(
        entity,
        TextEntityType::Bold
            | TextEntityType::Italic
            | TextEntityType::Underline
            | TextEntityType::Strikethrough
            | TextEntityType::Spoiler
            | TextEntityType::CustomEmoji(_)
            | TextEntityType::DateTime(_)
    )
}

fn utf16_length(text: &str) -> usize {
    text.encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formatted(text: &str, entities: &[(i32, i32, TextEntityType)]) -> FormattedText {
        FormattedText {
            text: text.to_owned(),
            entities: entities
                .iter()
                .cloned()
                .map(|(offset, length, r#type)| TextEntity {
                    offset,
                    length,
                    r#type,
                })
                .collect(),
        }
    }

    #[test]
    fn position_is_in_utf16_code_units() {
        // The emoji is one character, but two code units.
        let quote = quote(&formatted("Да 😀 нет, 137", &[]), 5, 8).unwrap();
        assert_eq!(quote.text.text, "нет");
        assert_eq!(quote.position, 6);
    }

    #[test]
    fn white_space_around_is_left_out() {
        let text = formatted("one  two\n three", &[]);
        let quoted = quote(&text, 3, 10).unwrap();
        assert_eq!(quoted.text.text, "two");
        assert_eq!(quoted.position, 5);
        assert_eq!(quote(&text, 3, 5), None);
        assert_eq!(quote(&text, 2, 2), None);
    }

    #[test]
    fn selection_ends_with_the_text() {
        let text = formatted("caption", &[]);
        assert_eq!(quote(&text, 3, 137).unwrap().text.text, "tion");
        assert_eq!(quote(&text, 8, 137), None);
    }

    #[test]
    fn formatting_is_cut_to_the_quote() {
        use TextEntityType::*;

        let text = formatted(
            "bold code italic plain",
            &[(0, 4, Bold), (5, 4, Code), (10, 6, Italic), (17, 5, Bold)],
        );
        let quote = quote(&text, 2, 13).unwrap();
        assert_eq!(quote.text.text, "ld code ita");
        // Code is not allowed in quotes.
        assert_eq!(
            quote.text,
            formatted("ld code ita", &[(0, 2, Bold), (8, 3, Italic)])
        );
    }

    #[test]
    fn long_quotes_are_refused() {
        let text = formatted(&"a".repeat(MAX_LENGTH + 1), &[]);
        assert!(!is_too_long(&quote(&text, 0, MAX_LENGTH).unwrap()));
        assert!(is_too_long(&quote(&text, 0, MAX_LENGTH + 1).unwrap()));
    }
}
