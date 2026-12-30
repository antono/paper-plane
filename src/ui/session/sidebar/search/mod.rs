mod item_row;
mod row;
mod section;
mod section_row;

use std::sync::OnceLock;

use gettextrs::gettext;
use glib::clone;
use glib::subclass::Signal;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::CompositeTemplate;

pub(crate) use self::item_row::ItemRow;
pub(crate) use self::row::Row;
pub(crate) use self::section::Section;
pub(crate) use self::section::SectionType;
pub(crate) use self::section_row::SectionRow;
use crate::model;
use crate::search;
use crate::types::ChatId;
use crate::ui;
use crate::utils;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/sidebar/search/mod.ui")]
    pub(crate) struct Search {
        pub(super) session: glib::WeakRef<model::ClientStateSession>,
        #[template_child]
        pub(super) toolbar_view: TemplateChild<adw::ToolbarView>,
        #[template_child]
        pub(super) search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub(super) stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub(super) list_view: TemplateChild<gtk::ListView>,
        #[template_child]
        pub(super) selection: TemplateChild<gtk::NoSelection>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Search {
        const NAME: &'static str = "PaplSidebarSearch";
        type Type = super::Search;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_instance_callbacks();

            klass.set_css_name("sidebarsearch");

            klass.install_action_async(
                "sidebar-search.clear-recent-chats",
                None,
                |widget, _, _| async move {
                    let session = widget.session().unwrap();
                    if let Err(e) =
                        tdlib::functions::clear_recently_found_chats(session.client_().id()).await
                    {
                        log::warn!("Failed to clear recently found chats: {:?}", e);
                    }

                    // Update search view
                    widget.search().await;
                },
            );
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for Search {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| vec![Signal::builder("close").build()])
        }

        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![
                    glib::ParamSpecObject::builder::<model::ClientStateSession>("session")
                        .explicit_notify()
                        .build(),
                ]
            })
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            let obj = self.obj();

            match pspec.name() {
                "session" => obj.set_session(value.get().unwrap()),
                _ => unimplemented!(),
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            let obj = self.obj();

            match pspec.name() {
                "session" => obj.session().to_value(),
                _ => unimplemented!(),
            }
        }

        fn dispose(&self) {
            self.dispose_template();
        }
    }

    impl WidgetImpl for Search {
        fn grab_focus(&self) -> bool {
            self.search_entry.grab_focus();
            true
        }
    }
}

glib::wrapper! {
    pub(crate) struct Search(ObjectSubclass<imp::Search>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

#[gtk::template_callbacks]
impl Search {
    pub(crate) fn reset(&self) {
        let imp = self.imp();
        if imp.search_entry.text().is_empty() {
            // Update recently found chats
            utils::spawn(clone!(
                #[weak(rename_to = obj)]
                self,
                async move {
                    obj.search().await;
                }
            ));
        } else {
            // Reset the search entry. This will also start the search
            // for getting the recently found chats.
            imp.search_entry.set_text("");
        }
    }

    pub(crate) fn session(&self) -> Option<model::ClientStateSession> {
        self.imp().session.upgrade()
    }

    /// Types `query` into the search entry, as a user would.
    pub(crate) fn set_query(&self, query: &str) {
        self.imp().search_entry.set_text(query);
    }

    /// The results as listed: the chats and users by name, the sections by
    /// their kind (`#Chats`, `#Global`, …).
    pub(crate) fn result_names(&self) -> Vec<String> {
        let selection = &*self.imp().selection;
        (0..selection.n_items())
            .filter_map(|i| selection.item(i))
            .map(|item| {
                if let Some(chat) = item.downcast_ref::<model::Chat>() {
                    chat.title()
                } else if let Some(user) = item.downcast_ref::<model::User>() {
                    crate::strings::user_display_name(user, false)
                } else if let Some(section) = item.downcast_ref::<Section>() {
                    format!("#{:?}", section.section_type())
                } else {
                    format!("?{}", item.type_().name())
                }
            })
            .collect()
    }

    /// Activates the first result listed as `name` (see `result_names`), as
    /// a click or a tap on its row does. Returns whether there was one.
    pub(crate) fn activate_result(&self, name: &str) -> bool {
        match self.result_names().iter().position(|n| n == name) {
            Some(position) => {
                self.imp()
                    .list_view
                    .emit_by_name::<()>("activate", &[&(position as u32)]);
                true
            }
            None => false,
        }
    }

    pub(crate) fn set_session(&self, session: Option<&model::ClientStateSession>) {
        if self.session().as_ref() == session {
            return;
        }
        self.imp().session.set(session);
        self.notify("session");
    }

    #[template_callback]
    async fn search(&self) {
        let imp = self.imp();
        let session = self.session().unwrap();
        let query = imp.search_entry.text().to_string();
        // TDLib ignores the case and the diacritics; a query typed in the
        // other keyboard layout is asked for too ("ghbdtn" finds "привет").
        let queries: Vec<String> = std::iter::once(query.clone())
            .chain(search::other_layout(&query))
            .collect();
        let list = gio::ListStore::new::<glib::Object>();
        let mut found_chat_ids: Vec<i64> = vec![];

        const MAX_KNOWN_CHATS: i32 = 50;

        imp.selection.set_model(Some(&list));
        list.connect_items_changed(clone!(
            #[weak(rename_to = obj)]
            self,
            move |list, _, _, _| {
                obj.imp()
                    .stack
                    .set_visible_child_name(if list.n_items() > 0 {
                        "results"
                    } else {
                        "empty"
                    });
            }
        ));

        // Show the results page prematurely, so that we don't show the empty page
        // before even starting the search.
        imp.stack.set_visible_child_name("results");

        if !query.is_empty() && search::Query::new(&query).matches(&gettext("Saved Messages")) {
            let own_user_id = session.me_().id();
            if let Some(own_chat) = session.try_chat(own_user_id) {
                list.append(&Section::new(SectionType::Chats));

                found_chat_ids.push(own_user_id);
                list.append(&own_chat);
            }
        }

        // Search chats locally (or get the recently found chats if the query is empty)
        let mut local_chat_ids: Vec<i64> = vec![];
        for query in &queries {
            match tdlib::functions::search_chats(query.clone(), None, 30, session.client_().id())
                .await
            {
                Ok(tdlib::enums::Chats::Chats(data)) => {
                    for id in data.chat_ids {
                        if !local_chat_ids.contains(&id) {
                            local_chat_ids.push(id);
                        }
                    }
                }
                Err(e) => {
                    log::warn!("Error searching chats: {:?}", e);
                }
            }
        }
        if !local_chat_ids.is_empty() {
            list.append(&Section::new(if query.is_empty() {
                SectionType::Recent
            } else {
                SectionType::Chats
            }));

            let chats: Vec<model::Chat> = local_chat_ids
                .iter()
                .filter(|id| !found_chat_ids.contains(id))
                .filter_map(|id| known_chat(&session, *id))
                .collect();

            found_chat_ids.append(&mut local_chat_ids);
            list.extend_from_slice(&chats);
        }

        // Show the empty page if there are no results after the first part of the search
        if list.n_items() == 0 {
            imp.stack.set_visible_child_name("empty");
        }

        // If the query is empty, we can stop the search here as we just need the
        // recently found chats that the previous search call returned.
        if query.is_empty() {
            return;
        }

        // Search known chats on server
        for query in &queries {
            if found_chat_ids.len() as i32 >= MAX_KNOWN_CHATS {
                break;
            }
            match tdlib::functions::search_chats_on_server(
                query.clone(),
                None,
                MAX_KNOWN_CHATS - found_chat_ids.len() as i32,
                session.client_().id(),
            )
            .await
            {
                Ok(tdlib::enums::Chats::Chats(data)) if !data.chat_ids.is_empty() => {
                    if found_chat_ids.is_empty() {
                        list.append(&Section::new(SectionType::Chats));
                    }

                    let chats: Vec<model::Chat> = data
                        .chat_ids
                        .into_iter()
                        .filter_map(|id| {
                            if found_chat_ids.contains(&id) {
                                None
                            } else {
                                found_chat_ids.push(id);
                                known_chat(&session, id)
                            }
                        })
                        .collect();

                    list.extend_from_slice(&chats);
                }
                Err(e) => {
                    log::warn!("Error searching chats on server: {:?}", e);
                }
                _ => {}
            }
        }

        if found_chat_ids.len() as i32 >= MAX_KNOWN_CHATS {
            return;
        }

        // Search contacts
        for query in &queries {
            if found_chat_ids.len() as i32 >= MAX_KNOWN_CHATS {
                break;
            }
            match tdlib::functions::search_contacts(
                query.clone(),
                MAX_KNOWN_CHATS - found_chat_ids.len() as i32,
                session.client_().id(),
            )
            .await
            {
                Ok(tdlib::enums::Users::Users(data)) if !data.user_ids.is_empty() => {
                    if found_chat_ids.is_empty() {
                        list.append(&Section::new(SectionType::Chats));
                    }

                    let users: Vec<model::User> = data
                        .user_ids
                        .into_iter()
                        .filter_map(|id| {
                            // The user IDs are the same as their respective private chat IDs,
                            // so we can just check for chat IDs here.
                            if found_chat_ids.contains(&id) {
                                None
                            } else {
                                found_chat_ids.push(id);
                                Some(session.user_or_fetch(id))
                            }
                        })
                        .collect();

                    list.extend_from_slice(&users);
                }
                Err(e) => {
                    log::warn!("Error searching contacts: {:?}", e);
                }
                _ => {}
            }
        }

        // Search public chats
        match tdlib::functions::search_public_chats(query, None, session.client_().id()).await {
            Ok(tdlib::enums::Chats::Chats(data)) if !data.chat_ids.is_empty() => {
                list.append(&Section::new(SectionType::Global));

                let chats: Vec<model::Chat> = data
                    .chat_ids
                    .into_iter()
                    .filter_map(|id| {
                        if found_chat_ids.contains(&id) {
                            None
                        } else {
                            known_chat(&session, id)
                        }
                    })
                    .collect();

                list.extend_from_slice(&chats);
            }
            Err(e) => {
                log::warn!("Error searching public chats: {:?}", e);
            }
            _ => {}
        }
    }

    #[template_callback]
    async fn list_activate(&self, position: u32) {
        let item = self.imp().selection.item(position).unwrap();
        let session = self.session().unwrap();

        // A found user is listed instead of their private chat, whose id is
        // the id of the user, when the session has no such chat yet.
        let chat_id = if let Some(chat) = item.downcast_ref::<model::Chat>() {
            chat.id()
        } else if let Some(user) = item.downcast_ref::<model::User>() {
            user.id()
        } else {
            // A section title.
            return;
        };

        // Close the search, and open the chat as a tap on its row in the
        // chat list does: on a phone, the chat is shown instead of the list.
        self.emit_by_name::<()>("close", &[]);
        utils::ancestor::<_, ui::Session>(self).open_chat(chat_id);

        if let Err(e) =
            tdlib::functions::add_recently_found_chat(chat_id, session.client_().id()).await
        {
            log::warn!("Failed to add recently found chat: {:?}", e);
        }
    }
}

/// The chat of a search result, or `None` if the session does not know it yet.
///
/// TDLib sends the `updateNewChat` of every found chat before the result, but
/// the result can reach the search before that update reaches the session.
/// Such a chat is left out of the results instead of panicking.
fn known_chat(session: &model::ClientStateSession, id: ChatId) -> Option<model::Chat> {
    let chat = session.try_chat(id);
    if chat.is_none() {
        log::warn!("Search result {id} is not a known chat yet, leaving it out");
    }
    chat
}
