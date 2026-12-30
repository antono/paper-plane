//! What the user can do with another user from their profile, as in
//! Telegram Desktop: write to them, block or unblock them, and report their
//! chat as spam.

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use glib::clone;
use gtk::gio;
use gtk::glib;
use tdlib::enums::BlockList;
use tdlib::enums::MessageSender;
use tdlib::enums::ReportChatResult;
use tdlib::types::MessageSenderUser;

use super::ChatInfoWindow;
use crate::i18n::gettext_f;
use crate::model;
use crate::strings;
use crate::utils;

/// An item of the menu next to the Message button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UserAction {
    Block,
    Unblock,
    ReportSpam,
}

impl UserAction {
    /// The name of the action of the dialog, and of the automation.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Block => "block",
            Self::Unblock => "unblock",
            Self::ReportSpam => "report-spam",
        }
    }

    fn label(self) -> String {
        match self {
            Self::Block => gettext("Block"),
            Self::Unblock => gettext("Unblock"),
            Self::ReportSpam => gettext("Report Spam"),
        }
    }

    /// The items of the menu for a user who is blocked or not.
    pub(crate) fn for_user(is_blocked: bool) -> [Self; 2] {
        if is_blocked {
            [Self::Unblock, Self::ReportSpam]
        } else {
            [Self::Block, Self::ReportSpam]
        }
    }
}

/// The user of a profile that the actions are for: another user, not the
/// user themself, nor a deleted account.
pub(crate) fn other_user(chat: &model::Chat) -> Option<model::User> {
    let user = chat.chat_type().user()?;
    if chat.is_own_chat() || matches!(user.user_type().0, tdlib::enums::UserType::Deleted) {
        return None;
    }
    Some(user)
}

impl ChatInfoWindow {
    /// Shows the Message button and the menu in the profile of another user,
    /// the menu following whether they are blocked.
    pub(super) fn setup_user_actions(&self) {
        let imp = self.imp();
        let Some(chat) = self.chat() else {
            return;
        };
        if other_user(chat).is_none() {
            return;
        }
        imp.user_actions_box.set_visible(true);
        self.update_user_menu();
        chat.connect_block_list_notify(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| obj.update_user_menu()
        ));
    }

    /// Shows or hides the Message button: it is hidden in the profile opened
    /// from the chat it would open.
    pub(crate) fn set_shows_message_button(&self, shows: bool) {
        self.imp().message_button.set_visible(shows);
    }

    /// The items of the menu, none if it is not shown.
    pub(super) fn user_actions(&self) -> Vec<UserAction> {
        match self.chat() {
            Some(chat) if self.imp().user_actions_box.is_visible() => {
                UserAction::for_user(chat.is_blocked()).to_vec()
            }
            _ => vec![],
        }
    }

    fn update_user_menu(&self) {
        let menu = gio::Menu::new();
        for action in self.user_actions() {
            menu.append(
                Some(&action.label()),
                Some(&format!("profile.{}", action.name())),
            );
        }
        self.imp().user_menu_button.set_menu_model(Some(&menu));
    }

    /// Opens the chat of the profile, as the Message button does.
    pub(super) fn open_chat(&self) {
        if let Some(chat) = self.chat() {
            self.emit_by_name::<()>("open-chat", &[chat]);
        }
    }

    /// Does `action`, asking first where Telegram Desktop does.
    pub(super) fn on_user_action(&self, action: UserAction) {
        let Some(user) = self.chat().and_then(other_user) else {
            return;
        };
        match action {
            UserAction::Block => self.confirm_block(&user),
            UserAction::Unblock => self.set_blocked(&user, false),
            UserAction::ReportSpam => self.confirm_report_spam(&user),
        }
    }

    fn confirm_block(&self, user: &model::User) {
        let name = strings::user_display_name(user, true);
        let dialog = adw::AlertDialog::builder()
            .heading(gettext_f("Block {name}?", &[("name", &name)]))
            .body(gettext_f(
                "Do you want to block {name} from messaging and calling you?",
                &[("name", &name)],
            ))
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("block", &gettext("_Block")),
        ]);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("block", adw::ResponseAppearance::Destructive);
        dialog.choose(
            Some(self),
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = obj)]
                self,
                #[strong]
                user,
                move |response| {
                    if response == "block" {
                        obj.set_blocked(&user, true);
                    }
                }
            ),
        );
    }

    /// Blocks or unblocks `user`; the menu follows the update of the chat.
    fn set_blocked(&self, user: &model::User, blocked: bool) {
        let name = strings::user_display_name(user, true);
        let sender = MessageSender::User(MessageSenderUser { user_id: user.id() });
        let client_id = self.client_id();
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let block_list = blocked.then_some(BlockList::Main);
                let result =
                    tdlib::functions::set_message_sender_block_list(sender, block_list, client_id)
                        .await;
                match result {
                    Ok(()) if blocked => {
                        obj.toast(&gettext_f("{name} is blocked", &[("name", &name)]))
                    }
                    Ok(()) => obj.toast(&gettext_f("{name} is unblocked", &[("name", &name)])),
                    Err(e) => {
                        log::warn!("Error setting the block list of a user: {e:?}");
                        obj.toast(&if blocked {
                            gettext("Couldn't block the user")
                        } else {
                            gettext("Couldn't unblock the user")
                        });
                    }
                }
            }
        ));
    }

    fn confirm_report_spam(&self, user: &model::User) {
        let name = strings::user_display_name(user, true);
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Report Spam?"))
            .body(gettext_f(
                "Do you want to report spam from {name}?",
                &[("name", &name)],
            ))
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("report", &gettext("_Report")),
        ]);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("report", adw::ResponseAppearance::Destructive);
        dialog.choose(
            Some(self),
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = obj)]
                self,
                move |response| {
                    if response == "report" {
                        utils::spawn(async move { obj.report_spam().await });
                    }
                }
            ),
        );
    }

    /// Reports the chat: first with no option, which reports the spam of a
    /// chat with the action bar to report it, then with the option and the
    /// details that the server asks for, chosen by the user.
    async fn report_spam(&self) {
        let Some(chat_id) = self.chat().map(model::Chat::id) else {
            return;
        };
        let client_id = self.client_id();
        let mut option_id = String::new();
        let mut text = String::new();
        loop {
            let result = tdlib::functions::report_chat(
                chat_id,
                option_id.clone(),
                vec![],
                text.clone(),
                client_id,
            )
            .await;
            match result {
                Ok(ReportChatResult::Ok) => {
                    self.toast(&gettext("Thank you for your report"));
                    return;
                }
                Ok(ReportChatResult::OptionRequired(required)) => {
                    let options: Vec<_> = required
                        .options
                        .into_iter()
                        .map(|option| (option.id, option.text))
                        .collect();
                    match self.choose_report_option(&required.title, &options).await {
                        Some(id) => option_id = id,
                        None => return,
                    }
                }
                Ok(ReportChatResult::TextRequired(required)) => {
                    option_id = required.option_id;
                    match self.ask_report_text(required.is_optional).await {
                        Some(details) => text = details,
                        None => return,
                    }
                }
                // Only the messages of the chat can say what is wrong.
                Ok(ReportChatResult::MessagesRequired) => {
                    self.toast(&gettext("Choose the messages to report in the chat"));
                    return;
                }
                Err(e) => {
                    log::warn!("Error reporting a chat: {e:?}");
                    self.toast(&gettext("Couldn't report the chat"));
                    return;
                }
            }
        }
    }

    /// Asks which of the `options` (id, text) describes the problem; the
    /// responses are `option-<index>`.
    async fn choose_report_option(
        &self,
        title: &str,
        options: &[(String, String)],
    ) -> Option<String> {
        let dialog = adw::AlertDialog::builder()
            .heading(title)
            .prefer_wide_layout(false)
            .build();
        for (index, (_, text)) in options.iter().enumerate() {
            dialog.add_response(&format!("option-{index}"), text);
        }
        dialog.add_response("cancel", &gettext("_Cancel"));
        dialog.set_close_response("cancel");
        let response = dialog.choose_future(Some(self)).await;
        let index: usize = response.strip_prefix("option-")?.parse().ok()?;
        options.get(index).map(|(id, _)| id.clone())
    }

    /// Asks for the details of the report, which may be left empty if
    /// `is_optional`.
    async fn ask_report_text(&self, is_optional: bool) -> Option<String> {
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Report Details"))
            .body(gettext("Tell the moderators what is wrong."))
            .build();
        let entry = gtk::Entry::builder().activates_default(true).build();
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("send", &gettext("_Send"))]);
        dialog.set_default_response(Some("send"));
        dialog.set_close_response("cancel");
        if !is_optional {
            dialog.set_response_enabled("send", false);
            entry.connect_changed(clone!(
                #[weak]
                dialog,
                move |entry| {
                    dialog.set_response_enabled("send", !entry.text().trim().is_empty());
                }
            ));
        }
        (dialog.choose_future(Some(self)).await == "send").then(|| entry.text().trim().to_owned())
    }
}
