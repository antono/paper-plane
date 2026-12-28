//! The topics of a forum supergroup.
//!
//! A forum is a supergroup whose messages are split into topics, which the
//! official clients show as separate conversations. Every message of a forum
//! belongs to one topic, and the "General" topic collects the messages that
//! were not sent to another one.

use std::cell::Cell;
use std::cell::OnceCell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::collections::HashSet;
use std::time::Duration;

use gio::prelude::*;
use gio::subclass::prelude::*;
use glib::clone;
use glib::Properties;
use gtk::gio;
use gtk::glib;

use crate::model;
use crate::types::MessageId;

/// The number of topics requested at once.
const PAGE_SIZE: i32 = 100;

/// The first and the longest wait before the topics are asked for again
/// after an error.
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(300);

mod imp {
    use super::*;

    #[derive(Debug, Properties, Default)]
    #[properties(wrapper_type = super::ForumTopic)]
    pub(crate) struct ForumTopic {
        #[property(get, set, construct_only)]
        pub(super) chat: glib::WeakRef<model::Chat>,
        #[property(get, set, construct_only)]
        pub(super) id: OnceCell<i32>,
        #[property(get)]
        pub(super) name: RefCell<String>,
        /// The color of the icon of the topic, in the RGB24 format.
        #[property(get)]
        pub(super) icon_color: Cell<i32>,
        /// The custom emoji of the icon of the topic, 0 if it has none.
        #[property(get)]
        pub(super) icon_custom_emoji_id: Cell<i64>,
        #[property(get)]
        pub(super) is_general: Cell<bool>,
        #[property(get)]
        pub(super) is_closed: Cell<bool>,
        #[property(get)]
        pub(super) is_hidden: Cell<bool>,
        #[property(get)]
        pub(super) is_pinned: Cell<bool>,
        /// The position of the topic in the list: the topics are sorted by
        /// descending order.
        #[property(get)]
        pub(super) order: Cell<i64>,
        #[property(get)]
        pub(super) unread_count: Cell<i32>,
        /// The number of unread messages of the topic that mention the user:
        /// the larger of the count TDLib reports and the number of such
        /// messages found by [`ForumTopicList::sync_mentions`].
        #[property(get)]
        pub(super) unread_mention_count: Cell<i32>,
        /// The unread mention count reported by TDLib.
        pub(super) reported_mention_count: Cell<i32>,
        /// The unread mentions found in the topic by a search of the chat.
        pub(super) found_mention_count: Cell<i32>,
        #[property(get)]
        pub(super) last_read_inbox_message_id: Cell<MessageId>,
        #[property(get)]
        pub(super) last_read_outbox_message_id: Cell<MessageId>,
        #[property(get)]
        pub(super) last_message: RefCell<Option<model::Message>>,
        #[property(get)]
        pub(super) draft_message: RefCell<Option<model::BoxedDraftMessage>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ForumTopic {
        const NAME: &'static str = "ForumTopic";
        type Type = super::ForumTopic;
    }

    #[glib::derived_properties]
    impl ObjectImpl for ForumTopic {}
}

glib::wrapper! {
    pub(crate) struct ForumTopic(ObjectSubclass<imp::ForumTopic>);
}

impl ForumTopic {
    pub(crate) fn new(chat: &model::Chat, td_topic: tdlib::types::ForumTopic) -> Self {
        let obj: Self = glib::Object::builder()
            .property("chat", chat)
            .property("id", td_topic.info.forum_topic_id)
            .build();
        obj.update(td_topic);
        obj
    }

    /// The topic of the messages of this topic in TDLib requests.
    pub(crate) fn message_topic(&self) -> tdlib::enums::MessageTopic {
        tdlib::enums::MessageTopic::Forum(tdlib::types::MessageTopicForum {
            forum_topic_id: self.id(),
        })
    }

    /// Whether `message` belongs to this topic.
    ///
    /// The messages that are not sent to a topic belong to the General one.
    pub(crate) fn contains(&self, message: &model::Message) -> bool {
        let topic_id = message.topic_id();
        topic_id == self.id() || (topic_id == 0 && self.is_general())
    }

    /// Replaces the state of the topic with the one of `td_topic`.
    pub(crate) fn update(&self, td_topic: tdlib::types::ForumTopic) {
        self.update_info(td_topic.info);

        let last_message = td_topic.last_message.and_then(|message| {
            let chat = self.chat()?;
            Some(chat.insert_message(message))
        });
        if self.last_message() != last_message {
            self.imp().last_message.replace(last_message);
            self.notify_last_message();
        }

        self.set_order(td_topic.order);
        self.set_unread_count(td_topic.unread_count);
        self.set_read_state(
            td_topic.is_pinned,
            td_topic.last_read_inbox_message_id,
            td_topic.last_read_outbox_message_id,
            td_topic.unread_mention_count,
            td_topic.draft_message,
        );
    }

    /// Updates the name, icon and flags of the topic.
    pub(crate) fn update_info(&self, info: tdlib::types::ForumTopicInfo) {
        let imp = self.imp();

        if *imp.name.borrow() != info.name {
            imp.name.replace(info.name);
            self.notify_name();
        }
        if self.icon_color() != info.icon.color {
            imp.icon_color.set(info.icon.color);
            self.notify_icon_color();
        }
        if self.icon_custom_emoji_id() != info.icon.custom_emoji_id {
            imp.icon_custom_emoji_id.set(info.icon.custom_emoji_id);
            self.notify_icon_custom_emoji_id();
        }
        if self.is_general() != info.is_general {
            imp.is_general.set(info.is_general);
            self.notify_is_general();
        }
        if self.is_closed() != info.is_closed {
            imp.is_closed.set(info.is_closed);
            self.notify_is_closed();
        }
        if self.is_hidden() != info.is_hidden {
            imp.is_hidden.set(info.is_hidden);
            self.notify_is_hidden();
        }
    }

    /// Applies an `updateForumTopic`. It carries no unread count, which is
    /// refreshed by the topic list (see [`ForumTopicList::handle_update`]).
    pub(crate) fn handle_update(&self, update: tdlib::types::UpdateForumTopic) {
        self.set_read_state(
            update.is_pinned,
            update.last_read_inbox_message_id,
            update.last_read_outbox_message_id,
            update.unread_mention_count,
            update.draft_message,
        );
    }

    fn set_read_state(
        &self,
        is_pinned: bool,
        last_read_inbox_message_id: MessageId,
        last_read_outbox_message_id: MessageId,
        unread_mention_count: i32,
        draft_message: Option<tdlib::types::DraftMessage>,
    ) {
        let imp = self.imp();

        if self.is_pinned() != is_pinned {
            imp.is_pinned.set(is_pinned);
            self.notify_is_pinned();
        }
        if self.last_read_inbox_message_id() != last_read_inbox_message_id {
            imp.last_read_inbox_message_id
                .set(last_read_inbox_message_id);
            self.notify_last_read_inbox_message_id();
        }
        if self.last_read_outbox_message_id() != last_read_outbox_message_id {
            imp.last_read_outbox_message_id
                .set(last_read_outbox_message_id);
            self.notify_last_read_outbox_message_id();
        }
        imp.reported_mention_count.set(unread_mention_count);
        self.update_unread_mention_count();
        let draft_message = draft_message.map(model::BoxedDraftMessage);
        if self.draft_message() != draft_message {
            imp.draft_message.replace(draft_message);
            self.notify_draft_message();
        }
    }

    /// Sets the number of unread mentions found in the topic by a search of
    /// the chat.
    pub(crate) fn set_found_mention_count(&self, count: i32) {
        self.imp().found_mention_count.set(count);
        self.update_unread_mention_count();
    }

    /// TDLib replaces a topic with the one the server sends, whose mention
    /// count may lag behind the mentions of the chat, so the mentions found
    /// in the topic count too.
    fn update_unread_mention_count(&self) {
        let imp = self.imp();
        let count = imp
            .reported_mention_count
            .get()
            .max(imp.found_mention_count.get());
        if self.unread_mention_count() != count {
            imp.unread_mention_count.set(count);
            self.notify_unread_mention_count();
        }
    }

    fn set_order(&self, order: i64) {
        if self.order() != order {
            self.imp().order.set(order);
            self.notify_order();
        }
    }

    fn set_unread_count(&self, unread_count: i32) {
        if self.unread_count() != unread_count {
            self.imp().unread_count.set(unread_count);
            self.notify_unread_count();
        }
    }
}

/// Whether `a` comes before `b` in the topic list.
fn sorts_before(a: &ForumTopic, b: &ForumTopic) -> bool {
    (a.order(), a.id()) > (b.order(), b.id())
}

mod list_imp {
    use super::*;

    #[derive(Debug, Default)]
    pub(crate) struct ForumTopicList {
        pub(super) chat: glib::WeakRef<model::Chat>,
        /// The topics, sorted by descending order.
        pub(super) list: RefCell<Vec<ForumTopic>>,
        pub(super) is_loading: Cell<bool>,
        pub(super) has_more: Cell<bool>,
        pub(super) next_offset: Cell<(i32, MessageId, i32)>,
        /// The unread mentions of the chat by topic id, 0 for the messages
        /// without a topic, as last found by `sync_mentions`.
        pub(super) mentions: RefCell<HashMap<i32, i32>>,
        pub(super) is_syncing_mentions: Cell<bool>,
        pub(super) needs_mention_sync: Cell<bool>,
        /// Whether `load_all` is loading the pages of topics.
        pub(super) is_loading_all: Cell<bool>,
        /// The topics that the pages loaded so far brought.
        pub(super) paged: RefCell<HashSet<i32>>,
        /// Whether `reload` is fetching the pages of topics again.
        pub(super) is_reloading: Cell<bool>,
        /// Another `reload` was asked for while one was running.
        pub(super) needs_reload: Cell<bool>,
        /// The topics being fetched again by `refresh`.
        pub(super) refreshing: RefCell<HashSet<i32>>,
        /// The topics to fetch again once their running refresh is over, as
        /// it may have missed a change, e.g. another new message.
        pub(super) needs_refresh: RefCell<HashSet<i32>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ForumTopicList {
        const NAME: &'static str = "ForumTopicList";
        type Type = super::ForumTopicList;
        type Interfaces = (gio::ListModel,);
    }

    impl ObjectImpl for ForumTopicList {}

    impl ListModelImpl for ForumTopicList {
        fn item_type(&self) -> glib::Type {
            ForumTopic::static_type()
        }

        fn n_items(&self) -> u32 {
            self.list.borrow().len() as u32
        }

        fn item(&self, position: u32) -> Option<glib::Object> {
            self.list
                .borrow()
                .get(position as usize)
                .map(|topic| topic.clone().upcast())
        }
    }
}

glib::wrapper! {
    /// The topics of a forum, sorted as in the official clients. They are
    /// fetched page by page with [`ForumTopicList::load_more`].
    pub(crate) struct ForumTopicList(ObjectSubclass<list_imp::ForumTopicList>)
        @implements gio::ListModel;
}

impl ForumTopicList {
    pub(crate) fn new(chat: &model::Chat) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().chat.set(Some(chat));
        obj.imp().has_more.set(true);
        // The list lives as long as the chat, which owns it.
        chat.connect_unread_mention_count_notify(clone!(
            #[weak]
            obj,
            move |_| obj.sync_mentions()
        ));
        obj
    }

    /// The topic with the id `id`, if it was loaded.
    pub(crate) fn topic(&self, id: i32) -> Option<ForumTopic> {
        self.imp()
            .list
            .borrow()
            .iter()
            .find(|topic| topic.id() == id)
            .cloned()
    }

    /// The loaded topic that `message` belongs to.
    pub(crate) fn topic_of_message(&self, message: &model::Message) -> Option<ForumTopic> {
        self.imp()
            .list
            .borrow()
            .iter()
            .find(|topic| topic.contains(message))
            .cloned()
    }

    pub(crate) fn has_more(&self) -> bool {
        self.imp().has_more.get()
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.imp().is_loading.get()
    }

    /// The unread messages of all topics, or `None` while some topics are
    /// not loaded yet.
    pub(crate) fn total_unread_count(&self) -> Option<i32> {
        if self.has_more() {
            return None;
        }
        Some(
            self.imp()
                .list
                .borrow()
                .iter()
                .map(ForumTopic::unread_count)
                .sum(),
        )
    }

    /// Updates the unread count of the chat, which follows the topics.
    fn update_chat_unread_count(&self) {
        if let Some(chat) = self.imp().chat.upgrade() {
            chat.update_unread_count();
        }
    }

    /// Loads all the pages of topics in the background.
    ///
    /// The unread count of a forum is the one of its topics, so a list that
    /// has some topics is always completed: an error (e.g. "Too Many
    /// Requests" of a flood wait) is tried again, later and later, instead
    /// of leaving the forum with the unread count of TDLib for good.
    pub(crate) fn load_all(&self) {
        self.load_all_after(Duration::ZERO);
    }

    fn load_all_after(&self, delay: Duration) {
        let imp = self.imp();
        if !self.has_more() || imp.is_loading_all.replace(true) {
            return;
        }
        let obj = self.downgrade();
        crate::utils::spawn(async move {
            let mut delay = delay;
            let mut retry = RETRY_MIN;
            loop {
                if !delay.is_zero() {
                    glib::timeout_future(delay).await;
                    delay = Duration::ZERO;
                }
                let Some(list) = obj.upgrade() else {
                    return;
                };
                if !list.has_more() {
                    break;
                }
                // A page that the topic list is loading on scroll.
                if list.is_loading() {
                    drop(list);
                    glib::timeout_future(Duration::from_millis(100)).await;
                    continue;
                }
                match list.load_more().await {
                    Ok(_) => retry = RETRY_MIN,
                    Err(e) => {
                        log::warn!("Couldn't load the forum topics, trying again: {e:?}");
                        delay = retry_delay(&e, retry);
                        retry = (retry * 2).min(RETRY_MAX);
                    }
                }
            }
            if let Some(list) = obj.upgrade() {
                list.imp().is_loading_all.set(false);
            }
        });
    }

    /// Requests the page of topics after `offset`.
    async fn request_page(
        &self,
        offset: (i32, MessageId, i32),
    ) -> Result<tdlib::types::ForumTopics, tdlib::types::Error> {
        let chat = self
            .imp()
            .chat
            .upgrade()
            .ok_or_else(|| tdlib::types::Error {
                code: 500,
                message: "The chat of the forum topics is gone".to_owned(),
            })?;
        let client_id = chat.client_id()?;
        let (offset_date, offset_message_id, offset_topic_id) = offset;

        let tdlib::enums::ForumTopics::ForumTopics(page) = tdlib::functions::get_forum_topics(
            chat.id(),
            String::new(),
            // All topics, whatever their icon, open or closed.
            #[cfg(tdlib_1_8_71)]
            0,
            #[cfg(tdlib_1_8_71)]
            false,
            #[cfg(tdlib_1_8_71)]
            false,
            offset_date,
            offset_message_id,
            offset_topic_id,
            PAGE_SIZE,
            client_id,
        )
        .await?;
        Ok(page)
    }

    /// Fetches all the topics again, when their unread counts may have
    /// changed without an update that tells which topic changed, e.g. after
    /// messages that TDLib skipped (see [`model::Chat::handle_update`]).
    ///
    /// The topics are fetched once at a time: a reload asked for meanwhile
    /// makes one more.
    pub(crate) fn reload(&self) {
        let imp = self.imp();
        if self.has_more() {
            // The pages that are still to load bring the news.
            self.load_all();
            return;
        }
        if imp.is_reloading.replace(true) {
            imp.needs_reload.set(true);
            return;
        }
        let obj = self.downgrade();
        crate::utils::spawn(async move {
            let mut offset = (0, 0, 0);
            let mut seen = HashSet::new();
            loop {
                let Some(list) = obj.upgrade() else {
                    return;
                };
                let page = match list.request_page(offset).await {
                    Ok(page) => page,
                    Err(e) => {
                        log::warn!("Couldn't reload the forum topics: {e:?}");
                        break;
                    }
                };
                offset = (
                    page.next_offset_date,
                    page.next_offset_message_id,
                    page.next_offset_forum_topic_id,
                );
                let new_topics = page
                    .topics
                    .iter()
                    .filter(|topic| seen.insert(topic.info.forum_topic_id))
                    .count();
                let has_more =
                    has_more_after(page.topics.len(), new_topics, seen.len(), page.total_count);
                for td_topic in page.topics {
                    list.upsert(td_topic);
                }
                if !has_more {
                    break;
                }
            }
            if let Some(list) = obj.upgrade() {
                let imp = list.imp();
                imp.is_reloading.set(false);
                if imp.needs_reload.replace(false) {
                    list.reload();
                }
            }
        });
    }

    /// Loads the next page of topics. Returns whether more topics can be
    /// loaded.
    pub(crate) async fn load_more(&self) -> Result<bool, tdlib::types::Error> {
        let imp = self.imp();

        if !imp.has_more.get() || imp.is_loading.get() {
            return Ok(imp.has_more.get());
        }
        if imp.chat.upgrade().is_none() {
            return Ok(false);
        }

        imp.is_loading.set(true);
        let result = self.request_page(imp.next_offset.get()).await;
        imp.is_loading.set(false);

        let page = match result {
            Ok(page) => page,
            Err(e) => {
                // Whoever asked for the page, the topics are completed.
                self.load_all_after(retry_delay(&e, RETRY_MIN));
                return Err(e);
            }
        };

        imp.next_offset.set((
            page.next_offset_date,
            page.next_offset_message_id,
            page.next_offset_forum_topic_id,
        ));
        let (new_topics, loaded) = {
            let mut paged = imp.paged.borrow_mut();
            let new_topics = page
                .topics
                .iter()
                .filter(|topic| paged.insert(topic.info.forum_topic_id))
                .count();
            (new_topics, paged.len())
        };
        let has_more = has_more_after(page.topics.len(), new_topics, loaded, page.total_count);
        imp.has_more.set(has_more);

        let is_first_page = imp.list.borrow().is_empty();
        for td_topic in page.topics {
            self.upsert(td_topic);
        }
        if is_first_page {
            self.sync_mentions();
        }
        self.update_chat_unread_count();
        if has_more {
            // Whoever asked for the page, the topics are completed: the
            // unread count of the forum is theirs.
            self.load_all();
        }

        Ok(has_more)
    }

    /// Adds the topic, or updates it when it is already in the list, and
    /// keeps the list sorted.
    pub(crate) fn upsert(&self, td_topic: tdlib::types::ForumTopic) -> Option<ForumTopic> {
        let imp = self.imp();
        let chat = imp.chat.upgrade()?;

        let id = td_topic.info.forum_topic_id;
        let position = imp.list.borrow().iter().position(|t| t.id() == id);

        let topic = match position {
            Some(position) => {
                let topic = imp.list.borrow_mut().remove(position);
                topic.update(td_topic);
                self.insert_sorted(topic.clone(), Some(position as u32));
                topic
            }
            None => {
                let topic = ForumTopic::new(&chat, td_topic);
                topic.set_found_mention_count(self.found_mention_count(&topic));
                self.insert_sorted(topic.clone(), None);
                topic
            }
        };
        self.update_chat_unread_count();

        Some(topic)
    }

    /// Inserts `topic` at its sorted position. `removed_from` is the position
    /// that the topic was just removed from, without notifying it yet.
    fn insert_sorted(&self, topic: ForumTopic, removed_from: Option<u32>) {
        let imp = self.imp();

        let position = {
            let list = imp.list.borrow();
            list.iter()
                .position(|other| sorts_before(&topic, other))
                .unwrap_or(list.len()) as u32
        };
        imp.list.borrow_mut().insert(position as usize, topic);

        match removed_from {
            Some(old) if old == position => {}
            // The list is already in its final state, so the move is told
            // as one change of the range between both positions: two signals
            // would describe a list that never existed, which list views
            // don't survive.
            Some(old) => {
                let start = old.min(position);
                let n_items = old.abs_diff(position) + 1;
                self.items_changed(start, n_items, n_items);
            }
            None => self.items_changed(position, 0, 1),
        }
    }

    fn remove(&self, id: i32) {
        let imp = self.imp();
        let position = imp.list.borrow().iter().position(|t| t.id() == id);
        if let Some(position) = position {
            imp.list.borrow_mut().remove(position);
            self.items_changed(position as u32, 1, 0);
            self.update_chat_unread_count();
        }
    }

    /// Fetches the topic with the id `id` again, e.g. after a new message,
    /// as TDLib doesn't send updates of the unread count and the order of
    /// the topics.
    ///
    /// A topic is fetched once at a time: the refreshes asked for meanwhile,
    /// e.g. by a burst of messages in a busy forum, make one more fetch.
    pub(crate) fn refresh(&self, id: i32) {
        let imp = self.imp();
        let Some(chat) = imp.chat.upgrade() else {
            return;
        };
        let Ok(client_id) = chat.client_id() else {
            return;
        };
        if !imp.refreshing.borrow_mut().insert(id) {
            imp.needs_refresh.borrow_mut().insert(id);
            return;
        }
        let chat_id = chat.id();
        let obj = self.downgrade();

        crate::utils::spawn(async move {
            let result = tdlib::functions::get_forum_topic(chat_id, id, client_id).await;
            let Some(obj) = obj.upgrade() else {
                return;
            };
            obj.imp().refreshing.borrow_mut().remove(&id);
            if obj.imp().needs_refresh.borrow_mut().remove(&id) {
                obj.refresh(id);
            }
            match result {
                Ok(tdlib::enums::ForumTopic::ForumTopic(topic)) => {
                    obj.upsert(topic);
                }
                // The topic was deleted.
                Err(e) if e.code == 400 => obj.remove(id),
                Err(e) => log::warn!("Couldn't refresh the forum topic {id}: {e:?}"),
            }
        });
    }

    /// Fetches the topic with the id `id` and adds it to the list.
    pub(crate) async fn fetch(&self, id: i32) -> Result<ForumTopic, tdlib::types::Error> {
        let not_found = || tdlib::types::Error {
            code: 404,
            message: format!("The forum topic {id} is gone"),
        };
        let chat = self.imp().chat.upgrade().ok_or_else(not_found)?;
        let client_id = chat.client_id()?;

        let tdlib::enums::ForumTopic::ForumTopic(topic) =
            tdlib::functions::get_forum_topic(chat.id(), id, client_id).await?;
        self.upsert(topic).ok_or_else(not_found)
    }

    /// The topic of `message`, which is fetched if it isn't loaded yet.
    pub(crate) async fn fetch_topic_of_message(
        &self,
        message: &model::Message,
    ) -> Result<ForumTopic, tdlib::types::Error> {
        if let Some(topic) = self.topic_of_message(message) {
            return Ok(topic);
        }
        if message.topic_id() != 0 {
            return self.fetch(message.topic_id()).await;
        }
        // The General topic is found among the loaded topics.
        while self.has_more() {
            self.load_more().await?;
            if let Some(topic) = self.topic_of_message(message) {
                return Ok(topic);
            }
        }
        Err(tdlib::types::Error {
            code: 404,
            message: "The forum has no General topic".to_owned(),
        })
    }

    /// The unread mentions found in `topic` by the last `sync_mentions`.
    fn found_mention_count(&self, topic: &ForumTopic) -> i32 {
        let mentions = self.imp().mentions.borrow();
        let count = |id| mentions.get(&id).copied().unwrap_or_default();
        count(topic.id()) + if topic.is_general() { count(0) } else { 0 }
    }

    /// Sets the mentions of the chat by topic id and marks the topics.
    pub(crate) fn set_mentions(&self, mentions: HashMap<i32, i32>) {
        self.imp().mentions.replace(mentions);
        let topics = self.imp().list.borrow().clone();
        for topic in topics {
            topic.set_found_mention_count(self.found_mention_count(&topic));
        }
    }

    /// Finds the topics of the unread mentions of the chat.
    ///
    /// The chat shows that the user was mentioned whenever TDLib counts an
    /// unread mention in it, while the count of a topic comes from the
    /// server and is replaced whenever the topic is fetched again, so it can
    /// miss a mention that the chat has. The mentions themselves tell their
    /// topic.
    pub(crate) fn sync_mentions(&self) {
        let imp = self.imp();
        let Some(chat) = imp.chat.upgrade() else {
            return;
        };
        if chat.unread_mention_count() == 0 {
            imp.needs_mention_sync.set(false);
            self.set_mentions(HashMap::new());
            return;
        }
        if imp.is_syncing_mentions.get() {
            imp.needs_mention_sync.set(true);
            return;
        }
        imp.is_syncing_mentions.set(true);

        let obj = self.downgrade();
        crate::utils::spawn(async move {
            let result = chat.unread_mention_topics().await;
            let Some(obj) = obj.upgrade() else {
                return;
            };
            let imp = obj.imp();
            imp.is_syncing_mentions.set(false);
            match result {
                Ok(mentions) => obj.set_mentions(mentions),
                Err(e) => log::warn!("Couldn't find the unread mentions of the topics: {e:?}"),
            }
            if imp.needs_mention_sync.replace(false) {
                obj.sync_mentions();
            }
        });
    }

    /// Refreshes the topic of a new, sent or deleted message.
    pub(crate) fn handle_message(&self, message: &model::Message) {
        let id = match message.topic_id() {
            0 => self
                .imp()
                .list
                .borrow()
                .iter()
                .find(|t| t.is_general())
                .map(|t| t.id()),
            id => Some(id),
        };
        if let Some(id) = id {
            self.refresh(id);
        }
    }

    pub(crate) fn handle_update(&self, update: tdlib::enums::Update) {
        use tdlib::enums::Update;

        match update {
            Update::ForumTopicInfo(update) => {
                let id = update.info.forum_topic_id;
                match self.topic(id) {
                    Some(topic) => topic.update_info(update.info),
                    // A new topic was created.
                    None if self.is_fetched_by_request(id) => {}
                    None => self.refresh(id),
                }
            }
            Update::ForumTopic(update) => {
                let id = update.forum_topic_id;
                match self.topic(id) {
                    Some(topic) => {
                        let was_pinned = topic.is_pinned();
                        let last_read = topic.last_read_inbox_message_id();
                        let is_pinned = update.is_pinned;
                        let read = update.last_read_inbox_message_id;
                        topic.handle_update(update);
                        // The order and the unread count of the topic are
                        // not part of the update.
                        if was_pinned != is_pinned || last_read != read {
                            self.refresh(id);
                        }
                    }
                    None if self.is_fetched_by_request(id) => {}
                    None => self.refresh(id),
                }
            }
            _ => {}
        }
    }

    /// Whether the topic `id`, which is not in the list, comes with the
    /// answer to a request that is running or is still to make.
    ///
    /// TDLib announces every topic it fetches with `updateForumTopicInfo`
    /// and `updateForumTopic` before it answers the request that fetched
    /// it. Fetching each announced topic once more made a request per topic
    /// of every page, which Telegram answers with flood waits.
    fn is_fetched_by_request(&self, id: i32) -> bool {
        self.has_more() || self.imp().refreshing.borrow().contains(&id)
    }

    #[cfg(test)]
    pub(crate) fn set_has_more(&self, has_more: bool) {
        self.imp().has_more.set(has_more);
    }
}

/// Whether the topics go on after a page of `page_len` topics, `new_topics`
/// of which no earlier page had, with `loaded` topics in all the pages so
/// far and `total_count` topics in the forum.
///
/// TDLib gives every page that has topics the offsets of a next one, and
/// tells the end only with an empty page. The topics also end once all of
/// the forum are loaded, and with a page that only repeats topics.
fn has_more_after(page_len: usize, new_topics: usize, loaded: usize, total_count: i32) -> bool {
    let all_loaded = usize::try_from(total_count).is_ok_and(|total| total > 0 && loaded >= total);
    page_len > 0 && new_topics > 0 && !all_loaded
}

/// How long to wait before a failed request is made again: as long as the
/// error asks for ("Too Many Requests: retry after 5") and a second more,
/// else `fallback`.
fn retry_delay(error: &tdlib::types::Error, fallback: Duration) -> Duration {
    error
        .message
        .rsplit_once("retry after ")
        .and_then(|(_, seconds)| seconds.trim().parse::<u64>().ok())
        .map_or(fallback, |seconds| {
            Duration::from_secs(seconds + 1).min(RETRY_MAX)
        })
}

#[cfg(test)]
mod tests {
    use tdlib::types;

    use super::*;
    use crate::model::test_support::*;

    #[test]
    fn topics_are_sorted_by_order_and_resorted_on_update() {
        isolated(|| {
            let session = session();
            let chat = add_forum_chat(&session, -100);
            let list = chat.forum_topics().unwrap();

            list.upsert(forum_topic(-100, 1, "General", 10, true));
            list.upsert(forum_topic(-100, 2, "News", 30, false));
            list.upsert(forum_topic(-100, 3, "Off-topic", 20, false));

            let names = |list: &ForumTopicList| -> Vec<String> {
                (0..list.n_items())
                    .map(|i| list.item(i).and_downcast::<ForumTopic>().unwrap().name())
                    .collect()
            };
            assert_eq!(names(&list), ["News", "Off-topic", "General"]);

            // A copy that follows the signals of the list, as list views do.
            let mirror = std::rc::Rc::new(std::cell::RefCell::new(names(&list)));
            list.connect_items_changed(glib::clone!(
                #[strong]
                mirror,
                move |list, position, removed, added| {
                    let (position, removed) = (position as usize, removed as usize);
                    let added = (position..position + added as usize).map(|i| {
                        list.item(i as u32)
                            .and_downcast::<ForumTopic>()
                            .unwrap()
                            .name()
                    });
                    mirror
                        .borrow_mut()
                        .splice(position..position + removed, added.collect::<Vec<_>>());
                }
            ));

            // A new message moves the topic up.
            list.upsert(forum_topic(-100, 1, "General", 40, true));
            assert_eq!(names(&list), ["General", "News", "Off-topic"]);
            assert_eq!(list.n_items(), 3);
            assert_eq!(*mirror.borrow(), names(&list));

            // And an older one moves it down.
            list.upsert(forum_topic(-100, 1, "General", 25, true));
            assert_eq!(names(&list), ["News", "General", "Off-topic"]);
            assert_eq!(*mirror.borrow(), names(&list));
        });
    }

    #[test]
    fn info_updates_rename_topics() {
        isolated(|| {
            let session = session();
            let chat = add_forum_chat(&session, -100);
            let list = chat.forum_topics().unwrap();
            let topic = list
                .upsert(forum_topic(-100, 2, "News", 30, false))
                .unwrap();

            let mut info = forum_topic(-100, 2, "Announcements", 30, false).info;
            info.is_closed = true;
            session.handle_update(tdlib::enums::Update::ForumTopicInfo(
                types::UpdateForumTopicInfo { info },
            ));

            assert_eq!(topic.name(), "Announcements");
            assert!(topic.is_closed());
        });
    }

    #[test]
    fn found_mentions_mark_topics_whose_count_lags() {
        isolated(|| {
            let session = session();
            let chat = add_forum_chat(&session, -100);
            let list = chat.forum_topics().unwrap();
            let general = list
                .upsert(forum_topic(-100, 1, "General", 10, true))
                .unwrap();
            let news = list
                .upsert(forum_topic(-100, 2, "News", 30, false))
                .unwrap();

            // The server reports no mentions, but the chat has one in News
            // and one without a topic, which is in General.
            list.set_mentions(HashMap::from([(2, 1), (0, 1)]));
            assert_eq!(news.unread_mention_count(), 1);
            assert_eq!(general.unread_mention_count(), 1);

            // A topic loaded later is marked too.
            let off = list
                .upsert(forum_topic(-100, 3, "Off-topic", 20, false))
                .unwrap();
            assert_eq!(off.unread_mention_count(), 0);
            list.set_mentions(HashMap::from([(3, 2)]));
            assert_eq!(off.unread_mention_count(), 2);
            assert_eq!(news.unread_mention_count(), 0);

            // A larger count of TDLib wins, and fetching the topic again
            // keeps the found mentions.
            let mut td_news = forum_topic(-100, 2, "News", 30, false);
            td_news.unread_mention_count = 3;
            list.upsert(td_news);
            assert_eq!(news.unread_mention_count(), 3);
            list.upsert(forum_topic(-100, 3, "Off-topic", 20, false));
            assert_eq!(off.unread_mention_count(), 2);
        });
    }

    /// TDLib doesn't follow the reads of the topics in the unread count of
    /// the forum, so once all topics are loaded, it is the sum of theirs.
    #[test]
    fn unread_count_of_a_forum_follows_its_topics() {
        isolated(|| {
            let session = session();
            let chat = add_forum_chat(&session, -100);
            session.handle_update(tdlib::enums::Update::ChatReadInbox(
                types::UpdateChatReadInbox {
                    chat_id: -100,
                    last_read_inbox_message_id: 0,
                    unread_count: 7,
                },
            ));
            assert_eq!(chat.unread_count(), 7);

            let list = chat.forum_topics().unwrap();
            let mut news = forum_topic(-100, 2, "News", 30, false);
            news.unread_count = 2;
            list.upsert(news);
            // Some topics are not loaded yet: TDLib's count is kept.
            assert_eq!(chat.unread_count(), 7);

            list.set_has_more(false);
            let mut off = forum_topic(-100, 3, "Off-topic", 20, false);
            off.unread_count = 1;
            list.upsert(off);
            assert_eq!(chat.unread_count(), 3);

            // All topics read: no unread messages, whatever TDLib reports.
            list.upsert(forum_topic(-100, 2, "News", 30, false));
            list.upsert(forum_topic(-100, 3, "Off-topic", 20, false));
            assert_eq!(chat.unread_count(), 0);
        });
    }

    /// TDLib announces the topics it fetches before it answers: they are not
    /// fetched once more, unlike a topic that is new to a complete list.
    #[test]
    fn announced_topics_of_a_running_request_are_not_fetched_again() {
        isolated(|| {
            let session = session();
            let chat = add_forum_chat(&session, -100);
            let list = chat.forum_topics().unwrap();
            let announce = |id: i32| {
                let topic = forum_topic(-100, id, "News", 30, false);
                session.handle_update(tdlib::enums::Update::ForumTopicInfo(
                    types::UpdateForumTopicInfo { info: topic.info },
                ));
                session.handle_update(tdlib::enums::Update::ForumTopic(types::UpdateForumTopic {
                    chat_id: -100,
                    forum_topic_id: id,
                    is_pinned: false,
                    last_read_inbox_message_id: 0,
                    last_read_outbox_message_id: 0,
                    unread_mention_count: 0,
                    unread_reaction_count: 0,
                    unread_poll_vote_count: 0,
                    notification_settings: notification_settings(),
                    draft_message: None,
                }));
            };

            // The pages of the topics are still to load.
            assert!(list.has_more());
            announce(2);
            assert!(list.imp().refreshing.borrow().is_empty());

            // A topic created in a forum whose topics are all loaded.
            list.set_has_more(false);
            announce(3);
            assert_eq!(*list.imp().refreshing.borrow(), HashSet::from([3]));
            // And its announcement while it is fetched.
            announce(3);
            assert!(list.imp().needs_refresh.borrow().is_empty());
        });
    }

    #[test]
    fn the_topics_end_without_an_empty_page() {
        // A full page of a larger forum.
        assert!(has_more_after(100, 100, 100, 137));
        // All the topics of the forum are loaded.
        assert!(!has_more_after(37, 37, 137, 137));
        assert!(!has_more_after(4, 4, 4, 4));
        // An empty page, and one that only repeats topics.
        assert!(!has_more_after(0, 0, 100, 137));
        assert!(!has_more_after(1, 0, 100, 137));
        // Without a total count only these two end the topics.
        assert!(has_more_after(4, 4, 4, 0));
    }

    #[test]
    fn a_flood_wait_tells_when_to_try_again() {
        let error = |message: &str| types::Error {
            code: 429,
            message: message.to_owned(),
        };
        assert_eq!(
            retry_delay(&error("Too Many Requests: retry after 5"), RETRY_MIN),
            Duration::from_secs(6)
        );
        assert_eq!(retry_delay(&error("Timeout"), RETRY_MIN), RETRY_MIN);
        assert_eq!(
            retry_delay(&error("Too Many Requests: retry after 99999"), RETRY_MIN),
            RETRY_MAX
        );
    }

    #[test]
    fn messages_without_a_topic_belong_to_general() {
        isolated(|| {
            let session = session();
            let chat = add_forum_chat(&session, -100);
            let list = chat.forum_topics().unwrap();
            let general = list
                .upsert(forum_topic(-100, 1, "General", 10, true))
                .unwrap();
            let news = list
                .upsert(forum_topic(-100, 2, "News", 30, false))
                .unwrap();

            let plain = model::Message::new(&chat, message(-100, 1, DAY, 0, text("a")));
            let in_news = model::Message::new(&chat, topic_message(-100, 2, 2, "b"));

            assert!(general.contains(&plain));
            assert!(!news.contains(&plain));
            assert!(news.contains(&in_news));
            assert!(!general.contains(&in_news));
            assert_eq!(list.topic_of_message(&in_news), Some(news));
        });
    }
}
