//! The pinned messages of a chat, newest first.
//!
//! They are loaded with `searchChatMessages` and the pinned filter when they
//! are first needed, and then followed with `updateMessageIsPinned` and the
//! deletions of messages.

use std::cell::Cell;
use std::cell::RefCell;
use std::sync::OnceLock;

use glib::clone;
use glib::subclass::Signal;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use crate::model;
use crate::types::MessageId;
use crate::utils;

/// How many pinned messages are asked for at once.
const PAGE_SIZE: i32 = 100;
/// How many pages are loaded at most: the official clients don't show more
/// pinned messages either.
const MAX_PAGES: usize = 10;

mod imp {
    use super::*;

    #[derive(Debug, Default)]
    pub(crate) struct PinnedMessages {
        pub(super) chat: glib::WeakRef<model::Chat>,
        /// The pinned messages, newest first.
        pub(super) messages: RefCell<Vec<model::Message>>,
        pub(super) is_loaded: Cell<bool>,
        pub(super) is_loading: Cell<bool>,
        /// Whether the pinned messages changed while they were loading, so
        /// that the load may have missed it and is done again.
        pub(super) changed_while_loading: Cell<bool>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PinnedMessages {
        const NAME: &'static str = "PinnedMessages";
        type Type = super::PinnedMessages;
    }

    impl ObjectImpl for PinnedMessages {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| vec![Signal::builder("changed").build()])
        }
    }
}

glib::wrapper! {
    pub(crate) struct PinnedMessages(ObjectSubclass<imp::PinnedMessages>);
}

impl PinnedMessages {
    pub(crate) fn new(chat: &model::Chat) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().chat.set(Some(chat));
        obj
    }

    /// The pinned messages, newest first. Empty until they are loaded.
    pub(crate) fn messages(&self) -> Vec<model::Message> {
        self.imp().messages.borrow().clone()
    }

    pub(crate) fn len(&self) -> usize {
        self.imp().messages.borrow().len()
    }

    /// The newest pinned message, the one shown by default.
    pub(crate) fn top(&self) -> Option<model::Message> {
        self.imp().messages.borrow().first().cloned()
    }

    pub(crate) fn connect_changed<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_local("changed", true, move |values| {
            f(&values[0].get::<Self>().unwrap());
            None
        })
    }

    /// Loads the pinned messages again, keeping the known ones meanwhile:
    /// TDLib may not have told about all the changes while the chat was not
    /// open.
    pub(crate) fn reload(&self) {
        let imp = self.imp();
        if imp.is_loading.get() {
            return;
        }
        imp.is_loaded.set(false);
        self.load();
    }

    /// Loads the pinned messages, if they are not loaded or loading yet.
    pub(crate) fn load(&self) {
        let imp = self.imp();
        if imp.is_loaded.get() || imp.is_loading.get() {
            return;
        }
        imp.is_loading.set(true);
        imp.changed_while_loading.set(false);

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let result = obj.fetch().await;
                let imp = obj.imp();
                imp.is_loading.set(false);
                match result {
                    Ok(messages) => {
                        imp.messages.replace(messages);
                        imp.is_loaded.set(true);
                        obj.emit_by_name::<()>("changed", &[]);
                        if imp.changed_while_loading.get() {
                            imp.is_loaded.set(false);
                            obj.load();
                        }
                    }
                    Err(e) => log::warn!("Could not load the pinned messages: {e:?}"),
                }
            }
        ));
    }

    async fn fetch(&self) -> Result<Vec<model::Message>, tdlib::types::Error> {
        let Some(chat) = self.imp().chat.upgrade() else {
            return Ok(Vec::new());
        };
        let mut messages = Vec::new();
        let mut from_id = 0;
        for _ in 0..MAX_PAGES {
            let page = chat
                .search_filtered_messages(
                    tdlib::enums::SearchMessagesFilter::Pinned,
                    "",
                    from_id,
                    PAGE_SIZE,
                )
                .await?;
            messages.extend(page.messages);
            from_id = page.next_from_message_id;
            if from_id == 0 {
                break;
            }
        }
        let mut ids: Vec<MessageId> = Vec::new();
        messages.retain(|m| {
            let new = !ids.contains(&m.id());
            ids.push(m.id());
            new
        });
        messages.sort_by_key(|m| std::cmp::Reverse(m.id()));
        Ok(messages)
    }

    /// Follows `updateMessageIsPinned`.
    pub(crate) fn handle_is_pinned(&self, message_id: MessageId, is_pinned: bool) {
        let imp = self.imp();
        if imp.is_loading.get() {
            imp.changed_while_loading.set(true);
            return;
        }
        if !imp.is_loaded.get() {
            return;
        }

        if !is_pinned {
            self.remove(&[message_id]);
            return;
        }
        if imp.messages.borrow().iter().any(|m| m.id() == message_id) {
            return;
        }
        let Some(chat) = imp.chat.upgrade() else {
            return;
        };
        if let Some(message) = chat.message(message_id) {
            self.insert(message);
            return;
        }
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let Ok(client_id) = chat.client_id() else {
                    return;
                };
                match tdlib::functions::get_message(chat.id(), message_id, client_id).await {
                    Ok(tdlib::enums::Message::Message(data)) => {
                        let message = chat.insert_message(data);
                        if message.is_pinned() {
                            obj.insert(message);
                        }
                    }
                    Err(e) => log::warn!("Could not get the pinned message: {e:?}"),
                }
            }
        ));
    }

    /// Forgets the deleted messages.
    pub(crate) fn handle_deleted(&self, ids: &[MessageId]) {
        if self.imp().is_loading.get() {
            self.imp().changed_while_loading.set(true);
        }
        self.remove(ids);
    }

    fn insert(&self, message: model::Message) {
        {
            let mut messages = self.imp().messages.borrow_mut();
            if messages.iter().any(|m| m.id() == message.id()) {
                return;
            }
            let position = insertion_position(
                &messages.iter().map(|m| m.id()).collect::<Vec<_>>(),
                message.id(),
            );
            messages.insert(position, message);
        }
        self.emit_by_name::<()>("changed", &[]);
    }

    fn remove(&self, ids: &[MessageId]) {
        let removed = {
            let mut messages = self.imp().messages.borrow_mut();
            let before = messages.len();
            messages.retain(|m| !ids.contains(&m.id()));
            before != messages.len()
        };
        if removed {
            self.emit_by_name::<()>("changed", &[]);
        }
    }
}

/// Where a message with the id `id` goes among the ids `ids`, newest first.
fn insertion_position(ids: &[MessageId], id: MessageId) -> usize {
    ids.iter()
        .position(|other| *other < id)
        .unwrap_or(ids.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_messages_stay_newest_first() {
        assert_eq!(insertion_position(&[], 137), 0);
        assert_eq!(insertion_position(&[300, 200, 100], 400), 0);
        assert_eq!(insertion_position(&[300, 200, 100], 137), 2);
        assert_eq!(insertion_position(&[300, 200, 100], 50), 3);
    }
}
