use std::cell::Cell;
use std::cell::OnceCell;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::OnceLock;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use glib::clone;
use glib::closure;
use glib::subclass::Signal;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::CompositeTemplate;

use crate::expressions;
use crate::i18n::gettext_f;
use crate::i18n::ngettext_f;
use crate::model;
use crate::strings;
use crate::types::ClientId;
use crate::types::MessageId;
use crate::ui;
use crate::utils;

mod gifts;
mod members;
mod shared_media;
mod user_actions;

use members::MemberAction;
use members::MyRights;
use shared_media::SharedMediaKind;
use shared_media::SharedMediaTile;
use user_actions::UserAction;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/content/chat_info_window.ui")]
    pub(crate) struct ChatInfoWindow {
        pub(super) chat: OnceCell<model::Chat>,
        #[template_child]
        pub(super) toast_overlay: TemplateChild<adw::ToastOverlay>,
        #[template_child]
        pub(super) name_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) subtitle_label: TemplateChild<gtk::Inscription>,
        #[template_child]
        pub(super) user_actions_box: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) message_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) user_menu_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub(super) info_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub(super) management_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub(super) members_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub(super) scrolled_window: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub(super) shared_media_box: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) shared_stack: TemplateChild<adw::ViewStack>,
        #[template_child]
        pub(super) media_grid: TemplateChild<gtk::FlowBox>,
        #[template_child]
        pub(super) files_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub(super) links_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub(super) voice_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub(super) music_list: TemplateChild<gtk::ListBox>,
        #[template_child]
        pub(super) gifts_grid: TemplateChild<gtk::FlowBox>,
        #[template_child]
        pub(super) search_entry: TemplateChild<gtk::SearchEntry>,
        #[template_child]
        pub(super) no_results_label: TemplateChild<gtk::Label>,
        /// The loading state of every shared media section, in tab order.
        pub(super) sections: RefCell<Vec<super::Section>>,
        /// The number of tabs whose first page did not arrive yet.
        pub(super) first_pages_pending: Cell<usize>,
        /// The text searched for in the lists of the shared media, in lower
        /// case, or empty.
        pub(super) query: RefCell<String>,
        /// Changes with every new search, so that the pages of an older one
        /// are dropped.
        pub(super) search_generation: Cell<u64>,
        /// The gifts of a user, and their loading state.
        pub(super) gifts: RefCell<gifts::Gifts>,
        /// The loading state of the members of a group.
        pub(super) members: RefCell<super::Members>,
        /// What the user may do in the group.
        pub(super) rights: Cell<MyRights>,
        /// The primary invite link of the group, empty if it has none or the
        /// user may not see it.
        pub(super) invite_link: RefCell<String>,
        pub(super) invite_link_row: RefCell<Option<adw::ActionRow>>,
        /// The rows of the members list, with who they are.
        pub(super) member_rows: RefCell<Vec<super::MemberRow>>,
        /// The rows of the management group, in order.
        pub(super) management_rows: RefCell<Vec<adw::PreferencesRow>>,
        /// Where the owner types the username of a public group.
        pub(super) username_row: RefCell<Option<adw::EntryRow>>,
        /// The last toast of an action, see `toast`.
        pub(super) last_toast: RefCell<Option<adw::Toast>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ChatInfoWindow {
        const NAME: &'static str = "PaplChatInfoWindow";
        type Type = super::ChatInfoWindow;
        type ParentType = adw::Dialog;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_callbacks();

            for action in [
                UserAction::Block,
                UserAction::Unblock,
                UserAction::ReportSpam,
            ] {
                klass.install_action(
                    &format!("profile.{}", action.name()),
                    None,
                    move |obj, _, _| obj.on_user_action(action),
                );
            }
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for ChatInfoWindow {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                // Emitted with the id of a shared media, file, link or voice
                // message that was activated, so that the chat history shows
                // it. The dialog closes itself right after.
                vec![
                    Signal::builder("jump-to-message")
                        .param_types([i64::static_type()])
                        .build(),
                    // Emitted with the chat whose profile is to be shown,
                    // e.g. the private chat of a member of the group.
                    Signal::builder("open-profile")
                        .param_types([model::Chat::static_type()])
                        .build(),
                    // Emitted with the supergroup chat that a basic group
                    // became, so that it is opened instead. The dialog
                    // closes itself right after.
                    Signal::builder("chat-upgraded")
                        .param_types([model::Chat::static_type()])
                        .build(),
                    // Emitted with the private chat of the profile when the
                    // Message button is clicked, so that it is opened.
                    Signal::builder("open-chat")
                        .param_types([model::Chat::static_type()])
                        .build(),
                ]
            })
        }

        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![glib::ParamSpecObject::builder::<model::Chat>("chat")
                    .construct_only()
                    .build()]
            })
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "chat" => self.chat.set(value.get().unwrap()).unwrap(),
                _ => unimplemented!(),
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            let obj = self.obj();

            match pspec.name() {
                "chat" => obj.chat().to_value(),
                _ => unimplemented!(),
            }
        }

        fn constructed(&self) {
            self.parent_constructed();
            self.obj().setup_window();
        }
    }

    impl WidgetImpl for ChatInfoWindow {}
    impl AdwDialogImpl for ChatInfoWindow {}

    #[gtk::template_callbacks]
    impl ChatInfoWindow {
        #[template_callback]
        fn on_key_pressed(
            &self,
            key: gdk::Key,
            _: u32,
            modifier: gdk::ModifierType,
            _: &gtk::EventControllerKey,
        ) -> glib::Propagation {
            if key == gdk::Key::w && modifier == gdk::ModifierType::CONTROL_MASK {
                self.obj().close();
                return glib::Propagation::Stop;
            }

            glib::Propagation::Proceed
        }

        #[template_callback]
        fn on_message_clicked(&self) {
            self.obj().open_chat();
        }

        #[template_callback]
        fn on_edge_reached(&self, pos: gtk::PositionType) {
            if pos == gtk::PositionType::Bottom {
                self.obj().load_more_of_visible_section();
            }
        }

        #[template_callback]
        fn on_visible_page_changed(&self) {
            let obj = self.obj();
            obj.load_members_if_visible();
            // The media and the gifts have nothing to search in that is shown.
            self.search_entry.set_visible(!matches!(
                self.shared_stack.visible_child_name().as_deref(),
                Some("media" | "gifts")
            ));
            obj.update_no_results();
            obj.load_while_searching();
            // The new tab may be shorter than the viewport, in which case
            // scrolling to the bottom never happens.
            obj.fill_viewport_if_needed();
        }

        #[template_callback]
        fn on_search_changed(&self) {
            let query = self.search_entry.text().trim().to_lowercase();
            let obj = self.obj();
            obj.search_members(query.clone());
            obj.search_shared_media(query);
        }
    }
}

glib::wrapper! {
    pub(crate) struct ChatInfoWindow(ObjectSubclass<imp::ChatInfoWindow>)
        @extends gtk::Widget, adw::Dialog,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::ShortcutManager;
}

/// Where the members of the chat come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum MembersSource {
    /// Not a group, or a channel the user does not administer.
    #[default]
    None,
    /// A basic group, whose members come all at once with its full info.
    BasicGroup,
    /// A supergroup of this id, whose members come page by page.
    Supergroup(i64),
}

/// A row of the members list and the member it shows.
#[derive(Debug)]
pub(crate) struct MemberRow {
    row: adw::ActionRow,
    sender: tdlib::enums::MessageSender,
    role: Option<members::Role>,
    actions: Vec<MemberAction>,
}

/// The loading state of the members of a group.
#[derive(Debug, Default)]
pub(crate) struct Members {
    source: MembersSource,
    /// The number of members loaded, where the next page starts.
    offset: i32,
    is_loading: bool,
    is_complete: bool,
    /// Whether the first page arrived, see `members_first_page_done`.
    first_page_done: bool,
    /// The text searched for, in lower case, or empty.
    query: String,
    /// Changes with every new search or reload, so that the pages of an
    /// older one are dropped.
    generation: u64,
}

/// The loading state of one tab of the shared media, e.g. the files.
#[derive(Debug)]
pub(crate) struct Section {
    kind: SharedMediaKind,
    /// The id of the message to continue the search from, 0 at the start.
    next_from_message_id: Cell<MessageId>,
    is_loading: Cell<bool>,
    is_complete: Cell<bool>,
}

impl ChatInfoWindow {
    pub(crate) fn new(chat: &model::Chat) -> Self {
        glib::Object::builder().property("chat", chat).build()
    }

    /// Calls `f` with the id of a shared message the user activated, so that
    /// the chat history can show it.
    pub(crate) fn connect_jump_to_message<F: Fn(&Self, MessageId) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "jump-to-message",
            false,
            glib::closure_local!(move |obj: &Self, message_id: i64| f(obj, message_id)),
        )
    }

    /// Calls `f` with a chat whose profile is to be shown, e.g. the private
    /// chat of a member of the group.
    pub(crate) fn connect_open_profile<F: Fn(&Self, model::Chat) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "open-profile",
            false,
            glib::closure_local!(move |obj: &Self, chat: model::Chat| f(obj, chat)),
        )
    }

    /// Calls `f` with the supergroup chat that the basic group of the dialog
    /// became when it was made public.
    pub(crate) fn connect_chat_upgraded<F: Fn(&Self, model::Chat) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "chat-upgraded",
            false,
            glib::closure_local!(move |obj: &Self, chat: model::Chat| f(obj, chat)),
        )
    }

    /// Calls `f` with the private chat of the profile when the user wants to
    /// write to its user, from the Message button.
    pub(crate) fn connect_open_chat<F: Fn(&Self, model::Chat) + 'static>(
        &self,
        f: F,
    ) -> glib::SignalHandlerId {
        self.connect_closure(
            "open-chat",
            false,
            glib::closure_local!(move |obj: &Self, chat: model::Chat| f(obj, chat)),
        )
    }

    fn setup_window(&self) {
        let imp = self.imp();
        let chat_expression = Self::this_expression("chat");

        // Bind the name
        expressions::chat_display_name(&chat_expression).bind(
            &*imp.name_label,
            "label",
            Some(self),
        );

        match self.chat().unwrap().chat_type() {
            model::ChatType::Private(user) => {
                self.setup_user_info(&user);
            }
            model::ChatType::BasicGroup(basic_group) => {
                self.setup_basic_group_info(&basic_group);
            }
            model::ChatType::Supergroup(supergroup) => {
                self.setup_supergroup_info(&supergroup);
            }
            model::ChatType::Secret(secret) => {
                self.setup_user_info(&secret.user_());
            }
        }

        self.setup_user_actions();
        self.setup_shared_media();
    }

    fn setup_user_info(&self, user: &model::User) {
        let imp = self.imp();

        // Online status or bot label
        if let tdlib::enums::UserType::Bot(_) = user.user_type().0 {
            imp.subtitle_label.set_text(Some(&gettext("bot")));
        } else {
            model::User::this_expression("status")
                .chain_closure::<String>(closure!(
                    |_: glib::Object, status: model::BoxedUserStatus| {
                        strings::user_status(&status.0)
                    }
                ))
                .bind(&*imp.subtitle_label, "text", Some(user));
        }

        // Phone number
        if !user.phone_number().is_empty() {
            let row = new_property_row(&gettext("Mobile"), &format!("+{}", user.phone_number()));
            self.make_row_copyable(&row);
            imp.info_list.append(&row);
        }

        // Username
        if !user.username().is_empty() {
            let row = new_property_row(&gettext("Username"), &format!("@{}", user.username()));
            self.make_row_copyable(&row);
            imp.info_list.append(&row);
        }

        self.update_info_list_visibility();
    }

    fn setup_basic_group_info(&self, basic_group: &model::BasicGroup) {
        let client_id = self.chat().unwrap().session_().client_().id();
        let basic_group_id = basic_group.id();
        let imp = self.imp();

        // Members number
        model::BasicGroup::this_expression("member-count")
            .chain_closure::<String>(closure!(|_: glib::Object, member_count: i32| {
                ngettext_f(
                    "{num} member",
                    "{num} members",
                    member_count as u32,
                    &[("num", &member_count.to_string())],
                )
            }))
            .bind(&*imp.subtitle_label, "text", Some(basic_group));

        self.update_info_list_visibility();

        self.set_rights(&basic_group.status().0);
        imp.members.borrow_mut().source = MembersSource::BasicGroup;
        imp.members_list.set_filter_func(clone!(
            #[weak(rename_to = obj)]
            self,
            #[upgrade_or]
            true,
            move |row| members::row_matches(row, &obj.imp().members.borrow().query)
        ));
        self.setup_management();

        // Full info
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let result =
                    tdlib::functions::get_basic_group_full_info(basic_group_id, client_id).await;
                match result {
                    Ok(tdlib::enums::BasicGroupFullInfo::BasicGroupFullInfo(full_info)) => {
                        obj.setup_basic_group_full_info(full_info);
                    }
                    Err(e) => {
                        log::warn!("Failed to get basic group full info: {e:?}");
                        obj.members_first_page_done(false);
                    }
                }
            }
        ));
    }

    fn setup_basic_group_full_info(&self, basic_group_full_info: tdlib::types::BasicGroupFullInfo) {
        let imp = self.imp();

        // Description
        if !basic_group_full_info.description.is_empty() {
            let row = new_property_row(&gettext("Description"), &basic_group_full_info.description);
            self.make_row_copyable(&row);
            imp.info_list.append(&row);
        }

        self.update_info_list_visibility();
        self.set_invite_link(basic_group_full_info.invite_link);
        self.show_basic_group_members(basic_group_full_info.members);
    }

    fn setup_supergroup_info(&self, supergroup: &model::Supergroup) {
        let client_id = self.chat().unwrap().session_().client_().id();
        let supergroup_id = supergroup.id();
        let imp = self.imp();

        // Members number
        model::Supergroup::this_expression("member-count")
            .chain_closure::<String>(closure!(|_: glib::Object, member_count: i32| {
                ngettext_f(
                    "{num} member",
                    "{num} members",
                    member_count as u32,
                    &[("num", &member_count.to_string())],
                )
            }))
            .bind(&*imp.subtitle_label, "text", Some(supergroup));

        // Link, shown while the group is public
        let row = new_property_row(&gettext("Link"), "");
        self.make_row_copyable(&row);
        model::Supergroup::this_expression("username")
            .chain_closure::<String>(closure!(|_: model::Supergroup, username: String| {
                format!("https://t.me/{username}")
            }))
            .bind(&row, "subtitle", Some(supergroup));
        supergroup
            .bind_property("username", &row, "visible")
            .transform_to(|_, username: String| Some(!username.is_empty()))
            .sync_create()
            .build();
        row.connect_visible_notify(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| obj.update_info_list_visibility()
        ));
        imp.info_list.append(&row);

        self.update_info_list_visibility();

        self.set_rights(&supergroup.status().0);
        // The members of a channel are of interest only to its admins.
        if !supergroup.is_channel() || imp.rights.get().is_admin() {
            imp.members.borrow_mut().source = MembersSource::Supergroup(supergroup_id);
            self.load_members_page();
        }
        self.setup_management();

        // Full info
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let result =
                    tdlib::functions::get_supergroup_full_info(supergroup_id, client_id).await;
                match result {
                    Ok(tdlib::enums::SupergroupFullInfo::SupergroupFullInfo(full_info)) => {
                        obj.setup_supergroup_full_info(full_info);
                    }
                    Err(e) => {
                        log::warn!("Failed to get supergroup full info: {e:?}");
                    }
                }
            }
        ));
    }

    fn setup_supergroup_full_info(&self, supergroup_full_info: tdlib::types::SupergroupFullInfo) {
        let imp = self.imp();

        // Description
        if !supergroup_full_info.description.is_empty() {
            let row = new_property_row(&gettext("Description"), &supergroup_full_info.description);
            self.make_row_copyable(&row);
            imp.info_list.append(&row);
        }

        self.update_info_list_visibility();
        self.set_invite_link(supergroup_full_info.invite_link);
    }

    fn setup_shared_media(&self) {
        let imp = self.imp();

        Self::reset_sections(imp);

        imp.media_grid.connect_child_activated(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, child| {
                if let Some(tile) = child.child().and_downcast::<SharedMediaTile>() {
                    obj.jump_to_message(tile.message_id());
                }
            }
        ));

        for list in [
            &*imp.files_list,
            &*imp.links_list,
            &*imp.voice_list,
            &*imp.music_list,
        ] {
            list.connect_row_activated(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_, row| {
                    obj.jump_to_message(shared_media::row_message_id(row));
                }
            ));
            list.set_filter_func(clone!(
                #[weak(rename_to = obj)]
                self,
                #[upgrade_or]
                true,
                move |row| {
                    let query = obj.imp().query.borrow();
                    shared_media::row_matches(row, &query)
                }
            ));
        }

        // The first page of every tab tells whether the tab has anything at
        // all, as in Telegram, where only the tabs with content are shown.
        // The members, and the gifts of a user, count as tabs too.
        let has_members = imp.members.borrow().source != MembersSource::None;
        let has_gifts = self.setup_gifts();
        imp.first_pages_pending
            .set(SharedMediaKind::ALL.len() + usize::from(has_members) + usize::from(has_gifts));
        if has_gifts {
            self.load_gifts_page();
        }
        for index in 0..SharedMediaKind::ALL.len() {
            self.load_section(index);
        }
    }

    fn reset_sections(imp: &imp::ChatInfoWindow) {
        *imp.sections.borrow_mut() = SharedMediaKind::ALL
            .iter()
            .map(|kind| Section {
                kind: *kind,
                next_from_message_id: Cell::new(0),
                is_loading: Cell::new(false),
                is_complete: Cell::new(false),
            })
            .collect();
    }

    /// Searches the lists for `query`, in lower case, or shows all of their
    /// messages if it is empty. TDLib finds the messages (searchChatMessages
    /// with the query), page by page as the list is scrolled, and of them
    /// the rows that match in what they show, e.g. the name of a file, are
    /// shown.
    fn search_shared_media(&self, query: String) {
        let imp = self.imp();
        if *imp.query.borrow() == query {
            return;
        }
        imp.query.replace(query);
        imp.search_generation.set(imp.search_generation.get() + 1);

        // The lists start again with the first page of the new search.
        for list in [
            &*imp.files_list,
            &*imp.links_list,
            &*imp.voice_list,
            &*imp.music_list,
        ] {
            list.remove_all();
        }
        for section in imp.sections.borrow().iter() {
            if section.kind != SharedMediaKind::Media {
                section.next_from_message_id.set(0);
                section.is_loading.set(false);
                section.is_complete.set(false);
            }
        }
        self.update_no_results();
        self.load_while_searching();
    }

    /// Loads the first page of the search in the visible list, if it is not
    /// loaded yet; the next ones are loaded as the list is scrolled.
    fn load_while_searching(&self) {
        let imp = self.imp();
        if imp.query.borrow().is_empty() {
            return;
        }
        let Some((index, _)) = self.visible_list() else {
            return;
        };
        let not_started = imp.sections.borrow().get(index).is_some_and(|section| {
            section.next_from_message_id.get() == 0 && !section.is_complete.get()
        });
        if not_started {
            self.load_section(index);
        }
    }

    /// The visible tab if it is a list, with its index.
    fn visible_list(&self) -> Option<(usize, gtk::ListBox)> {
        let name = self.imp().shared_stack.visible_child_name()?;
        let index = SharedMediaKind::ALL
            .iter()
            .position(|kind| Self::page_name(*kind) == name.as_str())?;
        let list = self
            .section_widget(SharedMediaKind::ALL[index])
            .downcast::<gtk::ListBox>()
            .ok()?;
        Some((index, list))
    }

    /// Says that nothing was found when no row of the visible list matches
    /// the search, once all of it is loaded.
    fn update_no_results(&self) {
        let imp = self.imp();
        if imp.shared_stack.visible_child_name().as_deref() == Some("members") {
            let members = imp.members.borrow();
            let empty = !members.query.is_empty()
                && members.is_complete
                && !any_row_visible(&imp.members_list);
            imp.no_results_label.set_visible(empty);
            return;
        }
        let empty = !imp.query.borrow().is_empty()
            && self.visible_list().is_some_and(|(index, list)| {
                let is_complete = imp
                    .sections
                    .borrow()
                    .get(index)
                    .is_some_and(|section| section.is_complete.get());
                is_complete && !any_row_visible(&list)
            });
        imp.no_results_label.set_visible(empty);
    }

    fn jump_to_message(&self, message_id: MessageId) {
        if message_id == 0 {
            return;
        }

        self.emit_by_name::<()>("jump-to-message", &[&message_id]);
        self.close();
    }

    fn page_name(kind: SharedMediaKind) -> &'static str {
        match kind {
            SharedMediaKind::Media => "media",
            SharedMediaKind::Files => "files",
            SharedMediaKind::Links => "links",
            SharedMediaKind::Voice => "voice",
            SharedMediaKind::Music => "music",
        }
    }

    fn load_more_of_visible_section(&self) {
        let imp = self.imp();
        let Some(name) = imp.shared_stack.visible_child_name() else {
            return;
        };
        if name == "members" {
            self.load_members_page();
            return;
        }
        if name == "gifts" {
            self.load_gifts_page();
            return;
        }

        let index = SharedMediaKind::ALL
            .iter()
            .position(|kind| Self::page_name(*kind) == name.as_str());

        if let Some(index) = index {
            self.load_section(index);
        }
    }

    /// Loads the next page of the visible tab while the content does not
    /// fill the viewport, as scrolling, and so loading more, is not possible
    /// then.
    fn fill_viewport_if_needed(&self) {
        let imp = self.imp();
        if !imp.shared_media_box.is_visible() {
            return;
        }

        let adjustment = imp.scrolled_window.vadjustment();
        if adjustment.upper() <= adjustment.page_size() + 1.0 {
            self.load_more_of_visible_section();
        }
    }

    fn load_section(&self, index: usize) {
        let imp = self.imp();
        let sections = imp.sections.borrow();
        let Some(section) = sections.get(index) else {
            return;
        };

        if section.is_loading.get() || section.is_complete.get() {
            return;
        }
        section.is_loading.set(true);

        let kind = section.kind;
        let from_id = section.next_from_message_id.get();
        let chat = self.chat().unwrap().clone();
        let generation = imp.search_generation.get();
        let query = if kind == SharedMediaKind::Media {
            String::new()
        } else {
            imp.query.borrow().clone()
        };

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let limit = if from_id == 0 {
                    kind.first_page_size()
                } else {
                    kind.page_size()
                };

                let result = chat
                    .search_filtered_messages(kind.filter(), &query, from_id, limit)
                    .await;

                if obj.imp().search_generation.get() != generation {
                    // The search changed meanwhile, and so did the list. The
                    // tabs are still shown once every first page is in.
                    if from_id == 0 && generation == 0 {
                        obj.first_page_done();
                    }
                    return;
                }
                obj.handle_section_page(index, from_id, generation, result);
            }
        ));
    }

    fn handle_section_page(
        &self,
        index: usize,
        from_id: MessageId,
        generation: u64,
        result: Result<model::FilteredSearchPage, tdlib::types::Error>,
    ) {
        let imp = self.imp();

        'page: {
            let sections = imp.sections.borrow();
            let Some(section) = sections.get(index) else {
                return;
            };
            section.is_loading.set(false);

            let page = match result {
                Ok(page) => page,
                Err(e) => {
                    log::warn!("Failed to load the shared {:?}: {e:?}", section.kind);
                    section.is_complete.set(true);
                    break 'page;
                }
            };

            let kind = section.kind;
            // Only the first pages without a search tell which tabs have
            // anything at all.
            let is_first_page = from_id == 0 && generation == 0;

            // TDLib may answer the next page with the message it started from.
            let messages: Vec<_> = page
                .messages
                .into_iter()
                .filter(|message| from_id == 0 || message.id() != from_id)
                .collect();

            section.next_from_message_id.set(page.next_from_message_id);
            section
                .is_complete
                .set(page.next_from_message_id == 0 || messages.is_empty());

            for message in &messages {
                self.append_shared_message(kind, message);
            }

            if is_first_page {
                imp.shared_stack
                    .page(&self.section_widget(kind))
                    .set_visible(!messages.is_empty());
            }
        }

        if from_id == 0 && generation == 0 {
            self.first_page_done();
        }
        self.update_no_results();

        // Wait for the new content to be allocated before measuring it.
        glib::idle_add_local_once(clone!(
            #[weak(rename_to = obj)]
            self,
            move || obj.fill_viewport_if_needed()
        ));
    }

    /// Counts the first page of a tab as arrived, see `show_shared_media`.
    fn first_page_done(&self) {
        let imp = self.imp();
        let pending = imp.first_pages_pending.get().saturating_sub(1);
        imp.first_pages_pending.set(pending);
        if pending == 0 {
            self.show_shared_media();
        }
    }

    /// Shows the shared media once the first page of every tab arrived, with
    /// the first tab that has content, in tab order, selected, so that the
    /// tabs do not jump around while they arrive.
    fn show_shared_media(&self) {
        let imp = self.imp();

        // The members of a group come first.
        if imp.shared_stack.page(&*imp.members_list).is_visible() {
            imp.shared_stack.set_visible_child_name("members");
            imp.search_entry.set_visible(true);
            imp.shared_media_box.set_visible(true);
            return;
        }

        let first_visible = SharedMediaKind::ALL.iter().copied().find(|kind| {
            imp.shared_stack
                .page(&self.section_widget(*kind))
                .is_visible()
        });

        let Some(first_visible) = first_visible else {
            if imp.shared_stack.page(&*imp.gifts_grid).is_visible() {
                imp.shared_stack.set_visible_child_name("gifts");
                imp.search_entry.set_visible(false);
                imp.shared_media_box.set_visible(true);
                return;
            }
            imp.shared_media_box.set_visible(false);
            return;
        };

        imp.shared_stack
            .set_visible_child_name(Self::page_name(first_visible));
        imp.search_entry
            .set_visible(first_visible != SharedMediaKind::Media);
        imp.shared_media_box.set_visible(true);
    }

    fn section_widget(&self, kind: SharedMediaKind) -> gtk::Widget {
        let imp = self.imp();
        match kind {
            SharedMediaKind::Media => imp.media_grid.get().upcast(),
            SharedMediaKind::Files => imp.files_list.get().upcast(),
            SharedMediaKind::Links => imp.links_list.get().upcast(),
            SharedMediaKind::Voice => imp.voice_list.get().upcast(),
            SharedMediaKind::Music => imp.music_list.get().upcast(),
        }
    }

    fn append_shared_message(&self, kind: SharedMediaKind, message: &model::Message) {
        let imp = self.imp();

        match kind {
            SharedMediaKind::Media => {
                if let Some(tile) = SharedMediaTile::new(message) {
                    imp.media_grid.append(&tile);
                }
            }
            SharedMediaKind::Files => {
                if let Some(row) = shared_media::file_row(message) {
                    imp.files_list.append(&row);
                }
            }
            SharedMediaKind::Links => {
                imp.links_list.append(&shared_media::link_row(message));
            }
            SharedMediaKind::Voice => {
                if let Some(row) = shared_media::voice_row(message) {
                    imp.voice_list.append(&row);
                }
            }
            SharedMediaKind::Music => {
                if let Some(row) = shared_media::music_row(message) {
                    imp.music_list.append(&row);
                }
            }
        }
    }

    /// Shows the tab named `page` and activates its `index`th item, as a
    /// click does. Returns whether there was such an item. Used by the
    /// automation of the end-to-end tests.
    pub(crate) fn activate_shared_item(&self, page: &str, index: i32) -> bool {
        let imp = self.imp();
        if page == "members" {
            imp.shared_stack.set_visible_child_name(page);
            return imp
                .members_list
                .row_at_index(index)
                .map(|row| row.activate())
                .is_some();
        }
        if page == "gifts" {
            imp.shared_stack.set_visible_child_name(page);
            return imp
                .gifts_grid
                .child_at_index(index)
                .map(|child| child.activate())
                .is_some();
        }
        let Some(kind) = SharedMediaKind::ALL
            .iter()
            .copied()
            .find(|kind| Self::page_name(*kind) == page)
        else {
            return false;
        };

        imp.shared_stack.set_visible_child_name(page);

        match self.section_widget(kind).downcast::<gtk::FlowBox>() {
            Ok(grid) => grid
                .child_at_index(index)
                .map(|child| child.activate())
                .is_some(),
            Err(widget) => widget
                .downcast::<gtk::ListBox>()
                .ok()
                .and_then(|list| list.row_at_index(index))
                .map(|row| row.activate())
                .is_some(),
        }
    }

    /// What the end-to-end tests check of the members and the management
    /// of a group: the visible tab, if the tabs are shown, a line for every member (their id, role
    /// and the actions of their menu), the titles of the management rows,
    /// and the invite link.
    pub(crate) fn automation_state(&self) -> String {
        let imp = self.imp();
        // No tab while the tabs are hidden, e.g. before they all arrived.
        let page = imp
            .shared_media_box
            .is_visible()
            .then(|| imp.shared_stack.visible_child_name())
            .flatten()
            .unwrap_or_default();
        let mut out = format!("profile-page\t{page}\n");
        if imp.user_actions_box.is_visible() {
            let actions: Vec<_> = self.user_actions().iter().map(|a| a.name()).collect();
            out.push_str(&format!(
                "profile-actions\t{}\t{}\n",
                if imp.message_button.is_visible() {
                    "message"
                } else {
                    ""
                },
                actions.join(",")
            ));
        }
        for gift in imp.gifts.borrow().shown() {
            out.push_str(&format!("gift\t{}\t{}\n", gift.title, gift.subtitle));
        }
        for member in imp.member_rows.borrow().iter() {
            if !member.row.is_child_visible() {
                continue;
            }
            let actions: Vec<_> = member.actions.iter().map(|a| a.name()).collect();
            out.push_str(&format!(
                "member\t{}\t{}\t{}\n",
                members::sender_id(&member.sender),
                member.role.map(|r| format!("{r:?}")).unwrap_or_default(),
                actions.join(",")
            ));
        }
        if imp.management_group.is_visible() {
            let titles: Vec<_> = imp
                .management_rows
                .borrow()
                .iter()
                .map(|row| row.title().to_string())
                .collect();
            out.push_str(&format!("management\t{}\n", titles.join("\t")));
        }
        let username = self.username();
        if !username.is_empty() {
            out.push_str(&format!("public-link\t{username}\n"));
        }
        let link = imp.invite_link.borrow();
        if !link.is_empty() {
            out.push_str(&format!("invite-link\t{link}\n"));
        }
        out
    }

    /// Does `action` with the member `id`, as their menu does; a removal is
    /// not confirmed. Returns whether the member has that action. Used by
    /// the automation of the end-to-end tests.
    pub(crate) fn automation_member_action(&self, id: i64, action: &str) -> bool {
        let found = self.imp().member_rows.borrow().iter().find_map(|member| {
            let action = member
                .actions
                .iter()
                .copied()
                .find(|a| a.name() == action)?;
            (members::sender_id(&member.sender) == id).then(|| (member.sender.clone(), action))
        });
        let Some((sender, action)) = found else {
            return false;
        };
        if action == MemberAction::Remove {
            let name = self.sender_name(&sender);
            self.remove_member(sender, name);
        } else {
            self.on_member_action(sender, action);
        }
        true
    }

    /// Does what a management row does, by `what`: `copy-link`,
    /// `create-link`, `reset-link` (not confirmed), `approve` with `arg`
    /// "true" or "false", `username` to make the group public with `arg`
    /// (private if empty), or `search` for `arg` in the members; in the
    /// profile of a user, `message` as the Message button does, and `block`,
    /// `unblock` or `report-spam` as the items of its menu do, confirmations
    /// included. Used by the automation of the end-to-end tests.
    pub(crate) fn automation_manage(&self, what: &str, arg: &str) -> bool {
        let imp = self.imp();
        match what {
            "copy-link" => self.copy_invite_link(),
            "create-link" => self.create_invite_link(),
            "reset-link" => utils::spawn(clone!(
                #[weak(rename_to = obj)]
                self,
                async move {
                    obj.replace_invite_link().await;
                }
            )),
            "approve" => {
                let switch = imp
                    .management_rows
                    .borrow()
                    .iter()
                    .find_map(|row| row.clone().downcast::<adw::SwitchRow>().ok());
                let Some(switch) = switch else {
                    return false;
                };
                switch.set_active(arg == "true");
            }
            // As the apply button of the row of the public link does, but a
            // basic group becomes a supergroup without asking.
            "username" => self.apply_username(arg, true),
            "search" => {
                imp.shared_stack.set_visible_child_name("members");
                imp.search_entry.set_text(arg);
            }
            "message" if imp.message_button.is_visible() => imp.message_button.emit_clicked(),
            action => {
                let Some(action) = self.user_actions().into_iter().find(|a| a.name() == action)
                else {
                    return false;
                };
                self.on_user_action(action);
            }
        }
        true
    }

    fn update_info_list_visibility(&self) {
        let info_list = &self.imp().info_list;
        let mut row = info_list.first_child();
        let mut any_visible = false;
        while let Some(widget) = row {
            any_visible |= widget.is_visible();
            row = widget.next_sibling();
        }
        info_list.set_visible(any_visible);
    }

    fn make_row_copyable(&self, action_row: &adw::ActionRow) {
        action_row.set_activatable(true);
        action_row.connect_activated(clone!(
            #[weak(rename_to = obj)]
            self,
            move |action_row| {
                action_row.clipboard().set_text(&action_row.title());

                let toast = adw::Toast::new(&gettext("Copied to clipboard"));
                obj.imp().toast_overlay.add_toast(toast);
            }
        ));
    }

    pub(crate) fn chat(&self) -> Option<&model::Chat> {
        self.imp().chat.get()
    }
}

/// The members of a group and its management.
impl ChatInfoWindow {
    fn client_id(&self) -> ClientId {
        self.chat().unwrap().session_().client_().id()
    }

    /// Tells the outcome of an action; it replaces that of an earlier one,
    /// which is out of date by then.
    fn toast(&self, title: &str) {
        let imp = self.imp();
        if let Some(previous) = imp.last_toast.take() {
            previous.dismiss();
        }
        let toast = adw::Toast::new(title);
        imp.toast_overlay.add_toast(toast.clone());
        imp.last_toast.replace(Some(toast));
    }

    /// Takes what the user may do in the group from their `status` in it.
    fn set_rights(&self, status: &tdlib::enums::ChatMemberStatus) {
        let chat = self.chat().unwrap();
        self.imp()
            .rights
            .set(MyRights::new(status, &chat.permissions().0));
    }

    /// The username of the group, empty for a private one.
    fn username(&self) -> String {
        match self.chat().map(model::Chat::chat_type) {
            Some(model::ChatType::Supergroup(supergroup)) => supergroup.username(),
            _ => String::new(),
        }
    }

    /// The public link of the group, if it has a username.
    fn public_link(&self) -> Option<String> {
        Some(self.username())
            .filter(|username| !username.is_empty())
            .map(|username| format!("https://t.me/{username}"))
    }

    /// Puts the username of the group back into its row, e.g. after a
    /// refused change.
    fn reset_username_row(&self) {
        if let Some(row) = &*self.imp().username_row.borrow() {
            row.set_text(&self.username());
        }
    }

    /// Makes the group public with the username in `text`, or private if it
    /// is empty, once TDLib says the username is free. A basic group
    /// becomes a supergroup first, after the user agrees to it, unless
    /// `confirmed`.
    fn apply_username(&self, text: &str, confirmed: bool) {
        let username = members::parse_username(text);
        if username == self.username() {
            self.reset_username_row();
            return;
        }
        let chat = self.chat().unwrap().clone();
        let client_id = self.client_id();

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                if !username.is_empty() {
                    // A basic group is checked as a new chat, 0.
                    let check_id = match chat.chat_type() {
                        model::ChatType::Supergroup(_) => chat.id(),
                        _ => 0,
                    };
                    let result = tdlib::functions::check_chat_username(
                        check_id,
                        username.clone(),
                        client_id,
                    )
                    .await;
                    let problem = match result {
                        Ok(result) => members::username_problem(&result),
                        Err(e) => {
                            log::warn!("Error checking the username {username}: {e:?}");
                            Some(gettext("Couldn't check the link"))
                        }
                    };
                    if let Some(problem) = problem {
                        obj.toast(&problem);
                        obj.reset_username_row();
                        return;
                    }
                }

                match chat.chat_type() {
                    model::ChatType::Supergroup(supergroup) => {
                        obj.set_username(&supergroup, username).await;
                    }
                    model::ChatType::BasicGroup(_) if !username.is_empty() => {
                        if confirmed {
                            obj.make_basic_group_public(username).await;
                        } else {
                            obj.confirm_make_public(username);
                        }
                    }
                    _ => {}
                }
            }
        ));
    }

    async fn set_username(&self, supergroup: &model::Supergroup, username: String) -> bool {
        let is_public = !username.is_empty();
        let result = tdlib::functions::set_supergroup_username(
            supergroup.id(),
            username.clone(),
            self.client_id(),
        )
        .await;
        match result {
            Ok(_) => {
                if let Some(row) = &*self.imp().username_row.borrow() {
                    row.set_text(&username);
                }
                self.toast(&if is_public {
                    gettext("The group is now public")
                } else {
                    gettext("The group is now private")
                });
                true
            }
            Err(e) => {
                log::warn!("Error changing the username of the group: {e:?}");
                self.toast(&gettext("Couldn't change the link"));
                self.reset_username_row();
                false
            }
        }
    }

    fn confirm_make_public(&self, username: String) {
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Make the Group Public?"))
            .body(gettext(
                "A public group is a supergroup: anyone can find and join it, and new members \
                 see its history. The group becomes one for good.",
            ))
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("public", &gettext("_Make Public")),
        ]);
        dialog.set_default_response(Some("public"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("public", adw::ResponseAppearance::Suggested);
        dialog.choose(
            Some(self),
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = obj)]
                self,
                move |response| {
                    if response == "public" {
                        utils::spawn(async move { obj.make_basic_group_public(username).await });
                    } else {
                        obj.reset_username_row();
                    }
                }
            ),
        );
    }

    /// Makes a supergroup of the basic group, gives it `username` and opens
    /// it instead of the basic group.
    async fn make_basic_group_public(&self, username: String) {
        let chat = self.chat().unwrap();
        let session = chat.session_();
        let result = tdlib::functions::upgrade_basic_group_chat_to_supergroup_chat(
            chat.id(),
            self.client_id(),
        )
        .await;
        let new_chat = match result {
            Ok(tdlib::enums::Chat::Chat(data)) => session.try_chat(data.id),
            Err(e) => {
                log::warn!("Error making a supergroup of the group: {e:?}");
                self.toast(&gettext("Couldn't make the group public"));
                self.reset_username_row();
                return;
            }
        };
        let Some(new_chat) = new_chat else {
            log::warn!("The supergroup of the upgraded group is not known");
            return;
        };
        if let model::ChatType::Supergroup(supergroup) = new_chat.chat_type() {
            // The supergroup is already there if this fails; its owner can
            // try again in its profile.
            self.set_username(&supergroup, username).await;
        }
        self.emit_by_name::<()>("chat-upgraded", &[&new_chat]);
        self.close();
    }

    /// Adds the rows to add members and to share the group and manage its
    /// links, those that the rights of the user allow.
    fn setup_management(&self) {
        let imp = self.imp();
        let rights = imp.rights.get();
        let chat = self.chat().unwrap();

        // The owner makes a group public with a username, and private
        // without one; a basic group becomes a supergroup for that.
        let is_group = match chat.chat_type() {
            model::ChatType::BasicGroup(_) => true,
            model::ChatType::Supergroup(supergroup) => !supergroup.is_channel(),
            _ => false,
        };
        if rights.owner && is_group {
            let row = adw::EntryRow::builder()
                .title(gettext("Public Link, empty for a private group"))
                .show_apply_button(true)
                .text(self.username())
                .build();
            row.add_prefix(
                &gtk::Label::builder()
                    .label("t.me/")
                    .css_classes(["dim-label"])
                    .build(),
            );
            row.connect_apply(clone!(
                #[weak(rename_to = obj)]
                self,
                move |row| obj.apply_username(&row.text(), false)
            ));
            self.add_management_row(&row);
            imp.username_row.replace(Some(row));
        }

        if rights.invite {
            let row = new_button_row(&gettext("Add Members"), "list-add-symbolic");
            row.connect_activated(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| obj.pick_member_to_add()
            ));
            self.add_management_row(&row);
        }

        if rights.manage_links || self.public_link().is_some() {
            let row = new_button_row(&gettext("Share Group"), "send-to-symbolic");
            row.connect_activated(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| obj.share_group()
            ));
            self.add_management_row(&row);
        }

        if rights.manage_links {
            // The primary link: a click copies it, creating it if needed.
            let row = new_property_row(&gettext("Invite Link"), &gettext("Not created yet"));
            row.set_activatable(true);
            row.set_use_markup(false);
            row.set_subtitle_selectable(false);
            row.connect_activated(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| obj.copy_invite_link()
            ));
            let reset = gtk::Button::builder()
                .icon_name("view-refresh-symbolic")
                .tooltip_text(gettext("Reset Link"))
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            reset.connect_clicked(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| obj.confirm_reset_invite_link()
            ));
            row.add_suffix(&reset);
            self.add_management_row(&row);
            imp.invite_link_row.replace(Some(row));

            let row = new_button_row(&gettext("Create New Link"), "insert-link-symbolic");
            row.connect_activated(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| obj.create_invite_link()
            ));
            self.add_management_row(&row);
        }

        // Approving who joins by a link makes a private group of a public
        // one, and keeps strangers with a link out of a private one.
        if let model::ChatType::Supergroup(supergroup) = chat.chat_type() {
            if rights.restrict && !supergroup.is_channel() {
                let row = adw::SwitchRow::builder()
                    .title(gettext("Approve New Members"))
                    .subtitle(gettext("Who joins by a link waits for an admin"))
                    .build();
                supergroup
                    .bind_property("join-by-request", &row, "active")
                    .sync_create()
                    .build();
                row.connect_active_notify(clone!(
                    #[weak(rename_to = obj)]
                    self,
                    #[weak]
                    supergroup,
                    move |row| {
                        if row.is_active() != supergroup.join_by_request() {
                            obj.set_join_by_request(&supergroup, row);
                        }
                    }
                ));
                self.add_management_row(&row);
            }
        }

        imp.management_group
            .set_visible(!imp.management_rows.borrow().is_empty());
    }

    fn add_management_row(&self, row: &impl IsA<adw::PreferencesRow>) {
        let imp = self.imp();
        let row: &adw::PreferencesRow = row.upcast_ref();
        imp.management_group.add(row);
        imp.management_rows.borrow_mut().push(row.clone());
    }

    fn set_join_by_request(&self, supergroup: &model::Supergroup, row: &adw::SwitchRow) {
        let join_by_request = row.is_active();
        let supergroup_id = supergroup.id();
        let client_id = self.client_id();
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            #[weak]
            supergroup,
            #[weak]
            row,
            async move {
                let result = tdlib::functions::toggle_supergroup_join_by_request(
                    supergroup_id,
                    join_by_request,
                    #[cfg(tdlib_1_8_69)]
                    0,
                    #[cfg(tdlib_1_8_69)]
                    false,
                    client_id,
                )
                .await;
                if let Err(e) = result {
                    log::warn!("Error toggling the approval of new members: {e:?}");
                    // Back to what the group has.
                    row.set_active(supergroup.join_by_request());
                    obj.toast(&gettext("Couldn't change the setting"));
                }
            }
        ));
    }

    fn set_invite_link(&self, link: Option<tdlib::types::ChatInviteLink>) {
        let imp = self.imp();
        let link = link.map(|link| link.invite_link).unwrap_or_default();
        if let Some(row) = &*imp.invite_link_row.borrow() {
            if link.is_empty() {
                row.set_subtitle(&gettext("Not created yet"));
            } else {
                row.set_subtitle(&link);
            }
        }
        imp.invite_link.replace(link);
    }

    /// The primary invite link of the group, created if it has none yet.
    async fn ensure_invite_link(&self) -> Option<String> {
        let link = self.imp().invite_link.borrow().clone();
        if !link.is_empty() {
            return Some(link);
        }
        if !self.imp().rights.get().manage_links {
            return None;
        }
        self.replace_invite_link().await
    }

    /// Makes a new primary invite link, which revokes the old one.
    async fn replace_invite_link(&self) -> Option<String> {
        let chat_id = self.chat().unwrap().id();
        match tdlib::functions::replace_primary_chat_invite_link(chat_id, self.client_id()).await {
            Ok(tdlib::enums::ChatInviteLink::ChatInviteLink(link)) => {
                let url = link.invite_link.clone();
                self.set_invite_link(Some(link));
                Some(url)
            }
            Err(e) => {
                log::warn!("Error creating the invite link: {e:?}");
                self.toast(&gettext("Couldn't create the link"));
                None
            }
        }
    }

    /// The link to share the group with: its public link, or else its
    /// invite link.
    async fn share_link(&self) -> Option<String> {
        match self.public_link() {
            Some(link) => Some(link),
            None => self.ensure_invite_link().await,
        }
    }

    fn copy_to_clipboard(&self, text: &str, toast: &str) {
        self.clipboard().set_text(text);
        self.toast(toast);
    }

    fn copy_invite_link(&self) {
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                if let Some(link) = obj.ensure_invite_link().await {
                    obj.copy_to_clipboard(&link, &gettext("Link copied to clipboard"));
                }
            }
        ));
    }

    fn confirm_reset_invite_link(&self) {
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Reset the Invite Link?"))
            .body(gettext(
                "The current link will stop working, and a new one will replace it.",
            ))
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("reset", &gettext("_Reset")),
        ]);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("reset", adw::ResponseAppearance::Destructive);
        dialog.choose(
            Some(self),
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = obj)]
                self,
                move |response| {
                    if response == "reset" {
                        utils::spawn(async move {
                            if obj.replace_invite_link().await.is_some() {
                                obj.toast(&gettext("The link was reset"));
                            }
                        });
                    }
                }
            ),
        );
    }

    /// Creates an additional invite link, e.g. to give to one person, and
    /// copies it.
    fn create_invite_link(&self) {
        let chat_id = self.chat().unwrap().id();
        let client_id = self.client_id();
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let result = tdlib::functions::create_chat_invite_link(
                    chat_id,
                    String::new(),
                    0,
                    0,
                    false,
                    client_id,
                )
                .await;
                match result {
                    Ok(tdlib::enums::ChatInviteLink::ChatInviteLink(link)) => {
                        obj.copy_to_clipboard(
                            &link.invite_link,
                            &gettext("New link copied to clipboard"),
                        );
                    }
                    Err(e) => {
                        log::warn!("Error creating an invite link: {e:?}");
                        obj.toast(&gettext("Couldn't create the link"));
                    }
                }
            }
        ));
    }

    /// Sends the link of the group to a chat the user picks.
    fn share_group(&self) {
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let Some(link) = obj.share_link().await else {
                    return;
                };
                let picker = ui::ChatPickerDialog::new(&obj.chat().unwrap().session_());
                picker.connect_chat_picked(clone!(
                    #[weak]
                    obj,
                    move |_, target| {
                        let link = link.clone();
                        utils::spawn(async move { obj.send_link(&target, link).await });
                    }
                ));
                picker.present(Some(&obj));
            }
        ));
    }

    async fn send_link(&self, target: &model::Chat, link: String) {
        let content =
            tdlib::enums::InputMessageContent::InputMessageText(tdlib::types::InputMessageText {
                text: tdlib::types::FormattedText {
                    text: link,
                    entities: Vec::new(),
                },
                link_preview_options: None,
                clear_draft: false,
            });
        let result = tdlib::functions::send_message(
            target.id(),
            None,
            None,
            None,
            content,
            self.client_id(),
        )
        .await;
        match result {
            Ok(_) => self.toast(&gettext_f(
                "Link sent to {chat}",
                &[("chat", &target.title())],
            )),
            Err(e) => {
                log::warn!("Error sending the link of the group: {e:?}");
                self.toast(&gettext("Couldn't send the link"));
            }
        }
    }

    /// Adds to the group the user of a private chat the user picks.
    fn pick_member_to_add(&self) {
        let picker = ui::ChatPickerDialog::new(&self.chat().unwrap().session_());
        picker.connect_chat_picked(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, picked| {
                let model::ChatType::Private(user) = picked.chat_type() else {
                    obj.toast(&gettext("Only people and bots can be added"));
                    return;
                };
                utils::spawn(async move { obj.add_member(&user).await });
            }
        ));
        picker.present(Some(self));
    }

    async fn add_member(&self, user: &model::User) {
        let chat_id = self.chat().unwrap().id();
        let name = strings::user_display_name(user, true);
        // The last 100 messages are shown to a new member of a basic group.
        let result =
            tdlib::functions::add_chat_member(chat_id, user.id(), 100, self.client_id()).await;
        match result {
            Ok(tdlib::enums::FailedToAddMembers::FailedToAddMembers(failed))
                if !failed.failed_to_add_members.is_empty() =>
            {
                self.toast(&gettext_f(
                    "{name} can't be added by others; send them the invite link",
                    &[("name", &name)],
                ));
            }
            Ok(_) => {
                self.toast(&gettext_f("{name} was added", &[("name", &name)]));
                self.reload_members();
            }
            Err(e) => {
                log::warn!("Error adding user {} to the group: {e:?}", user.id());
                self.toast(&gettext_f("Couldn't add {name}", &[("name", &name)]));
            }
        }
    }

    fn show_basic_group_members(&self, mut members: Vec<tdlib::types::ChatMember>) {
        let imp = self.imp();
        members::sort_members(&mut members);
        imp.members_list.remove_all();
        imp.member_rows.borrow_mut().clear();
        for member in members {
            self.append_member_row(member);
        }
        imp.members.borrow_mut().is_complete = true;
        self.members_first_page_done(imp.members_list.first_child().is_some());
        self.update_no_results();
    }

    fn append_member_row(&self, member: tdlib::types::ChatMember) {
        let imp = self.imp();
        let session = self.chat().unwrap().session_();
        let is_me = matches!(
            &member.member_id,
            tdlib::enums::MessageSender::User(user) if user.user_id == session.me_().id()
        );
        let actions = members::member_actions(imp.rights.get(), &member.status, is_me);

        let sender = member.member_id.clone();
        let on_action = clone!(
            #[weak(rename_to = obj)]
            self,
            #[strong]
            sender,
            move |action| obj.on_member_action(sender.clone(), action)
        );
        let Some(row) = members::member_row(&session, &member, &actions, Rc::new(on_action)) else {
            return;
        };
        row.connect_activated(clone!(
            #[weak(rename_to = obj)]
            self,
            #[strong]
            sender,
            move |_| obj.open_member_profile(&sender)
        ));
        imp.members_list.append(&row);
        imp.member_rows.borrow_mut().push(MemberRow {
            row,
            sender,
            role: members::Role::of(&member.status),
            actions,
        });
    }

    /// Loads the next page of the members of a supergroup, of the search if
    /// there is one.
    fn load_members_page(&self) {
        let imp = self.imp();
        let (supergroup_id, offset, generation, query) = {
            let mut members = imp.members.borrow_mut();
            let MembersSource::Supergroup(id) = members.source else {
                return;
            };
            if members.is_loading || members.is_complete {
                return;
            }
            members.is_loading = true;
            (
                id,
                members.offset,
                members.generation,
                members.query.clone(),
            )
        };
        let client_id = self.client_id();

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let filter = if query.is_empty() {
                    tdlib::enums::SupergroupMembersFilter::Recent
                } else {
                    tdlib::enums::SupergroupMembersFilter::Search(
                        tdlib::types::SupergroupMembersFilterSearch { query },
                    )
                };
                let result = tdlib::functions::get_supergroup_members(
                    supergroup_id,
                    Some(filter),
                    offset,
                    members::PAGE_SIZE,
                    client_id,
                )
                .await;
                obj.handle_members_page(generation, offset, result);
            }
        ));
    }

    fn handle_members_page(
        &self,
        generation: u64,
        offset: i32,
        result: Result<tdlib::enums::ChatMembers, tdlib::types::Error>,
    ) {
        let imp = self.imp();
        if imp.members.borrow().generation != generation {
            return;
        }

        let page = {
            let mut members = imp.members.borrow_mut();
            members.is_loading = false;
            match result {
                Ok(tdlib::enums::ChatMembers::ChatMembers(page)) => {
                    members.offset = offset + page.members.len() as i32;
                    members.is_complete =
                        page.members.is_empty() || members.offset >= page.total_count;
                    page.members
                }
                Err(e) => {
                    // E.g. the members of the group are hidden.
                    log::warn!("Failed to load the members: {e:?}");
                    members.is_complete = true;
                    Vec::new()
                }
            }
        };
        for member in page {
            self.append_member_row(member);
        }

        self.members_first_page_done(imp.members_list.first_child().is_some());
        self.update_no_results();
        glib::idle_add_local_once(clone!(
            #[weak(rename_to = obj)]
            self,
            move || obj.fill_viewport_if_needed()
        ));
    }

    /// Shows the tab of the members if there are any, once, when their first
    /// page arrives, see `first_page_done`.
    fn members_first_page_done(&self, has_members: bool) {
        let imp = self.imp();
        if std::mem::replace(&mut imp.members.borrow_mut().first_page_done, true) {
            return;
        }
        imp.shared_stack
            .page(&*imp.members_list)
            .set_visible(has_members);
        self.first_page_done();
    }

    /// Searches the members for `query`, in lower case: those of a basic
    /// group are all here and filtered, those of a supergroup are searched
    /// by TDLib.
    fn search_members(&self, query: String) {
        let imp = self.imp();
        let source = {
            let mut members = imp.members.borrow_mut();
            if members.query == query {
                return;
            }
            members.query = query;
            members.source
        };
        match source {
            MembersSource::None => return,
            MembersSource::BasicGroup => imp.members_list.invalidate_filter(),
            MembersSource::Supergroup(_) => {
                self.reset_members();
                self.load_members_if_visible();
            }
        }
        self.update_no_results();
    }

    /// Forgets the members of a supergroup loaded so far.
    fn reset_members(&self) {
        let imp = self.imp();
        {
            let mut members = imp.members.borrow_mut();
            members.generation += 1;
            members.offset = 0;
            members.is_loading = false;
            members.is_complete = false;
        }
        imp.members_list.remove_all();
        imp.member_rows.borrow_mut().clear();
    }

    /// Loads the first page of the members of a supergroup if their tab is
    /// shown and they are not loaded, e.g. after a search on another tab.
    fn load_members_if_visible(&self) {
        let imp = self.imp();
        if imp.shared_stack.visible_child_name().as_deref() != Some("members") {
            return;
        }
        let not_started = {
            let members = imp.members.borrow();
            members.offset == 0 && !members.is_complete
        };
        if not_started {
            self.load_members_page();
        }
    }

    /// Loads the members again, after they changed.
    fn reload_members(&self) {
        let source = self.imp().members.borrow().source;
        match source {
            MembersSource::None => {}
            MembersSource::BasicGroup => {
                let Some(model::ChatType::BasicGroup(basic_group)) =
                    self.chat().map(model::Chat::chat_type)
                else {
                    return;
                };
                let client_id = self.client_id();
                utils::spawn(clone!(
                    #[weak(rename_to = obj)]
                    self,
                    async move {
                        let result = tdlib::functions::get_basic_group_full_info(
                            basic_group.id(),
                            client_id,
                        )
                        .await;
                        match result {
                            Ok(tdlib::enums::BasicGroupFullInfo::BasicGroupFullInfo(info)) => {
                                obj.show_basic_group_members(info.members);
                            }
                            Err(e) => log::warn!("Failed to reload the members: {e:?}"),
                        }
                    }
                ));
            }
            MembersSource::Supergroup(_) => {
                self.reset_members();
                self.load_members_page();
            }
        }
    }

    fn sender_name(&self, sender: &tdlib::enums::MessageSender) -> String {
        let session = self.chat().unwrap().session_();
        match sender {
            tdlib::enums::MessageSender::User(user) => session
                .try_user(user.user_id)
                .map(|user| strings::user_display_name(&user, true))
                .unwrap_or_default(),
            tdlib::enums::MessageSender::Chat(chat) => session
                .try_chat(chat.chat_id)
                .map(|chat| chat.title())
                .unwrap_or_default(),
        }
    }

    fn on_member_action(&self, sender: tdlib::enums::MessageSender, action: MemberAction) {
        match action {
            MemberAction::Promote => {
                let is_forum = self.chat().unwrap().is_forum();
                let status = members::admin_status(members::new_admin_rights(is_forum));
                self.set_member_status(sender, status, gettext("{name} is now an admin"));
            }
            MemberAction::Dismiss => {
                self.set_member_status(
                    sender,
                    members::member_status(),
                    gettext("{name} is no longer an admin"),
                );
            }
            MemberAction::Remove => self.confirm_remove_member(sender),
        }
    }

    /// Gives a member a new status, e.g. makes them an admin, and says so
    /// with `done`, where `{name}` is their name.
    fn set_member_status(
        &self,
        sender: tdlib::enums::MessageSender,
        status: tdlib::enums::ChatMemberStatus,
        done: String,
    ) {
        let chat_id = self.chat().unwrap().id();
        let client_id = self.client_id();
        let name = self.sender_name(&sender);
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let result =
                    tdlib::functions::set_chat_member_status(chat_id, sender, status, client_id)
                        .await;
                match result {
                    Ok(_) => {
                        obj.toast(&utils::freplace(done, &[("name", &name)]));
                        obj.reload_members();
                    }
                    Err(e) => {
                        log::warn!("Error changing the status of a member: {e:?}");
                        obj.toast(&gettext("Couldn't change the rights of the member"));
                    }
                }
            }
        ));
    }

    fn confirm_remove_member(&self, sender: tdlib::enums::MessageSender) {
        let name = self.sender_name(&sender);
        let dialog = adw::AlertDialog::builder()
            .heading(gettext_f("Remove {name}?", &[("name", &name)]))
            .body(gettext(
                "They will be removed from the group and can't join it again by a link.",
            ))
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("remove", &gettext("_Remove")),
        ]);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        dialog.choose(
            Some(self),
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = obj)]
                self,
                move |response| {
                    if response == "remove" {
                        obj.remove_member(sender, name);
                    }
                }
            ),
        );
    }

    fn remove_member(&self, sender: tdlib::enums::MessageSender, name: String) {
        let chat_id = self.chat().unwrap().id();
        let client_id = self.client_id();
        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let result =
                    tdlib::functions::ban_chat_member(chat_id, sender, 0, false, client_id).await;
                match result {
                    Ok(_) => {
                        obj.toast(&gettext_f("{name} was removed", &[("name", &name)]));
                        obj.reload_members();
                    }
                    Err(e) => {
                        log::warn!("Error removing a member: {e:?}");
                        obj.toast(&gettext_f("Couldn't remove {name}", &[("name", &name)]));
                    }
                }
            }
        ));
    }

    /// Shows the profile of a member: of a user, in their private chat,
    /// created first if needed, or of a chat.
    fn open_member_profile(&self, sender: &tdlib::enums::MessageSender) {
        let session = self.chat().unwrap().session_();
        match sender {
            tdlib::enums::MessageSender::Chat(chat) => {
                if let Some(chat) = session.try_chat(chat.chat_id) {
                    self.emit_by_name::<()>("open-profile", &[&chat]);
                }
            }
            tdlib::enums::MessageSender::User(user) => {
                let user_id = user.user_id;
                let client_id = self.client_id();
                utils::spawn(clone!(
                    #[weak(rename_to = obj)]
                    self,
                    async move {
                        match tdlib::functions::create_private_chat(user_id, false, client_id).await
                        {
                            Ok(tdlib::enums::Chat::Chat(data)) => {
                                if let Some(chat) = session.try_chat(data.id) {
                                    obj.emit_by_name::<()>("open-profile", &[&chat]);
                                }
                            }
                            Err(e) => {
                                log::warn!("Error opening the profile of user {user_id}: {e:?}")
                            }
                        }
                    }
                ));
            }
        }
    }
}

/// Whether any row of `list` is shown, i.e. not filtered out.
fn any_row_visible(list: &gtk::ListBox) -> bool {
    let mut row = list.first_child();
    while let Some(widget) = row {
        if widget.is_child_visible() {
            return true;
        }
        row = widget.next_sibling();
    }
    false
}

/// A row that does something when activated, with an icon.
fn new_button_row(title: &str, icon_name: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .activatable(true)
        .use_markup(false)
        .build();
    row.add_prefix(&gtk::Image::from_icon_name(icon_name));
    row
}

fn new_property_row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    row.add_css_class("property");
    row
}

/// The checks of the dialog that need GTK, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_check() {
    shared_media::gtk_check();
}
