use std::cell::Cell;
use std::cell::RefCell;
use std::cell::RefMut;
use std::collections::BTreeMap;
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
        #[property(get, set)]
        pub(super) unread_chat_count: Cell<i32>,
        #[property(get, set)]
        pub(super) unread_message_count: Cell<i32>,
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
                }
            }
            None => self.insert_item(
                list,
                model::ChatListItem::new(chat, position),
                position.order,
            ),
        }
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
