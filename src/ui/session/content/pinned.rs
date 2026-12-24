//! Pinning and unpinning messages, as the official clients do it.
//!
//! The dialogs follow Telegram Desktop (`boxes/pin_messages_box.cpp`):
//!
//! - in a private chat with somebody else, a message is pinned only for the
//!   user unless "Also pin for {name}" is checked (`only_for_self`);
//! - in a group, the members are notified unless "Notify all members" is
//!   unchecked (`disable_notification`), and are never notified of an older
//!   message pinned below a more recent one;
//! - in a channel and in Saved Messages there is nothing to choose.
//!
//! A user who cannot unpin messages can hide the pinned message bar for
//! themself instead; it stays hidden until another message is pinned.

use adw::prelude::*;
use gettextrs::gettext;
use gtk::gio;

use crate::i18n::gettext_f;
use crate::i18n::ngettext_f;
use crate::model;
use crate::strings;
use crate::types::ChatId;
use crate::types::MessageId;

/// The kind of chat a message is pinned in, which decides what the pin
/// dialog offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PinTarget {
    /// A private chat with somebody else (a bot too), with their short name.
    Private(String),
    /// Saved Messages, a secret chat: nobody else to pin for or notify.
    Own,
    /// A basic group or a supergroup that is not a channel.
    Group,
    /// A channel.
    Channel,
}

impl PinTarget {
    pub(crate) fn of(chat: &model::Chat) -> Self {
        match chat.chat_type() {
            model::ChatType::Private(user) => {
                if chat.is_own_chat() {
                    Self::Own
                } else {
                    Self::Private(strings::user_display_name(&user, false))
                }
            }
            model::ChatType::Secret(_) => Self::Own,
            model::ChatType::BasicGroup(_) => Self::Group,
            model::ChatType::Supergroup(supergroup) => {
                if supergroup.is_channel() {
                    Self::Channel
                } else {
                    Self::Group
                }
            }
        }
    }
}

/// The option the pin dialog offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PinOption {
    /// "Also pin for {name}", unchecked by default: the message is pinned
    /// only for the user unless it is checked.
    AlsoForPeer,
    /// "Notify all members", checked by default.
    NotifyMembers,
}

impl PinOption {
    /// Whether the check button is checked when the dialog opens.
    pub(crate) fn default_active(self) -> bool {
        match self {
            Self::AlsoForPeer => false,
            Self::NotifyMembers => true,
        }
    }
}

/// What the pin dialog offers for a message pinned in `target`. `is_older`
/// tells whether the message is older than the most recent pinned one.
pub(crate) fn pin_option(target: &PinTarget, is_older: bool) -> Option<PinOption> {
    match target {
        PinTarget::Private(_) => Some(PinOption::AlsoForPeer),
        PinTarget::Group if !is_older => Some(PinOption::NotifyMembers),
        _ => None,
    }
}

/// The arguments of `pinChatMessage` for the state of the option:
/// `(disable_notification, only_for_self)`.
pub(crate) fn pin_arguments(option: Option<PinOption>, active: bool) -> (bool, bool) {
    match option {
        Some(PinOption::AlsoForPeer) => (false, !active),
        Some(PinOption::NotifyMembers) => (!active, false),
        // An older message pinned in a group notifies nobody, as in Telegram
        // Desktop, which hides the option then and never notifies.
        None => (false, false),
    }
}

fn pin_question(target: &PinTarget, is_older: bool) -> String {
    if is_older {
        gettext("Do you want to pin an older message while leaving a more recent one pinned?")
    } else if *target == PinTarget::Group {
        gettext("Pin this message in the group?")
    } else {
        gettext("Would you like to pin this message?")
    }
}

/// Asks whether to pin `message`, and pins it.
pub(crate) async fn pin(parent: &impl IsA<gtk::Widget>, message: &model::Message) {
    let chat = message.chat_();
    let target = PinTarget::of(&chat);
    let top = chat.pinned_messages().top().map(|m| m.id());
    let is_older = top.is_some_and(|top| message.id() < top);
    let option = pin_option(&target, is_older);

    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Pin Message"))
        .body(pin_question(&target, is_older))
        .build();
    dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("pin", &gettext("_Pin"))]);
    dialog.set_default_response(Some("pin"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("pin", adw::ResponseAppearance::Suggested);

    let check = option.map(|option| {
        let label = match (&target, option) {
            (PinTarget::Private(name), PinOption::AlsoForPeer) => {
                gettext_f("Also pin for {name}", &[("name", name)])
            }
            _ => gettext("Notify all members"),
        };
        let check = gtk::CheckButton::builder()
            .label(label)
            .active(option.default_active())
            .halign(gtk::Align::Center)
            .build();
        dialog.set_extra_child(Some(&check));
        check
    });

    if dialog.choose_future(Some(parent)).await != "pin" {
        return;
    }
    let active = check.is_some_and(|check| check.is_active());
    let (disable_notification, only_for_self) = pin_arguments(option, active);
    if let Err(e) = message.pin(disable_notification, only_for_self).await {
        log::warn!("Could not pin the message: {e:?}");
        crate::utils::show_toast(parent, gettext("Could not pin the message"));
    }
}

/// Asks whether to unpin `message`, and unpins it.
pub(crate) async fn unpin(parent: &impl IsA<gtk::Widget>, message: &model::Message) {
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Unpin Message"))
        .body(gettext("Would you like to unpin this message?"))
        .build();
    dialog.add_responses(&[
        ("cancel", &gettext("_Cancel")),
        ("unpin", &gettext("_Unpin")),
    ]);
    dialog.set_default_response(Some("unpin"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("unpin", adw::ResponseAppearance::Destructive);

    if dialog.choose_future(Some(parent)).await != "unpin" {
        return;
    }
    if let Err(e) = message.unpin().await {
        log::warn!("Could not unpin the message: {e:?}");
        crate::utils::show_toast(parent, gettext("Could not unpin the message"));
    }
}

/// Asks whether to unpin all the `count` pinned messages of `chat`, and
/// unpins them. Returns whether they were unpinned.
pub(crate) async fn unpin_all(
    parent: &impl IsA<gtk::Widget>,
    chat: &model::Chat,
    count: usize,
) -> bool {
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Unpin All Messages"))
        .body(gettext("Do you want to unpin all messages?"))
        .build();
    let unpin_label = ngettext_f(
        "_Unpin {count} Message",
        "_Unpin All {count} Messages",
        count as u32,
        &[("count", &count.to_string())],
    );
    dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("unpin", &unpin_label)]);
    dialog.set_default_response(Some("unpin"));
    dialog.set_close_response("cancel");
    dialog.set_response_appearance("unpin", adw::ResponseAppearance::Destructive);

    if dialog.choose_future(Some(parent)).await != "unpin" {
        return false;
    }
    match chat.unpin_all_messages().await {
        Ok(()) => true,
        Err(e) => {
            log::warn!("Could not unpin all messages: {e:?}");
            crate::utils::show_toast(parent, gettext("Could not unpin the messages"));
            false
        }
    }
}

/// Asks whether to hide the pinned message bar of `chat`, whose most recent
/// pinned message is `top`, and hides it. Returns whether it was hidden.
pub(crate) async fn hide_bar(
    parent: &impl IsA<gtk::Widget>,
    chat: &model::Chat,
    top: MessageId,
) -> bool {
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Hide Pinned Messages"))
        .body(gettext(
            "Do you want to hide the pinned message bar? It will stay hidden until a new message is pinned.",
        ))
        .build();
    dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("hide", &gettext("_Hide"))]);
    dialog.set_default_response(Some("hide"));
    dialog.set_close_response("cancel");

    if dialog.choose_future(Some(parent)).await != "hide" {
        return false;
    }
    set_hidden_pinned_message(chat.id(), top);
    true
}

/// The settings, if their schema is installed: unit tests have none.
fn settings() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(crate::config::APP_ID, true))
        .map(|_| gio::Settings::new(crate::config::APP_ID))
}

/// The pinned message that was shown when the user hid the pinned message
/// bar of the chat, or 0.
pub(crate) fn hidden_pinned_message(chat_id: ChatId) -> MessageId {
    settings()
        .and_then(|settings| {
            settings
                .value("hidden-pinned-messages")
                .get::<std::collections::HashMap<i64, i64>>()
        })
        .and_then(|hidden| hidden.get(&chat_id).copied())
        .unwrap_or_default()
}

fn set_hidden_pinned_message(chat_id: ChatId, message_id: MessageId) {
    let Some(settings) = settings() else {
        return;
    };
    let mut hidden = settings
        .value("hidden-pinned-messages")
        .get::<std::collections::HashMap<i64, i64>>()
        .unwrap_or_default();
    hidden.insert(chat_id, message_id);
    if let Err(e) = settings.set_value("hidden-pinned-messages", &hidden.to_variant()) {
        log::warn!("Could not hide the pinned messages: {e}");
    }
}

/// Whether the pinned message bar is hidden: the user hid it while `top` was
/// the most recent pinned message, and no other one was pinned since.
pub(crate) fn bar_hidden(hidden: MessageId, top: MessageId) -> bool {
    hidden != 0 && hidden == top
}

/// Which of the pinned messages `pinned` (their ids, newest first) the
/// pinned message bar shows, as in Telegram Desktop: the most recent one
/// above `bottom`, the newest message on screen, or older than `clicked`,
/// the one the bar last jumped to, so that clicks go through them all. After
/// the oldest one it starts again at the most recent one.
pub(crate) fn shown_pinned(
    pinned: &[MessageId],
    bottom: Option<MessageId>,
    clicked: Option<MessageId>,
) -> Option<usize> {
    let oldest = *pinned.last()?;
    if clicked.is_some_and(|clicked| clicked <= oldest) {
        return Some(0);
    }
    let below = clicked
        .unwrap_or(MessageId::MAX)
        .min(bottom.map_or(MessageId::MAX, |bottom| bottom.saturating_add(1)));
    Some(
        pinned
            .iter()
            .position(|id| *id < below)
            .unwrap_or(pinned.len() - 1),
    )
}

/// The title of the pinned message bar, whose shown message is the `index`
/// newest pinned one.
pub(crate) fn bar_title(index: usize) -> String {
    if index == 0 {
        gettext("Pinned Message")
    } else {
        gettext("Previous Pinned Message")
    }
}

/// The one-line preview of a pinned message.
pub(crate) fn preview(message: &model::Message) -> String {
    let text = strings::message_content(message);
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    line.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pin_dialog_offers_what_the_official_client_does() {
        let private = PinTarget::Private("Ann".to_owned());
        assert_eq!(pin_option(&private, false), Some(PinOption::AlsoForPeer));
        assert_eq!(pin_option(&private, true), Some(PinOption::AlsoForPeer));
        assert_eq!(
            pin_option(&PinTarget::Group, false),
            Some(PinOption::NotifyMembers)
        );
        assert_eq!(pin_option(&PinTarget::Group, true), None);
        assert_eq!(pin_option(&PinTarget::Channel, false), None);
        assert_eq!(pin_option(&PinTarget::Own, false), None);

        // Only for the user unless "Also pin for" is checked; members are
        // notified unless "Notify all members" is unchecked.
        assert!(!PinOption::AlsoForPeer.default_active());
        assert!(PinOption::NotifyMembers.default_active());
    }

    #[test]
    fn pin_options_map_to_the_tdlib_arguments() {
        let also = Some(PinOption::AlsoForPeer);
        let notify = Some(PinOption::NotifyMembers);
        // (disable_notification, only_for_self)
        assert_eq!(pin_arguments(also, false), (false, true));
        assert_eq!(pin_arguments(also, true), (false, false));
        assert_eq!(pin_arguments(notify, true), (false, false));
        assert_eq!(pin_arguments(notify, false), (true, false));
        assert_eq!(pin_arguments(None, false), (false, false));
    }

    #[test]
    fn the_bar_shows_the_pinned_message_above_the_screen() {
        let pinned = [300, 200, 100];
        assert_eq!(shown_pinned(&[], None, None), None);
        // Nothing known about the screen: the most recent one.
        assert_eq!(shown_pinned(&pinned, None, None), Some(0));
        assert_eq!(shown_pinned(&pinned, Some(400), None), Some(0));
        assert_eq!(shown_pinned(&pinned, Some(300), None), Some(0));
        assert_eq!(shown_pinned(&pinned, Some(250), None), Some(1));
        assert_eq!(shown_pinned(&pinned, Some(137), None), Some(2));
        // Above the oldest one: still the oldest one.
        assert_eq!(shown_pinned(&pinned, Some(50), None), Some(2));
    }

    #[test]
    fn clicks_on_the_bar_go_through_the_pinned_messages() {
        let pinned = [300, 200, 100];
        assert_eq!(shown_pinned(&pinned, Some(400), Some(300)), Some(1));
        assert_eq!(shown_pinned(&pinned, Some(400), Some(200)), Some(2));
        // After the oldest one, the most recent one again.
        assert_eq!(shown_pinned(&pinned, Some(400), Some(100)), Some(0));
        // The screen above the clicked one wins.
        assert_eq!(shown_pinned(&pinned, Some(137), Some(300)), Some(2));
    }

    #[test]
    fn a_hidden_bar_shows_up_again_for_a_new_pinned_message() {
        assert!(!bar_hidden(0, 137));
        assert!(bar_hidden(137, 137));
        assert!(!bar_hidden(137, 300));
    }
}
