use std::cell::RefCell;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use glib::clone;
use gtk::glib;
use gtk::CompositeTemplate;

use super::icon::folder_icon_name;
use super::icon::FOLDER_ICONS;
use crate::expressions;
use crate::i18n::gettext_f;
use crate::model;
use crate::types::ChatId;
use crate::ui;
use crate::utils;

/// The longest name of a chat folder that TDLib accepts, in characters.
const MAX_NAME_LENGTH: usize = 12;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/sidebar/chat_folder/edit_dialog.ui")]
    pub(crate) struct EditDialog {
        pub(super) session: glib::WeakRef<model::ClientStateSession>,
        /// The folder that is edited; none while a folder is created.
        pub(super) chat_list: glib::WeakRef<model::ChatList>,
        /// The folder as TDLib gave it, with the chats chosen here.
        pub(super) folder: RefCell<tdlib::types::ChatFolder>,
        /// The TDLib name of the chosen icon; empty for the default one.
        pub(super) icon: RefCell<String>,
        /// The rows of the included and excluded chats.
        pub(super) chat_rows: RefCell<Vec<(adw::PreferencesGroup, adw::ActionRow)>>,
        #[template_child]
        pub(super) save_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) page: TemplateChild<adw::PreferencesPage>,
        #[template_child]
        pub(super) name_row: TemplateChild<adw::EntryRow>,
        #[template_child]
        pub(super) icon_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub(super) icon_popover: TemplateChild<gtk::Popover>,
        #[template_child]
        pub(super) icon_box: TemplateChild<gtk::FlowBox>,
        #[template_child]
        pub(super) included_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub(super) include_contacts_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub(super) include_non_contacts_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub(super) include_groups_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub(super) include_channels_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub(super) include_bots_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub(super) excluded_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub(super) exclude_muted_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub(super) exclude_read_row: TemplateChild<adw::SwitchRow>,
        #[template_child]
        pub(super) exclude_archived_row: TemplateChild<adw::SwitchRow>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for EditDialog {
        const NAME: &'static str = "PaplChatFolderEditDialog";
        type Type = super::EditDialog;
        type ParentType = adw::Dialog;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_callbacks();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for EditDialog {
        fn constructed(&self) {
            self.parent_constructed();

            for name in icon_names() {
                let image = gtk::Image::builder()
                    .icon_name(folder_icon_name(name))
                    .pixel_size(24)
                    .margin_top(6)
                    .margin_bottom(6)
                    .build();
                self.icon_box.append(&image);
            }
        }
    }

    impl WidgetImpl for EditDialog {}
    impl AdwDialogImpl for EditDialog {}

    #[gtk::template_callbacks]
    impl EditDialog {
        #[template_callback]
        fn on_cancel(&self) {
            self.obj().close();
        }

        #[template_callback]
        fn on_save(&self) {
            let obj = self.obj();
            utils::spawn(clone!(
                #[weak]
                obj,
                async move { obj.save().await }
            ));
        }

        #[template_callback]
        pub(super) fn update_save_button(&self) {
            let valid = self.obj().is_valid();
            self.save_button.set_sensitive(valid);
        }

        #[template_callback]
        fn on_icon_activated(&self, child: &gtk::FlowBoxChild) {
            if let Some(name) = icon_names().nth(child.index() as usize) {
                self.obj().set_icon(name);
            }
            self.icon_popover.popdown();
        }

        #[template_callback]
        fn on_add_included(&self) {
            self.obj().pick_chat(true);
        }

        #[template_callback]
        fn on_add_excluded(&self) {
            self.obj().pick_chat(false);
        }
    }
}

glib::wrapper! {
    pub(crate) struct EditDialog(ObjectSubclass<imp::EditDialog>)
        @extends gtk::Widget, adw::Dialog,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

/// The icons to choose from, by their TDLib names.
fn icon_names() -> impl Iterator<Item = &'static str> {
    std::iter::once("All")
        .chain(FOLDER_ICONS.iter().copied())
        .chain(std::iter::once("Custom"))
}

impl EditDialog {
    /// A dialog that edits the folder `chat_list`, or creates a folder
    /// without one.
    pub(crate) fn new(
        session: &model::ClientStateSession,
        chat_list: Option<&model::ChatList>,
    ) -> Self {
        let obj: Self = glib::Object::new();
        let imp = obj.imp();
        imp.session.set(Some(session));
        imp.chat_list.set(chat_list);

        match chat_list {
            Some(chat_list) => {
                obj.set_title(&gettext("Edit Folder"));
                imp.save_button.set_label(&gettext("_Save"));
                utils::spawn(clone!(
                    #[weak]
                    obj,
                    #[weak]
                    chat_list,
                    async move {
                        match chat_list.chat_folder().await {
                            Ok(folder) => obj.set_folder(folder),
                            Err(e) => obj.show_error(gettext_f(
                                "Failed to load folder: {error}",
                                &[("error", &e.to_string())],
                            )),
                        }
                    }
                ));
            }
            None => {
                obj.set_title(&gettext("New Folder"));
                imp.save_button.set_label(&gettext("C_reate"));
                obj.set_folder(tdlib::types::ChatFolder {
                    // No color tag.
                    color_id: -1,
                    ..Default::default()
                });
            }
        }

        obj
    }

    /// Shows the settings of the folder.
    pub(crate) fn set_folder(&self, folder: tdlib::types::ChatFolder) {
        let imp = self.imp();

        imp.name_row.set_text(&folder.name.text.text);
        self.set_icon(folder.icon.as_ref().map_or("", |icon| icon.name.as_str()));
        imp.include_contacts_row.set_active(folder.include_contacts);
        imp.include_non_contacts_row
            .set_active(folder.include_non_contacts);
        imp.include_groups_row.set_active(folder.include_groups);
        imp.include_channels_row.set_active(folder.include_channels);
        imp.include_bots_row.set_active(folder.include_bots);
        imp.exclude_muted_row.set_active(folder.exclude_muted);
        imp.exclude_read_row.set_active(folder.exclude_read);
        imp.exclude_archived_row.set_active(folder.exclude_archived);

        imp.folder.replace(folder);
        self.update_chat_rows();
        imp.page.set_sensitive(true);
    }

    /// The folder with the settings of the dialog.
    pub(crate) fn folder(&self) -> tdlib::types::ChatFolder {
        let imp = self.imp();
        let mut folder = imp.folder.borrow().clone();

        let name = imp.name_row.text().trim().to_owned();
        // The entities (custom emoji) of a name that is not changed stay.
        if folder.name.text.text != name {
            folder.name.text = tdlib::types::FormattedText {
                text: name,
                entities: Vec::new(),
            };
        }
        let icon = imp.icon.borrow();
        folder.icon =
            (!icon.is_empty()).then(|| tdlib::types::ChatFolderIcon { name: icon.clone() });
        folder.include_contacts = imp.include_contacts_row.is_active();
        folder.include_non_contacts = imp.include_non_contacts_row.is_active();
        folder.include_groups = imp.include_groups_row.is_active();
        folder.include_channels = imp.include_channels_row.is_active();
        folder.include_bots = imp.include_bots_row.is_active();
        folder.exclude_muted = imp.exclude_muted_row.is_active();
        folder.exclude_read = imp.exclude_read_row.is_active();
        folder.exclude_archived = imp.exclude_archived_row.is_active();

        folder
    }

    /// Whether TDLib takes the folder: it needs a name of up to 12
    /// characters and some chats.
    fn is_valid(&self) -> bool {
        let folder = self.folder();
        let length = folder.name.text.text.chars().count();
        let has_chats = folder.include_contacts
            || folder.include_non_contacts
            || folder.include_groups
            || folder.include_channels
            || folder.include_bots
            || !folder.pinned_chat_ids.is_empty()
            || !folder.included_chat_ids.is_empty();

        (1..=MAX_NAME_LENGTH).contains(&length) && has_chats
    }

    fn set_icon(&self, name: &str) {
        let imp = self.imp();
        imp.icon.replace(name.to_owned());
        imp.icon_button.set_icon_name(&folder_icon_name(name));
    }

    /// Lets the user choose a chat to include in the folder or to exclude
    /// from it.
    fn pick_chat(&self, include: bool) {
        let Some(session) = self.imp().session.upgrade() else {
            return;
        };

        let picker = ui::ChatPickerDialog::new(&session);
        picker.set_title(&if include {
            gettext("Add Chat")
        } else {
            gettext("Exclude Chat")
        });
        picker.connect_chat_picked(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, chat| obj.set_chat_included(chat.id(), include)
        ));
        picker.present(Some(self));
    }

    /// Includes the chat in the folder or excludes it.
    pub(crate) fn set_chat_included(&self, chat_id: ChatId, included: bool) {
        model::set_chat_included(&mut self.imp().folder.borrow_mut(), chat_id, included);
        self.update_chat_rows();
    }

    /// Takes the chat out of the included or the excluded chats.
    fn remove_chat(&self, chat_id: ChatId) {
        {
            let mut folder = self.imp().folder.borrow_mut();
            folder.pinned_chat_ids.retain(|id| *id != chat_id);
            folder.included_chat_ids.retain(|id| *id != chat_id);
            folder.excluded_chat_ids.retain(|id| *id != chat_id);
        }
        self.update_chat_rows();
    }

    /// Lists the included chats (the pinned ones first) and the excluded
    /// chats below the types of chats.
    fn update_chat_rows(&self) {
        let imp = self.imp();

        for (group, row) in imp.chat_rows.take() {
            group.remove(&row);
        }

        let folder = imp.folder.borrow().clone();
        let included = folder
            .pinned_chat_ids
            .iter()
            .chain(&folder.included_chat_ids)
            .map(|id| (&*imp.included_group, *id));
        let excluded = folder
            .excluded_chat_ids
            .iter()
            .map(|id| (&*imp.excluded_group, *id));

        let rows = included
            .chain(excluded)
            .map(|(group, chat_id)| {
                let row = self.chat_row(chat_id);
                group.add(&row);
                (group.clone(), row)
            })
            .collect();
        imp.chat_rows.replace(rows);

        imp.update_save_button();
    }

    fn chat_row(&self, chat_id: ChatId) -> adw::ActionRow {
        let chat = self
            .imp()
            .session
            .upgrade()
            .and_then(|session| session.try_chat(chat_id));

        let row = adw::ActionRow::new();
        match &chat {
            Some(chat) => {
                // Own chat and deleted accounts are not named by their title.
                let name = expressions::chat_display_name(&gtk::ConstantExpression::new(chat))
                    .evaluate_as::<String, glib::Object>(None)
                    .unwrap_or_else(|| chat.title());
                row.set_title(&glib::markup_escape_text(&name));

                let avatar: ui::Avatar = glib::Object::builder().property("size", 32).build();
                avatar.set_item(Some(chat.clone().upcast()));
                row.add_prefix(&avatar);
            }
            None => row.set_title(&chat_id.to_string()),
        }

        let remove_button = gtk::Button::builder()
            .icon_name("list-remove-symbolic")
            .tooltip_text(gettext("Remove"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        remove_button.connect_clicked(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| obj.remove_chat(chat_id)
        ));
        row.add_suffix(&remove_button);

        row
    }

    /// Saves the folder in TDLib, or creates it, and closes the dialog.
    async fn save(&self) {
        let imp = self.imp();
        let folder = self.folder();

        imp.save_button.set_sensitive(false);
        let result = match imp.chat_list.upgrade() {
            Some(chat_list) => chat_list.edit_chat_folder(folder).await,
            None => match imp.session.upgrade() {
                Some(session) => session.chat_folder_list().create(folder).await,
                None => return,
            },
        };

        match result {
            Ok(()) => {
                self.close();
            }
            Err(e) => {
                self.show_error(gettext_f(
                    "Failed to save folder: {error}",
                    &[("error", &e.to_string())],
                ));
                imp.update_save_button();
            }
        }
    }

    fn show_error(&self, message: String) {
        utils::show_toast(&*self.imp().page, message);
    }
}

/// The editor of chat folders, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_check() {
    use crate::model::test_support::*;

    eprintln!("chat folder editor: a new folder needs a name and chats");
    isolated(|| {
        let session = session();
        let dialog = EditDialog::new(&session, None);
        let imp = dialog.imp();
        let save = || imp.save_button.is_sensitive();

        assert!(imp.page.is_sensitive());
        assert!(!save());
        imp.name_row.set_text("Work");
        assert!(!save(), "a folder without chats cannot be created");
        imp.include_contacts_row.set_active(true);
        assert!(save());
        imp.name_row.set_text("Thirteen char");
        assert!(!save(), "a name of 13 characters is too long");
        imp.name_row.set_text("  Work  ");
        assert!(save());

        // The icon chosen in the popover.
        imp.icon_box
            .child_at_index(0)
            .unwrap()
            .emit_by_name::<()>("activate", &[]);
        let folder = dialog.folder();
        assert_eq!(folder.name.text.text, "Work");
        assert_eq!(folder.icon.map(|icon| icon.name).as_deref(), Some("All"));
        assert!(folder.include_contacts);
        assert_eq!(folder.color_id, -1);
    });

    eprintln!("chat folder editor: included and excluded chats");
    isolated(|| {
        let session = session();
        add_user(&session, 42);
        for (id, title) in [(1, "Alice"), (2, "Bob"), (3, "Carol")] {
            add_private_chat(&session, id, 42, title);
        }

        let dialog = EditDialog::new(&session, None);
        let imp = dialog.imp();
        let mut name = formatted_text("Friends");
        name.entities.push(tdlib::types::TextEntity {
            offset: 0,
            length: 1,
            r#type: tdlib::enums::TextEntityType::CustomEmoji(
                tdlib::types::TextEntityTypeCustomEmoji { custom_emoji_id: 7 },
            ),
        });
        dialog.set_folder(tdlib::types::ChatFolder {
            name: tdlib::types::ChatFolderName {
                text: name,
                animate_custom_emoji: false,
            },
            icon: Some(tdlib::types::ChatFolderIcon {
                name: "Love".to_owned(),
            }),
            pinned_chat_ids: vec![1],
            included_chat_ids: vec![2],
            excluded_chat_ids: vec![3],
            ..Default::default()
        });

        let rows_of = |group: &adw::PreferencesGroup| {
            imp.chat_rows
                .borrow()
                .iter()
                .filter(|(g, _)| g == group)
                .map(|(_, row)| row.title().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(rows_of(&imp.included_group), ["Alice", "Bob"]);
        assert_eq!(rows_of(&imp.excluded_group), ["Carol"]);
        assert_eq!(
            imp.icon_button.icon_name().as_deref(),
            Some("folder-love-symbolic")
        );
        assert!(imp.save_button.is_sensitive());

        // An excluded chat that is added moves to the included ones.
        dialog.set_chat_included(3, true);
        assert_eq!(rows_of(&imp.included_group), ["Alice", "Bob", "Carol"]);
        assert!(rows_of(&imp.excluded_group).is_empty());

        // Removing takes the chat out.
        dialog.remove_chat(1);
        assert_eq!(rows_of(&imp.included_group), ["Bob", "Carol"]);

        // The name with its custom emoji stays as it is when not changed.
        let folder = dialog.folder();
        assert_eq!(folder.name.text.entities.len(), 1);
        assert!(folder.pinned_chat_ids.is_empty());
        assert_eq!(folder.included_chat_ids, [2, 3]);
        assert!(folder.excluded_chat_ids.is_empty());

        // Without chats the folder cannot be saved.
        dialog.remove_chat(2);
        dialog.remove_chat(3);
        assert!(!imp.save_button.is_sensitive());

        imp.name_row.set_text("Family");
        assert!(dialog.folder().name.text.entities.is_empty());
    });
}
