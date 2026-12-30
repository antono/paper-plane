use std::cell::Cell;
use std::cell::RefCell;
use std::cell::RefMut;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::OnceLock;

use gettextrs::gettext;
use glib::clone;
use glib::Properties;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use crate::model;
use crate::types::ChatFolderId;
use crate::types::ChatId;
use crate::utils;

#[derive(Debug, Default, Clone, Copy, PartialEq, glib::Enum)]
#[enum_type(name = "ChatListType")]
pub(crate) enum ChatListType {
    #[default]
    Main,
    Archive,
    Folder,
}
impl From<ChatListType> for Option<tdlib::enums::ChatList> {
    fn from(list_type: ChatListType) -> Self {
        match list_type {
            ChatListType::Main => None,
            ChatListType::Archive => Some(tdlib::enums::ChatList::Archive),
            ChatListType::Folder => Some(tdlib::enums::ChatList::Folder(
                tdlib::types::ChatListFolder { chat_folder_id: 0 },
            )),
        }
    }
}

mod imp {
    use super::*;

    #[derive(Debug, Properties, Default)]
    #[properties(wrapper_type = super::ChatList)]
    pub(crate) struct ChatList {
        // order -> item
        pub(super) list: RefCell<BTreeMap<i64, model::ChatListItem>>,
        #[property(get, set, construct_only)]
        pub(super) session: glib::WeakRef<model::ClientStateSession>,
        #[property(get, set, construct_only)]
        pub(super) list_type: RefCell<model::BoxedChatListType>,
        #[property(get, set)]
        pub(super) icon: RefCell<String>,
        #[property(get, set)]
        pub(super) title: RefCell<String>,
        /// The number of chats of the list that show a badge
        /// ([`model::Chat::has_unread_badge`]), which is what the list
        /// shows as its counter.
        ///
        /// It is counted here and not taken from `updateUnreadChatCount`:
        /// TDLib counts a chat by its own unread count, which for a forum
        /// is not the one of its topics that the row of the forum shows,
        /// and does not count a chat that only has an unread mention. A
        /// counter and the rows beneath it that come from two sources
        /// disagree sooner or later.
        #[property(get)]
        pub(super) unread_chat_count: Cell<i32>,
        /// The chats of the list that show a badge.
        pub(super) unread_chats: RefCell<HashSet<ChatId>>,
        /// The handlers that follow the badges of the chats of the list.
        pub(super) badge_handlers: RefCell<HashMap<ChatId, glib::SignalHandlerId>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ChatList {
        const NAME: &'static str = "ChatList";
        type Type = super::ChatList;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for ChatList {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                Self::derived_properties()
                    .iter()
                    .cloned()
                    .chain(Some(
                        glib::ParamSpecUInt::builder("len").read_only().build(),
                    ))
                    .collect::<Vec<_>>()
            })
        }

        fn set_property(&self, id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            self.derived_set_property(id, value, pspec)
        }

        fn property(&self, id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "len" => self.obj().len().to_value(),
                _ => self.derived_property(id, pspec),
            }
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.obj()
                .connect_items_changed(|obj, _, _, _| obj.notify("len"));
        }
    }

    impl ListModelImpl for ChatList {
        fn item_type(&self) -> glib::Type {
            model::ChatListItem::static_type()
        }

        fn n_items(&self) -> u32 {
            self.list.borrow().len() as u32
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            self.list
                .borrow()
                .iter()
                .nth(position as usize)
                .map(|(_, c)| c.upcast_ref())
                .cloned()
        }
    }
}

glib::wrapper! {
    pub(crate) struct ChatList(ObjectSubclass<imp::ChatList>)
        @implements gio::ListModel;
}

impl ChatList {
    pub(crate) fn new(
        session: &model::ClientStateSession,
        list_type: tdlib::enums::ChatList,
    ) -> Self {
        glib::Object::builder()
            .property("session", session)
            .property("list-type", model::BoxedChatListType(list_type))
            .build()
    }

    pub(crate) fn len(&self) -> u32 {
        self.n_items()
    }

    pub(crate) fn fetch(&self) {
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                // The chats are loaded page by page, and the session can be
                // gone before the last page (quitting, logging out).
                let Some(client_id) = obj
                    .session()
                    .and_then(|session| session.client())
                    .map(|client| client.id())
                else {
                    return;
                };
                let result =
                    tdlib::functions::load_chats(Some(obj.list_type().0), 20, client_id).await;

                if let Err(err) = result {
                    // Error 404 means that all chats have been loaded
                    if err.code != 404 {
                        log::error!("Received an error for LoadChats: {}", err.code);
                    }
                } else {
                    obj.fetch();
                }
            }
        ));
    }

    pub(crate) fn update_chat_position(
        &self,
        chat: &model::Chat,
        position: &tdlib::types::ChatPosition,
    ) {
        let imp = self.imp();
        let mut list = imp.list.borrow_mut();

        match find_chat_item_position(&list, chat.id()) {
            Some((old_pos, old_order)) => {
                let item = list.remove(&old_order).unwrap();

                drop(list);
                self.items_changed(old_pos as u32, 1, 0);

                if position.order != 0 {
                    item.update(position);

                    self.insert_item(imp.list.borrow_mut(), item, position.order);
                } else {
                    self.unfollow_badge(chat);
                }
            }
            // A chat that is not in the list is told to leave it.
            None if position.order == 0 => {}
            None => {
                self.insert_item(
                    list,
                    model::ChatListItem::new(chat, position),
                    position.order,
                );
                self.follow_badge(chat);
            }
        }
    }

    /// Counts the chat, which joined the list, while it shows a badge.
    fn follow_badge(&self, chat: &model::Chat) {
        let handler = chat.connect_has_unread_badge_notify(clone!(
            #[weak(rename_to = obj)]
            self,
            move |chat| obj.count_badge(chat, true)
        ));
        self.imp()
            .badge_handlers
            .borrow_mut()
            .insert(chat.id(), handler);
        self.count_badge(chat, true);
    }

    /// Stops counting the chat, which left the list.
    fn unfollow_badge(&self, chat: &model::Chat) {
        if let Some(handler) = self.imp().badge_handlers.borrow_mut().remove(&chat.id()) {
            chat.disconnect(handler);
        }
        self.count_badge(chat, false);
    }

    /// Counts the chat among the ones with a badge, or not: `in_list` tells
    /// whether it is in the list.
    fn count_badge(&self, chat: &model::Chat, in_list: bool) {
        let imp = self.imp();
        let count = {
            let mut unread_chats = imp.unread_chats.borrow_mut();
            if in_list && chat.has_unread_badge() {
                unread_chats.insert(chat.id());
            } else {
                unread_chats.remove(&chat.id());
            }
            unread_chats.len() as i32
        };
        debug_assert_eq!(
            count as usize,
            self.chats_with_badge().len(),
            "the counter of a chat list is the number of its rows with a badge"
        );
        if self.unread_chat_count() != count {
            imp.unread_chat_count.set(count);
            self.notify_unread_chat_count();
        }
    }

    /// The chats of the list whose rows show a badge, in the order of the
    /// list.
    pub(crate) fn chats_with_badge(&self) -> Vec<model::Chat> {
        self.imp()
            .list
            .borrow()
            .values()
            .filter_map(|item| item.chat())
            .filter(model::Chat::has_unread_badge)
            .collect()
    }

    fn insert_item(
        &self,
        mut list: RefMut<BTreeMap<i64, model::ChatListItem>>,
        item: model::ChatListItem,
        order: i64,
    ) {
        let client_id = item.chat().unwrap().id();

        // Invert the sign to have a descending order
        list.insert(-order, item);

        let position = find_chat_item_position(&list, client_id).unwrap().0;

        drop(list);
        self.items_changed(position as u32, 0, 1);
    }

    /// The identifier of the TDLib client of the session.
    fn client_id(&self) -> anyhow::Result<i32> {
        self.session()
            .and_then(|session| session.client())
            .map(|client| client.id())
            .ok_or_else(|| anyhow::Error::msg("The session of the chat list is closed"))
    }

    /// The identifier of the chat folder, an error for the main chat list
    /// and the archive.
    fn folder_id(&self) -> anyhow::Result<ChatFolderId> {
        match self.list_type().0 {
            tdlib::enums::ChatList::Folder(data) => Ok(data.chat_folder_id),
            _ => Err(anyhow::Error::msg(gettext("Only folders can be edited."))),
        }
    }

    /// Whether the chat is in this chat list.
    pub(crate) fn contains_chat(&self, chat_id: ChatId) -> bool {
        find_chat_item_position(&self.imp().list.borrow_mut(), chat_id).is_some()
    }

    pub(crate) async fn delete(&self) -> anyhow::Result<()> {
        let chat_folder_id = self
            .folder_id()
            .map_err(|_| anyhow::Error::msg(gettext("Only folders can be deleted.")))?;
        tdlib::functions::delete_chat_folder(chat_folder_id, Vec::new(), self.client_id()?)
            .await
            .map_err(|e| anyhow::Error::msg(e.message))
    }

    /// The settings of the chat folder: name, icon, chats.
    pub(crate) async fn chat_folder(&self) -> anyhow::Result<tdlib::types::ChatFolder> {
        let tdlib::enums::ChatFolder::ChatFolder(folder) =
            tdlib::functions::get_chat_folder(self.folder_id()?, self.client_id()?)
                .await
                .map_err(|e| anyhow::Error::msg(e.message))?;
        Ok(folder)
    }

    /// Saves the settings of the chat folder.
    pub(crate) async fn edit_chat_folder(
        &self,
        folder: tdlib::types::ChatFolder,
    ) -> anyhow::Result<()> {
        tdlib::functions::edit_chat_folder(self.folder_id()?, folder, self.client_id()?)
            .await
            .map(|_| ())
            .map_err(|e| anyhow::Error::msg(e.message))
    }

    /// Adds the chat to the chat folder or removes it from there.
    pub(crate) async fn set_chat_included(
        &self,
        chat_id: ChatId,
        included: bool,
    ) -> anyhow::Result<()> {
        let mut folder = self.chat_folder().await?;
        set_chat_included(&mut folder, chat_id, included);
        self.edit_chat_folder(folder).await
    }
}

/// Puts the chat into the always included chats of the folder, or takes it
/// out of the included and pinned ones and excludes it, so that it is not
/// in the folder even if its type is (as Telegram Desktop does).
pub(crate) fn set_chat_included(
    folder: &mut tdlib::types::ChatFolder,
    chat_id: ChatId,
    included: bool,
) {
    if included {
        folder.excluded_chat_ids.retain(|id| *id != chat_id);
        if !folder.pinned_chat_ids.contains(&chat_id)
            && !folder.included_chat_ids.contains(&chat_id)
        {
            folder.included_chat_ids.push(chat_id);
        }
    } else {
        folder.pinned_chat_ids.retain(|id| *id != chat_id);
        folder.included_chat_ids.retain(|id| *id != chat_id);
        if !folder.excluded_chat_ids.contains(&chat_id) {
            folder.excluded_chat_ids.push(chat_id);
        }
    }
}

fn find_chat_item_position(
    list: &RefMut<BTreeMap<i64, model::ChatListItem>>,
    chat_id: ChatId,
) -> Option<(usize, i64)> {
    list.iter()
        .enumerate()
        .find(|(_, (_, item))| item.chat().unwrap().id() == chat_id)
        .map(|(pos, (order, _))| (pos, *order))
}

#[cfg(test)]
mod folder_tests {
    use super::*;

    #[test]
    fn chats_are_added_to_and_removed_from_folders() {
        let mut folder = tdlib::types::ChatFolder {
            pinned_chat_ids: vec![1],
            included_chat_ids: vec![2],
            excluded_chat_ids: vec![3],
            ..Default::default()
        };

        // An excluded chat is included again, once.
        set_chat_included(&mut folder, 3, true);
        set_chat_included(&mut folder, 3, true);
        assert_eq!(folder.included_chat_ids, [2, 3]);
        assert!(folder.excluded_chat_ids.is_empty());

        // A pinned chat stays pinned and is not listed twice.
        set_chat_included(&mut folder, 1, true);
        assert_eq!(folder.pinned_chat_ids, [1]);
        assert_eq!(folder.included_chat_ids, [2, 3]);

        // Removed chats leave the pinned and included ones and are
        // excluded, so that a type of chats in the folder does not bring
        // them back.
        set_chat_included(&mut folder, 1, false);
        set_chat_included(&mut folder, 2, false);
        set_chat_included(&mut folder, 2, false);
        assert!(folder.pinned_chat_ids.is_empty());
        assert_eq!(folder.included_chat_ids, [3]);
        assert_eq!(folder.excluded_chat_ids, [1, 2]);
    }
}

#[cfg(test)]
mod tests {
    use tdlib::enums;
    use tdlib::types;

    use super::*;
    use crate::model::test_support::*;

    const FOLDER: ChatFolderId = 7;

    fn folder() -> enums::ChatList {
        enums::ChatList::Folder(types::ChatListFolder {
            chat_folder_id: FOLDER,
        })
    }

    fn set_position(session: &model::ClientStateSession, chat_id: ChatId, order: i64) {
        session.handle_update(enums::Update::ChatPosition(types::UpdateChatPosition {
            chat_id,
            position: types::ChatPosition {
                list: folder(),
                order,
                is_pinned: false,
                source: None,
            },
        }));
    }

    fn set_unread_count(session: &model::ClientStateSession, chat_id: ChatId, unread_count: i32) {
        session.handle_update(enums::Update::ChatReadInbox(types::UpdateChatReadInbox {
            chat_id,
            last_read_inbox_message_id: 0,
            unread_count,
        }));
    }

    fn badges(list: &ChatList) -> Vec<ChatId> {
        list.chats_with_badge()
            .iter()
            .map(model::Chat::id)
            .collect()
    }

    /// The counter of a chat list is the number of its chats that show a
    /// badge, whatever TDLib counts: unread messages, a mark as unread, an
    /// unread mention, and for a forum the unread messages of its topics.
    #[test]
    fn the_counter_is_the_number_of_chats_with_a_badge() {
        isolated(|| {
            let session = session();
            for (chat_id, user_id) in [(1, 41), (2, 42), (3, 43)] {
                add_user(&session, user_id);
                add_private_chat(&session, chat_id, user_id, "Somebody");
                set_position(&session, chat_id, 10 + chat_id);
            }
            let forum = add_forum_chat(&session, -100);
            set_position(&session, -100, 20);
            let list = session.chat_folder_list().get_or_create(FOLDER);
            assert_eq!(list.len(), 4);
            assert_eq!(list.unread_chat_count(), 0);

            // The count of TDLib is not the counter.
            session.handle_update(enums::Update::UnreadChatCount(
                types::UpdateUnreadChatCount {
                    chat_list: folder(),
                    total_count: 4,
                    unread_count: 3,
                    unread_unmuted_count: 3,
                    marked_as_unread_count: 0,
                    marked_as_unread_unmuted_count: 0,
                },
            ));
            assert_eq!(list.unread_chat_count(), 0);

            set_unread_count(&session, 1, 5);
            session.handle_update(enums::Update::ChatIsMarkedAsUnread(
                types::UpdateChatIsMarkedAsUnread {
                    chat_id: 2,
                    is_marked_as_unread: true,
                },
            ));
            session.handle_update(enums::Update::ChatUnreadMentionCount(
                types::UpdateChatUnreadMentionCount {
                    chat_id: 3,
                    unread_mention_count: 1,
                },
            ));
            assert_eq!(list.unread_chat_count(), 3);
            assert_eq!(badges(&list), [3, 2, 1]);

            // TDLib counts unread messages in the forum: until its topics
            // are loaded, the forum shows them and is counted.
            set_unread_count(&session, -100, 7);
            assert_eq!(list.unread_chat_count(), 4);
            // All its topics are read: no badge, and not counted.
            let topics = forum.forum_topics().unwrap();
            topics.set_has_more(false);
            topics.upsert(forum_topic(-100, 1, "General", 10, true));
            assert!(!forum.has_unread_badge());
            assert_eq!(list.unread_chat_count(), 3);
            // An unread topic brings the badge back.
            let mut news = forum_topic(-100, 2, "News", 30, false);
            news.unread_count = 2;
            topics.upsert(news);
            assert_eq!(list.unread_chat_count(), 4);
            assert_eq!(badges(&list), [-100, 3, 2, 1]);

            // A chat that moves in the list is counted once, and one that
            // is read or leaves the list is not counted.
            set_position(&session, 1, 30);
            assert_eq!(list.unread_chat_count(), 4);
            set_unread_count(&session, 1, 0);
            assert_eq!(list.unread_chat_count(), 3);
            set_position(&session, 2, 0);
            assert_eq!(list.unread_chat_count(), 2);
            assert_eq!(badges(&list), [-100, 3]);
            // Its badge is not followed any more.
            set_unread_count(&session, 2, 4);
            assert_eq!(list.unread_chat_count(), 2);

            // The other lists count their own chats.
            assert_eq!(session.main_chat_list().unread_chat_count(), 0);
        });
    }

    /// A chat told to leave a list it is not in does not join it.
    #[test]
    fn a_chat_that_leaves_a_list_it_is_not_in_is_not_added() {
        isolated(|| {
            let session = session();
            add_user(&session, 41);
            add_private_chat(&session, 1, 41, "Somebody");
            set_unread_count(&session, 1, 5);
            set_position(&session, 1, 0);
            let list = session.chat_folder_list().get_or_create(FOLDER);
            assert_eq!(list.len(), 0);
            assert_eq!(list.unread_chat_count(), 0);
        });
    }
}
