//! The results of a search in one chat, or in one topic of a forum, which are
//! shown instead of its history, see `ChatHistory::begin_search`.
//!
//! The found messages are listed newest first, a page at a time: the next
//! page is loaded when the list is scrolled near its end, or when the user
//! steps past the last loaded message with the arrows.

use std::cell::Cell;
use std::cell::RefCell;
use std::sync::OnceLock;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use glib::clone;
use glib::subclass::Signal;
use gtk::gio;
use gtk::glib;

use crate::i18n::gettext_f;
use crate::i18n::ngettext_f;
use crate::model;
use crate::strings;
use crate::types::MessageId;
use crate::ui;
use crate::ui::session::sidebar::timestamp_text;
use crate::utils;

/// The number of messages asked for at once.
const PAGE_SIZE: i32 = 50;
/// How many characters before the first match a snippet may start with.
const SNIPPET_LEAD: usize = 30;
/// The length of a snippet in characters; the row shows two lines of it.
const SNIPPET_LENGTH: usize = 300;

/// `c` without its case, and `ё` as `е`, as TDLib compares them.
fn fold(c: char) -> char {
    match c.to_lowercase().next().unwrap_or(c) {
        'ё' => 'е',
        c => c,
    }
}

/// The parts of `text` that match a word of `query`: TDLib finds the messages
/// with words that start with the ones of the query.
fn match_ranges(text: &[char], query: &str) -> Vec<(usize, usize)> {
    let words: Vec<Vec<char>> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(|word| word.chars().map(fold).collect())
        .collect();

    let mut ranges = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let at_word_start = i == 0 || !text[i - 1].is_alphanumeric();
        let length = words
            .iter()
            .filter(|word| {
                at_word_start
                    && text.len() - i >= word.len()
                    && word.iter().zip(&text[i..]).all(|(a, b)| *a == fold(*b))
            })
            .map(Vec::len)
            .max();
        match length {
            Some(length) => {
                ranges.push((i, i + length));
                i += length;
            }
            None => i += 1,
        }
    }
    ranges
}

/// The part of `text` around the first match of `query`, on one line, as
/// Pango markup with the matches highlighted.
fn snippet_markup(text: &str, query: &str) -> String {
    let text: Vec<char> = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .collect();
    let ranges = match_ranges(&text, query);

    let start = match ranges.first() {
        Some(&(first, _)) if first > SNIPPET_LEAD => {
            // At the start of a word, if there is one before the match.
            let from = first - SNIPPET_LEAD;
            (from..first)
                .find(|&i| text[i - 1].is_whitespace())
                .unwrap_or(from)
        }
        _ => 0,
    };
    let end = text.len().min(start + SNIPPET_LENGTH);

    let escape = |from: usize, to: usize| {
        glib::markup_escape_text(&text[from..to].iter().collect::<String>()).to_string()
    };
    let mut markup = String::new();
    if start > 0 {
        markup.push('…');
    }
    let mut position = start;
    for (from, to) in ranges.into_iter().filter(|&(_, to)| to <= end) {
        markup.push_str(&escape(position, from));
        markup.push_str(&format!(
            "<span background=\"#e5a50a\" background_alpha=\"35%\">{}</span>",
            escape(from, to)
        ));
        position = to;
    }
    markup.push_str(&escape(position, end));
    markup
}

mod imp {
    use super::*;

    #[derive(Debug)]
    pub(crate) struct ChatSearch {
        pub(super) chat: glib::WeakRef<model::Chat>,
        pub(super) topic: RefCell<Option<model::ForumTopic>>,
        /// The query of the results, without the spaces around it.
        pub(super) query: RefCell<String>,
        /// Where the next page starts, or `None` if everything is loaded.
        pub(super) next: RefCell<Option<model::ChatSearchOffset>>,
        /// About how many messages there are, if known.
        pub(super) total: Cell<Option<u32>>,
        pub(super) is_loading: Cell<bool>,
        /// Counts the searches, so that the answer to an older one is dropped.
        pub(super) generation: Cell<u32>,
        pub(super) list: gio::ListStore,
        pub(super) selection: gtk::SingleSelection,
        pub(super) list_view: gtk::ListView,
        pub(super) scope_label: gtk::Label,
        pub(super) stack: gtk::Stack,
    }

    impl Default for ChatSearch {
        fn default() -> Self {
            Self {
                chat: Default::default(),
                topic: Default::default(),
                query: Default::default(),
                next: Default::default(),
                total: Default::default(),
                is_loading: Default::default(),
                generation: Default::default(),
                list: gio::ListStore::new::<model::Message>(),
                selection: Default::default(),
                list_view: Default::default(),
                scope_label: Default::default(),
                stack: Default::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ChatSearch {
        const NAME: &'static str = "PaplChatSearch";
        type Type = super::ChatSearch;
        type ParentType = adw::Bin;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("chatsearch");
        }
    }

    impl ObjectImpl for ChatSearch {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    // The results, their count or the selected one changed.
                    Signal::builder("changed").build(),
                    // The result at a position is to be shown in the chat.
                    Signal::builder("activated")
                        .param_types([u32::static_type()])
                        .build(),
                ]
            })
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.obj().setup();
        }
    }

    impl WidgetImpl for ChatSearch {}
    impl BinImpl for ChatSearch {}
}

glib::wrapper! {
    pub(crate) struct ChatSearch(ObjectSubclass<imp::ChatSearch>)
        @extends gtk::Widget, adw::Bin,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for ChatSearch {
    fn default() -> Self {
        glib::Object::new()
    }
}

/// A row of the results: the avatar and the name of the sender, the date and
/// the text around the match.
fn build_row() -> gtk::Box {
    let avatar = ui::Avatar::default();
    avatar.set_size(36);
    avatar.set_valign(gtk::Align::Center);

    let name = gtk::Label::builder()
        .hexpand(true)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["heading"])
        .build();
    let date = gtk::Label::builder()
        .css_classes(["caption", "dim-label"])
        .build();
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    top.append(&name);
    top.append(&date);

    let text = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .lines(2)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 3);
    content.append(&top);
    content.append(&text);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    row.append(&avatar);
    row.append(&content);
    row
}

fn sender_name(message: &model::Message) -> String {
    if message.is_outgoing() {
        gettext("You")
    } else {
        strings::message_sender(&message.sender(), true)
    }
}

fn bind_row(row: &gtk::Box, message: &model::Message, query: &str) {
    let avatar = row.first_child().and_downcast::<ui::Avatar>().unwrap();
    let content = avatar.next_sibling().unwrap();
    let top = content.first_child().unwrap();
    let name = top.first_child().and_downcast::<gtk::Label>().unwrap();
    let date = top.last_child().and_downcast::<gtk::Label>().unwrap();
    let text = content.last_child().and_downcast::<gtk::Label>().unwrap();

    avatar.set_item(Some(match message.sender() {
        model::MessageSender::User(user) => user.upcast(),
        model::MessageSender::Chat(chat) => chat.upcast(),
    }));
    name.set_label(&sender_name(message));
    date.set_label(timestamp_text(message.date() as i64).trim());
    text.set_markup(&snippet_markup(&strings::message_content(message), query));
}

impl ChatSearch {
    fn setup(&self) {
        let imp = self.imp();

        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            item.set_child(Some(&build_row()));
        });
        factory.connect_bind(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().unwrap();
                if let (Some(row), Some(message)) = (
                    item.child().and_downcast::<gtk::Box>(),
                    item.item().and_downcast::<model::Message>(),
                ) {
                    bind_row(&row, &message, &obj.query());
                }
            }
        ));

        imp.selection.set_model(Some(&imp.list));
        imp.list_view.set_model(Some(&imp.selection));
        imp.list_view.set_factory(Some(&factory));
        imp.list_view.set_single_click_activate(true);
        imp.list_view.add_css_class("navigation-sidebar");
        imp.list_view
            .update_property(&[gtk::accessible::Property::Label(&gettext("Search Results"))]);
        imp.list_view.connect_activate(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, position| obj.emit_by_name::<()>("activated", &[&position])
        ));

        let clamp = adw::ClampScrollable::builder()
            .maximum_size(800)
            .tightening_threshold(600)
            .child(&imp.list_view)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();
        let adj = scrolled.vadjustment();
        // Also when the page is laid out: it may not fill the view.
        for signal in ["value-changed", "changed"] {
            adj.connect_local(
                signal,
                false,
                clone!(
                    #[weak(rename_to = obj)]
                    self,
                    #[upgrade_or]
                    None,
                    move |values| {
                        let adj = values[0].get::<gtk::Adjustment>().unwrap();
                        let left = adj.upper() - adj.value() - adj.page_size();
                        if adj.page_size() > 0.0 && left < adj.page_size() {
                            obj.load_more_later();
                        }
                        None
                    }
                ),
            );
        }

        let status = |icon: &str, title: &str| {
            adw::StatusPage::builder()
                .icon_name(icon)
                .title(title)
                .css_classes(["compact"])
                .build()
        };
        let spinner = gtk::Spinner::builder()
            .spinning(true)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .width_request(32)
            .height_request(32)
            .build();
        let icon = "system-search-symbolic";
        imp.stack.add_named(
            &status(icon, &gettext("Search for Messages")),
            Some("start"),
        );
        imp.stack.add_named(&spinner, Some("loading"));
        imp.stack.add_named(&scrolled, Some("results"));
        imp.stack
            .add_named(&status(icon, &gettext("No Search Results")), Some("empty"));
        imp.stack.add_named(
            &status("dialog-warning-symbolic", &gettext("Search Failed")),
            Some("failed"),
        );

        imp.scope_label.set_visible(false);
        imp.scope_label
            .set_ellipsize(gtk::pango::EllipsizeMode::End);
        for class in ["caption", "dim-label", "search-scope"] {
            imp.scope_label.add_css_class(class);
        }

        let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content.append(&imp.scope_label);
        content.append(&imp.stack);
        self.set_child(Some(&content));
    }

    pub(crate) fn connect_changed<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_local("changed", true, move |values| {
            f(&values[0].get::<Self>().unwrap());
            None
        })
    }

    pub(crate) fn connect_activated<F: Fn(&Self, u32) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_local("activated", true, move |values| {
            f(
                &values[0].get::<Self>().unwrap(),
                values[1].get::<u32>().unwrap(),
            );
            None
        })
    }

    /// Prepares a search of `chat`, or only of its topic `topic`.
    pub(crate) fn start(&self, chat: &model::Chat, topic: Option<&model::ForumTopic>) {
        let imp = self.imp();
        imp.chat.set(Some(chat));
        imp.topic.replace(topic.cloned());
        imp.scope_label.set_visible(topic.is_some());
        if let Some(topic) = topic {
            imp.scope_label.set_label(&gettext_f(
                // Translators: {topic} is the name of a topic of a forum
                "Search in the topic “{topic}”",
                &[("topic", &topic.name())],
            ));
        }
        self.clear("");
    }

    /// Forgets the chat and the results.
    pub(crate) fn reset(&self) {
        let imp = self.imp();
        imp.chat.set(None);
        imp.topic.replace(None);
        self.clear("");
    }

    fn clear(&self, query: &str) {
        let imp = self.imp();
        imp.generation.set(imp.generation.get().wrapping_add(1));
        imp.is_loading.set(false);
        imp.query.replace(query.to_owned());
        imp.next.replace(None);
        imp.total.set(None);
        imp.list.remove_all();
        imp.stack.set_visible_child_name("start");
        self.emit_by_name::<()>("changed", &[]);
    }

    pub(crate) fn query(&self) -> String {
        self.imp().query.borrow().clone()
    }

    /// Searches for `query`, unless its results are already shown.
    pub(crate) fn set_query(&self, query: &str) {
        let query = query.trim();
        if self.query() == query {
            return;
        }
        self.clear(query);

        let imp = self.imp();
        let Some(chat) = imp.chat.upgrade().filter(|_| !query.is_empty()) else {
            return;
        };
        imp.next
            .replace(Some(model::ChatSearchOffset::start(&chat)));
        imp.stack.set_visible_child_name("loading");
        self.load_more_later();
    }

    fn load_more_later(&self) {
        if self.imp().is_loading.get() || !self.has_more() {
            return;
        }
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                obj.load_more().await;
            }
        ));
    }

    /// Whether there may be more messages than the loaded ones.
    fn has_more(&self) -> bool {
        self.imp().next.borrow().is_some()
    }

    /// Loads the next messages, if there are any and none are being loaded.
    pub(crate) async fn load_more(&self) {
        let imp = self.imp();
        let Some(chat) = imp.chat.upgrade() else {
            return;
        };
        if !self.has_more() || imp.is_loading.replace(true) {
            return;
        }
        let generation = imp.generation.get();
        let topic = imp.topic.borrow().clone();
        let query = self.query();

        // A page can be empty and still be followed by another one.
        loop {
            let Some(offset) = imp.next.borrow().clone() else {
                break;
            };
            let result = chat
                .search_messages(topic.as_ref(), &query, &offset, PAGE_SIZE)
                .await;
            // Another search was started, or this one was closed.
            if imp.generation.get() != generation {
                return;
            }
            match result {
                Ok(page) => {
                    if imp.total.get().is_none() {
                        imp.total.set(page.total_count);
                    }
                    // The same offset again would never end.
                    imp.next.replace(page.next.filter(|next| *next != offset));
                    if !page.messages.is_empty() {
                        imp.list.extend_from_slice(&page.messages);
                        break;
                    }
                }
                Err(e) => {
                    log::warn!("Couldn't search in the chat {}: {e:?}", chat.id());
                    imp.next.replace(None);
                    if imp.list.n_items() == 0 {
                        imp.is_loading.set(false);
                        imp.stack.set_visible_child_name("failed");
                        self.emit_by_name::<()>("changed", &[]);
                        return;
                    }
                }
            }
        }

        imp.is_loading.set(false);
        imp.stack.set_visible_child_name(if imp.list.n_items() > 0 {
            "results"
        } else {
            "empty"
        });
        self.emit_by_name::<()>("changed", &[]);
    }

    /// The number of found messages: about as many as TDLib said, or exactly
    /// the loaded ones once there are no more. `None` while it is not known.
    fn count(&self) -> Option<u32> {
        let imp = self.imp();
        let loaded = imp.list.n_items();
        match self.has_more() {
            true => imp.total.get().map(|total| total.max(loaded)),
            false => (loaded > 0).then_some(loaded),
        }
    }

    /// "{n} messages", or an empty string while that is not known.
    pub(crate) fn count_text(&self) -> String {
        self.count()
            .map(|n| ngettext_f("{n} message", "{n} messages", n, &[("n", &n.to_string())]))
            .unwrap_or_default()
    }

    /// "{position} of {count}" for the selected message.
    pub(crate) fn position_text(&self) -> String {
        match (self.selected(), self.count()) {
            (Some((position, _)), Some(count)) => gettext_f(
                // Translators: which of the found messages is shown, e.g. "2 of 137"
                "{position} of {count}",
                &[
                    ("position", &(position + 1).to_string()),
                    ("count", &count.to_string()),
                ],
            ),
            _ => String::new(),
        }
    }

    /// The position and the message of the selected result.
    pub(crate) fn selected(&self) -> Option<(u32, model::Message)> {
        let selection = &self.imp().selection;
        let message = selection.selected_item().and_downcast()?;
        Some((selection.selected(), message))
    }

    /// Selects the result at `position` and scrolls to it.
    pub(crate) fn select(&self, position: u32) {
        let imp = self.imp();
        if position >= imp.list.n_items() {
            return;
        }
        imp.list_view
            .scroll_to(position, gtk::ListScrollFlags::SELECT, None);
        self.emit_by_name::<()>("changed", &[]);
    }

    /// Whether there is an older result than the selected one.
    pub(crate) fn has_older(&self) -> bool {
        self.selected().is_some_and(|(position, _)| {
            position + 1 < self.imp().list.n_items() || self.has_more()
        })
    }

    /// Whether there is a newer result than the selected one.
    pub(crate) fn has_newer(&self) -> bool {
        self.selected().is_some_and(|(position, _)| position > 0)
    }

    /// Selects the next older result, or the next newer one, loading more if
    /// needed. Returns whether the selection moved.
    pub(crate) async fn step(&self, older: bool) -> bool {
        let imp = self.imp();
        let Some((position, _)) = self.selected() else {
            return false;
        };
        let target = if older {
            let generation = imp.generation.get();
            if position + 1 >= imp.list.n_items() {
                self.load_more().await;
            }
            // The user may have moved on while the page was loading.
            if imp.generation.get() != generation || imp.selection.selected() != position {
                return false;
            }
            position + 1
        } else {
            let Some(target) = position.checked_sub(1) else {
                return false;
            };
            target
        };
        if target >= imp.list.n_items() {
            return false;
        }
        self.select(target);
        true
    }

    /// The loaded results, as (message, sender, text), for the tests.
    pub(crate) fn results(&self) -> Vec<(MessageId, String, String)> {
        self.imp()
            .list
            .iter::<model::Message>()
            .flatten()
            .map(|m| (m.id(), sender_name(&m), strings::message_content(&m)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(text: &str, query: &str) -> Vec<String> {
        let text: Vec<char> = text.chars().collect();
        match_ranges(&text, query)
            .into_iter()
            .map(|(from, to)| text[from..to].iter().collect())
            .collect()
    }

    #[test]
    fn matches_are_starts_of_words_in_any_case() {
        assert_eq!(
            marked("Сборка: СБОРКА и пересборка", "сборка"),
            ["Сборка", "СБОРКА"]
        );
        assert_eq!(marked("Ёлка и елка", "елка"), ["Ёлка", "елка"]);
        assert_eq!(
            marked("build the builder", "the build"),
            ["build", "the", "build"]
        );
        assert!(marked("text", " ! ").is_empty());
        assert!(marked("", "a").is_empty());
    }

    #[test]
    fn snippets_start_near_the_match_and_are_escaped() {
        let start = "<span background=\"#e5a50a\" background_alpha=\"35%\">";
        assert_eq!(
            snippet_markup("a <b>\n& build", "build"),
            format!("a &lt;b&gt; &amp; {start}build</span>")
        );
        let long = format!("{}build {}", "word ".repeat(137), "more ".repeat(137));
        let snippet = snippet_markup(&long, "build");
        assert!(snippet.starts_with("…word "), "{snippet}");
        let lead = snippet.find(start).unwrap();
        assert!(lead <= SNIPPET_LEAD + '…'.len_utf8(), "{snippet}");
        assert!(snippet.chars().count() < SNIPPET_LENGTH + 80);
        // Nothing to highlight: the start of the text.
        assert_eq!(snippet_markup("other words", "build"), "other words");
    }
}

/// The results widget: the count, the selection and dropping the results.
#[cfg(test)]
pub(crate) fn gtk_check() {
    use crate::model::test_support::*;

    eprintln!("chat search: the count and the steps through the results");
    isolated(|| {
        let session = session();
        let chat = add_chat(&session, ME);
        let search = ChatSearch::default();
        search.start(&chat, None);
        assert_eq!(search.count_text(), "");
        assert!(!search.has_older() && !search.has_newer());

        let imp = search.imp();
        for id in [30, 20, 10] {
            imp.list
                .append(&chat.insert_message(message(ME, id, DAY, 0, text("found"))));
        }
        // More pages: the count is the one of TDLib.
        imp.next.replace(Some(model::ChatSearchOffset::Message(9)));
        imp.total.set(Some(137));
        assert_eq!(search.count_text(), "137 messages");
        assert_eq!(search.position_text(), "1 of 137");
        search.select(2);
        assert_eq!(search.position_text(), "3 of 137");
        assert!(search.has_older() && search.has_newer());

        // Everything is loaded: the count is exact.
        imp.next.replace(None);
        assert_eq!(search.position_text(), "3 of 3");
        assert!(!search.has_older());
        assert_eq!(search.selected().unwrap().1.id(), 10);

        search.reset();
        assert!(search.results().is_empty());
        assert_eq!(search.position_text(), "");
    });
}
