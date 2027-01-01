use std::cell::OnceCell;
use std::cell::RefCell;
use std::sync::OnceLock;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use glib::clone;
use gtk::gio;
use gtk::glib;
use gtk::CompositeTemplate;

use crate::config;
use crate::i18n::gettext_f;
use crate::speech;
use crate::ui;
use crate::utils;

/// The values of the `chat-folders-position` setting, in the order of the
/// preferences row.
const CHAT_FOLDERS_POSITIONS: [&str; 2] = ["top", "left"];

/// The values of the `forum-topics-position` setting, in the order of the
/// preferences row.
const FORUM_TOPICS_POSITIONS: [&str; 4] = ["auto", "left", "top", "hidden"];

/// The values of the `mcp-mode` setting, in the order of the preferences row.
const MCP_MODES: [&str; 3] = ["off", "read", "read-write"];

/// The number of bytes in a megabyte.
const MIB: u64 = 1024 * 1024;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/preferences_dialog.ui")]
    pub(crate) struct PreferencesDialog {
        pub(super) session: OnceCell<ui::Session>,
        #[template_child]
        pub(super) run_in_background_switch: TemplateChild<gtk::Switch>,
        #[template_child]
        pub(super) follow_system_colors_switch: TemplateChild<gtk::Switch>,
        #[template_child]
        pub(super) dark_theme_switch: TemplateChild<gtk::Switch>,
        #[template_child]
        pub(super) chat_folders_position_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub(super) forum_topics_position_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub(super) auto_download_media_switch: TemplateChild<gtk::Switch>,
        #[template_child]
        pub(super) auto_download_photos_switch: TemplateChild<gtk::Switch>,
        #[template_child]
        pub(super) auto_download_videos_switch: TemplateChild<gtk::Switch>,
        #[template_child]
        pub(super) auto_download_videos_max_size_spin: TemplateChild<adw::SpinRow>,
        #[template_child]
        pub(super) auto_download_files_switch: TemplateChild<gtk::Switch>,
        #[template_child]
        pub(super) autoplay_animations_switch: TemplateChild<gtk::Switch>,
        #[template_child]
        pub(super) auto_download_files_max_size_spin: TemplateChild<adw::SpinRow>,
        #[template_child]
        pub(super) cache_size_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) keep_deleted_messages_switch: TemplateChild<gtk::Switch>,
        #[template_child]
        pub(super) archive_retention_spin: TemplateChild<adw::SpinRow>,
        #[template_child]
        pub(super) archive_size_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) speech_group: TemplateChild<adw::PreferencesGroup>,
        #[template_child]
        pub(super) speech_model_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub(super) speech_language_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub(super) speech_download_row: TemplateChild<adw::ActionRow>,
        #[template_child]
        pub(super) speech_download_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) speech_remove_button: TemplateChild<gtk::Button>,
        /// Shown over the pages by the action `preferences.show-mcp`.
        #[template_child]
        pub(super) mcp_page: TemplateChild<adw::NavigationPage>,
        #[template_child]
        pub(super) mcp_mode_row: TemplateChild<adw::ComboRow>,
        #[template_child]
        pub(super) mcp_clients_group: TemplateChild<adw::PreferencesGroup>,
        pub(super) mcp_client_rows: RefCell<Vec<gtk::Widget>>,
        /// The handlers of the store of the speech models.
        pub(super) speech_signal_group: OnceCell<glib::SignalGroup>,
        /// Kept for its handler of the changes of the clients.
        pub(super) mcp_settings: OnceCell<gio::Settings>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for PreferencesDialog {
        const NAME: &'static str = "PaplPreferencesDialog";
        type Type = super::PreferencesDialog;
        type ParentType = adw::PreferencesDialog;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();

            klass.install_action_async(
                "preferences.clear-cache",
                None,
                |widget, _, _| async move {
                    widget.clear_cache().await;
                },
            );
            klass.install_action("preferences.show-mcp", None, |widget, _, _| {
                widget.push_subpage(&*widget.imp().mcp_page);
            });
            klass.install_action_async(
                "preferences.add-mcp-client",
                None,
                |widget, _, _| async move {
                    widget.add_mcp_client().await;
                },
            );
            klass.install_action_async(
                "preferences.clear-archive",
                None,
                |widget, _, _| async move {
                    widget.clear_archive().await;
                },
            );
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for PreferencesDialog {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![glib::ParamSpecObject::builder::<ui::Session>("session")
                    .construct_only()
                    .build()]
            })
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "session" => self.session.set(value.get().unwrap()).unwrap(),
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

        fn constructed(&self) {
            self.parent_constructed();

            let obj = self.obj();

            // If the system supports color schemes, load the 'Follow system colors'
            // switch state, otherwise make that switch insensitive
            let style_manager = adw::StyleManager::default();
            if style_manager.system_supports_color_schemes() {
                let settings = gio::Settings::new(config::APP_ID);
                let follow_system_colors = settings.string("color-scheme") == "default";
                self.follow_system_colors_switch
                    .set_active(follow_system_colors);
            } else {
                self.follow_system_colors_switch.set_sensitive(false);
            }

            obj.setup_bindings();
            obj.setup_mcp();
            obj.setup_speech();

            utils::spawn(clone!(
                #[weak]
                obj,
                async move {
                    obj.calculate_cache_size().await;
                    obj.calculate_archive_size().await;
                }
            ));
        }
    }

    impl WidgetImpl for PreferencesDialog {}
    impl AdwDialogImpl for PreferencesDialog {}
    impl PreferencesDialogImpl for PreferencesDialog {}
}

glib::wrapper! {
    pub(crate) struct PreferencesDialog(ObjectSubclass<imp::PreferencesDialog>)
        @extends gtk::Widget, adw::Dialog, adw::PreferencesDialog,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl From<&ui::Session> for PreferencesDialog {
    fn from(session: &ui::Session) -> Self {
        glib::Object::builder().property("session", session).build()
    }
}

impl PreferencesDialog {
    fn setup_bindings(&self) {
        let imp = self.imp();

        // 'Follow system colors' switch state handling
        imp.follow_system_colors_switch
            .connect_active_notify(|switch| {
                let style_manager = adw::StyleManager::default();
                let settings = gio::Settings::new(config::APP_ID);
                if switch.is_active() {
                    // Prefer light theme unless the system prefers dark colors
                    style_manager.set_color_scheme(adw::ColorScheme::PreferLight);
                    settings.set_string("color-scheme", "default").unwrap();
                } else {
                    // Set default state for the dark theme switch
                    style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
                    settings.set_string("color-scheme", "light").unwrap();
                }
            });

        // 'Dark theme' switch state handling
        let follow_system_colors_switch = &*imp.follow_system_colors_switch;
        imp.dark_theme_switch.connect_active_notify(clone!(
            #[weak]
            follow_system_colors_switch,
            move |switch| {
                if !follow_system_colors_switch.is_active() {
                    let style_manager = adw::StyleManager::default();
                    let settings = gio::Settings::new(config::APP_ID);
                    if switch.is_active() {
                        // Dark mode
                        style_manager.set_color_scheme(adw::ColorScheme::ForceDark);
                        settings.set_string("color-scheme", "dark").unwrap();
                    } else {
                        // Light mode
                        style_manager.set_color_scheme(adw::ColorScheme::ForceLight);
                        settings.set_string("color-scheme", "light").unwrap();
                    }
                }
            }
        ));

        // Make the 'Dark theme' switch insensitive if the 'Follow system colors'
        // switch is active
        imp.follow_system_colors_switch
            .bind_property("active", &*imp.dark_theme_switch, "sensitive")
            .flags(glib::BindingFlags::SYNC_CREATE | glib::BindingFlags::INVERT_BOOLEAN)
            .build();

        // Have the 'Dark theme' switch state always updated with the dark state
        let style_manager = adw::StyleManager::default();
        style_manager
            .bind_property("dark", &*imp.dark_theme_switch, "active")
            .flags(glib::BindingFlags::SYNC_CREATE)
            .build();

        // 'Run in Background' switch state handling
        let settings = gio::Settings::new(config::APP_ID);
        settings
            .bind(
                "run-in-background",
                &*imp.run_in_background_switch,
                "active",
            )
            .build();

        // Where the chat folders are shown, in the order of the row.
        settings
            .bind(
                "chat-folders-position",
                &*imp.chat_folders_position_row,
                "selected",
            )
            .mapping(|variant, _| {
                let value = variant.get::<String>()?;
                let index = CHAT_FOLDERS_POSITIONS
                    .iter()
                    .position(|position| *position == value)
                    .unwrap_or(0);
                Some((index as u32).to_value())
            })
            .set_mapping(|value, _| {
                let index = value.get::<u32>().ok()? as usize;
                CHAT_FOLDERS_POSITIONS
                    .get(index)
                    .map(|position| position.to_variant())
            })
            .build();

        // Where the topics of a forum are shown, in the order of the row.
        settings
            .bind(
                "forum-topics-position",
                &*imp.forum_topics_position_row,
                "selected",
            )
            .mapping(|variant, _| {
                let value = variant.get::<String>()?;
                let index = FORUM_TOPICS_POSITIONS
                    .iter()
                    .position(|position| *position == value)
                    .unwrap_or(0);
                Some((index as u32).to_value())
            })
            .set_mapping(|value, _| {
                let index = value.get::<u32>().ok()? as usize;
                FORUM_TOPICS_POSITIONS
                    .get(index)
                    .map(|position| position.to_variant())
            })
            .build();

        // Media download settings handling
        settings
            .bind(
                "auto-download-media",
                &*imp.auto_download_media_switch,
                "active",
            )
            .build();
        settings
            .bind(
                "auto-download-photos",
                &*imp.auto_download_photos_switch,
                "active",
            )
            .build();
        settings
            .bind(
                "auto-download-videos",
                &*imp.auto_download_videos_switch,
                "active",
            )
            .build();
        settings
            .bind(
                "autoplay-animations",
                &*imp.autoplay_animations_switch,
                "active",
            )
            .build();
        settings
            .bind(
                "auto-download-files",
                &*imp.auto_download_files_switch,
                "active",
            )
            .build();

        // The maximum sizes are stored in bytes but shown in megabytes.
        // The adjustments are created in code because this version of the
        // blueprint compiler cannot declare them inside templates.
        for (spin, default_mb) in [
            (&*imp.auto_download_videos_max_size_spin, 15.0),
            (&*imp.auto_download_files_max_size_spin, 3.0),
        ] {
            let adjustment = gtk::Adjustment::new(default_mb, 1.0, 2048.0, 1.0, 10.0, 0.0);
            spin.set_property("adjustment", &adjustment);
        }

        imp.auto_download_videos_max_size_spin
            .set_value(settings.uint("auto-download-videos-max-size") as f64 / MIB as f64);
        imp.auto_download_videos_max_size_spin.connect_notify_local(
            Some("value"),
            clone!(
                #[weak]
                settings,
                move |spin, _| {
                    settings
                        .set_uint(
                            "auto-download-videos-max-size",
                            (spin.value() * MIB as f64) as u32,
                        )
                        .unwrap();
                }
            ),
        );

        imp.auto_download_files_max_size_spin
            .set_value(settings.uint("auto-download-files-max-size") as f64 / MIB as f64);
        imp.auto_download_files_max_size_spin.connect_notify_local(
            Some("value"),
            clone!(
                #[weak]
                settings,
                move |spin, _| {
                    settings
                        .set_uint(
                            "auto-download-files-max-size",
                            (spin.value() * MIB as f64) as u32,
                        )
                        .unwrap();
                }
            ),
        );

        // The archive of deleted and edited messages
        settings
            .bind(
                "keep-deleted-messages",
                &*imp.keep_deleted_messages_switch,
                "active",
            )
            .build();
        imp.archive_retention_spin.set_property(
            "adjustment",
            gtk::Adjustment::new(90.0, 0.0, 3650.0, 1.0, 30.0, 0.0),
        );
        settings
            .bind(
                "message-archive-retention-days",
                &*imp.archive_retention_spin,
                "value",
            )
            .mapping(|variant, _| variant.get::<u32>().map(|days| f64::from(days).to_value()))
            .set_mapping(|value, _| {
                value
                    .get::<f64>()
                    .ok()
                    .map(|days| (days.round().clamp(0.0, 3650.0) as u32).to_variant())
            })
            .build();

        // Make the media rows insensitive when auto-downloading is disabled and
        // the maximum size rows also depend on their content type switches.
        {
            let media_switch = (*imp.auto_download_media_switch).clone();
            let photos_switch = (*imp.auto_download_photos_switch).clone();
            let videos_switch = (*imp.auto_download_videos_switch).clone();
            let files_switch = (*imp.auto_download_files_switch).clone();
            let videos_spin = (*imp.auto_download_videos_max_size_spin).clone();
            let files_spin = (*imp.auto_download_files_max_size_spin).clone();

            // The closure needs its own copies of the widgets because the
            // originals are used to connect and trigger it below.
            let update_media_sensitivity = {
                let media_switch = media_switch.clone();
                let photos_switch = photos_switch.clone();
                let videos_switch = videos_switch.clone();
                let files_switch = files_switch.clone();
                let videos_spin = videos_spin.clone();
                let files_spin = files_spin.clone();

                move |_: &gtk::Switch| {
                    let master = media_switch.is_active();

                    photos_switch.set_sensitive(master);
                    videos_switch.set_sensitive(master);
                    files_switch.set_sensitive(master);
                    videos_spin.set_sensitive(master && videos_switch.is_active());
                    files_spin.set_sensitive(master && files_switch.is_active());
                }
            };

            // Set the initial sensitivity of the media rows.
            update_media_sensitivity(&media_switch);

            media_switch.connect_active_notify(update_media_sensitivity.clone());
            videos_switch.connect_active_notify(update_media_sensitivity.clone());
            files_switch.connect_active_notify(update_media_sensitivity);
        }
    }

    async fn calculate_cache_size(&self) {
        let client_id = self.session().model().unwrap().client_().id();
        match tdlib::functions::get_storage_statistics(0, client_id).await {
            Ok(tdlib::enums::StorageStatistics::StorageStatistics(data)) => {
                let size = glib::format_size(data.size as u64);
                self.imp().cache_size_label.set_label(&size);
            }
            Err(e) => {
                log::warn!("Error getting the storage statistics: {e:?}");
            }
        }
    }

    async fn clear_cache(&self) {
        let client_id = self.session().model().unwrap().client_().id();
        match tdlib::functions::optimize_storage(
            0,
            0,
            0,
            0,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            false,
            0,
            client_id,
        )
        .await
        {
            Ok(tdlib::enums::StorageStatistics::StorageStatistics(data)) => {
                let size = glib::format_size(data.size as u64);
                self.imp().cache_size_label.set_label(&size);

                self.add_toast(adw::Toast::new(&gettext("Cache cleared")));
            }
            Err(e) => {
                log::warn!("Error optimizing the storage: {e:?}");
            }
        }
    }

    fn message_archive(&self) -> Option<crate::model::MessageArchive> {
        Some(self.session().model()?.message_archive())
    }

    async fn calculate_archive_size(&self) {
        let Some(archive) = self.message_archive() else {
            return;
        };
        let statistics = archive.statistics().await;
        self.imp()
            .archive_size_label
            .set_label(&archive_size_text(statistics));
    }

    /// Removes everything the archive kept, after a confirmation: it cannot
    /// be undone.
    async fn clear_archive(&self) {
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Remove Kept Messages?"))
            .body(gettext(
                "The copies of deleted messages and the earlier versions of edited messages will be removed. This cannot be undone.",
            ))
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("remove", &gettext("_Remove")),
        ]);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);

        if dialog.choose_future(Some(self)).await != "remove" {
            return;
        }

        let Some(archive) = self.message_archive() else {
            return;
        };
        archive.clear().await;
        self.calculate_archive_size().await;
        self.add_toast(adw::Toast::new(&gettext("Kept messages removed")));
    }

    fn setup_mcp(&self) {
        let imp = self.imp();
        let settings = gio::Settings::new(config::APP_ID);
        settings
            .bind("mcp-mode", &*imp.mcp_mode_row, "selected")
            .mapping(|variant, _| {
                let value = variant.get::<String>()?;
                let index = MCP_MODES.iter().position(|m| *m == value).unwrap_or(0);
                Some((index as u32).to_value())
            })
            .set_mapping(|value, _| {
                let index = value.get::<u32>().ok()? as usize;
                MCP_MODES.get(index).map(|mode| mode.to_variant())
            })
            .build();

        settings.connect_changed(
            Some("mcp-clients"),
            clone!(
                #[weak(rename_to = obj)]
                self,
                move |_, _| obj.update_mcp_clients()
            ),
        );
        let _ = imp.mcp_settings.set(settings);

        let weak = self.downgrade();
        crate::mcp::connect_connections_changed(move || match weak.upgrade() {
            Some(obj) => {
                obj.update_mcp_clients();
                true
            }
            None => false,
        });
        self.update_mcp_clients();
    }

    /// One row for each client: its name, since when it is allowed, whether
    /// it is connected, and a button to remove it.
    fn update_mcp_clients(&self) {
        let imp = self.imp();
        for row in imp.mcp_client_rows.take() {
            imp.mcp_clients_group.remove(&row);
        }

        let settings = gio::Settings::new(config::APP_ID);
        let connected = crate::mcp::connected_clients();
        let clients = crate::mcp::clients(&settings);
        let mut rows = Vec::new();
        if clients.is_empty() {
            let row = adw::ActionRow::builder()
                .title(gettext("No clients"))
                .build();
            row.add_css_class("dim-label");
            rows.push(row.upcast());
        }
        for client in clients {
            let added = glib::DateTime::from_unix_local(client.created)
                .ok()
                .and_then(|date| date.format("%x").ok())
                .map(String::from)
                .unwrap_or_default();
            let mut subtitle = utils::freplace(gettext("Added {date}"), &[("date", &added)]);
            if connected.contains(&client.token_hash) {
                subtitle = format!("{} · {subtitle}", gettext("Connected"));
            }
            let row = adw::ActionRow::builder()
                .title(&client.name)
                .subtitle(subtitle)
                .use_markup(false)
                .build();
            let remove = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text(gettext("Remove Client"))
                .valign(gtk::Align::Center)
                .build();
            remove.add_css_class("flat");
            remove.connect_clicked(clone!(
                #[weak(rename_to = obj)]
                self,
                move |_| {
                    let client = client.clone();
                    utils::spawn(async move { obj.remove_mcp_client(&client).await });
                }
            ));
            row.add_suffix(&remove);
            rows.push(row.upcast());
        }
        for row in &rows {
            imp.mcp_clients_group.add(row);
        }
        imp.mcp_client_rows.replace(rows);
    }

    async fn add_mcp_client(&self) {
        let entry = gtk::Entry::builder()
            .placeholder_text(gettext("For example, Claude Code"))
            .activates_default(true)
            .build();
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Add MCP Client"))
            .body(gettext(
                "The client gets a token that lets it use this Telegram account as allowed in Access.",
            ))
            .extra_child(&entry)
            .build();
        dialog.add_responses(&[("cancel", &gettext("_Cancel")), ("add", &gettext("_Add"))]);
        dialog.set_default_response(Some("add"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("add", false);
        entry.connect_changed(clone!(
            #[weak]
            dialog,
            move |entry| dialog.set_response_enabled("add", !entry.text().trim().is_empty())
        ));

        if dialog.choose_future(Some(self)).await != "add" {
            return;
        }
        let name = entry.text().trim().to_owned();
        let settings = gio::Settings::new(config::APP_ID);
        let token = match crate::mcp::add_client(&settings, &name) {
            Ok(token) => token,
            Err(e) => {
                log::warn!("Could not make an MCP token: {e}");
                self.add_toast(adw::Toast::new(&gettext("Could not add the client")));
                return;
            }
        };
        self.show_mcp_token(&name, &token).await;
    }

    /// Shows the configuration of a new client once: the token is not kept.
    async fn show_mcp_token(&self, name: &str, token: &str) {
        let snippet = crate::mcp::client_config_snippet(token);
        let view = gtk::TextView::builder()
            .editable(false)
            .monospace(true)
            .wrap_mode(gtk::WrapMode::Char)
            .top_margin(8)
            .bottom_margin(8)
            .left_margin(8)
            .right_margin(8)
            .build();
        view.buffer().set_text(&snippet);
        view.add_css_class("card");
        let dialog = adw::AlertDialog::builder()
            .heading(utils::freplace(gettext("{name} Added"), &[("name", name)]))
            .body(gettext(
                "Put this into the MCP configuration of the client. Copy it now: the token is not shown again. Anyone with the token can use the account as allowed in Access.",
            ))
            .extra_child(&view)
            .build();
        dialog.add_responses(&[
            ("close", &gettext("_Close")),
            ("copy", &gettext("C_opy and Close")),
        ]);
        dialog.set_default_response(Some("copy"));
        dialog.set_close_response("close");
        dialog.set_response_appearance("copy", adw::ResponseAppearance::Suggested);

        if dialog.choose_future(Some(self)).await == "copy" {
            self.clipboard().set_text(&snippet);
            self.add_toast(adw::Toast::new(&gettext("Configuration copied")));
        }
    }

    async fn remove_mcp_client(&self, client: &crate::mcp::Client) {
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Remove Client?"))
            .body(utils::freplace(
                gettext("{name} will be disconnected and its token will no longer work."),
                &[("name", &client.name)],
            ))
            .build();
        dialog.add_responses(&[
            ("cancel", &gettext("_Cancel")),
            ("remove", &gettext("_Remove")),
        ]);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        if dialog.choose_future(Some(self)).await != "remove" {
            return;
        }
        crate::mcp::remove_client(&gio::Settings::new(config::APP_ID), &client.token_hash);
    }

    /// The rows of the speech model: its languages, the one that is dictated
    /// and its download.
    fn setup_speech(&self) {
        let imp = self.imp();
        imp.speech_group.set_visible(speech::IS_AVAILABLE);
        imp.speech_model_row
            .set_model(Some(&speech::dialog::languages_model()));
        imp.speech_model_row
            .set_expression(Some(&gtk::StringObject::this_expression("string")));
        imp.speech_model_row.set_enable_search(true);
        imp.speech_model_row
            .set_search_match_mode(gtk::StringFilterMatchMode::Substring);
        imp.speech_model_row
            .set_selected(speech::dialog::selected_position());
        self.update_speech_languages();
        self.update_speech_download();

        imp.speech_model_row.connect_selected_notify(clone!(
            #[weak(rename_to = obj)]
            self,
            move |row| {
                speech::dialog::select_position(row.selected());
                obj.update_speech_languages();
                obj.update_speech_download();
            }
        ));
        imp.speech_language_row.connect_selected_notify(|row| {
            // The first one finds the language out.
            let language = (row.selected() as usize)
                .checked_sub(1)
                .and_then(|index| speech::selected_model().languages().nth(index))
                .unwrap_or_default();
            let settings = gio::Settings::new(config::APP_ID);
            if let Err(e) = settings.set_string("speech-language", language) {
                log::warn!("Failed to save the dictation language: {e}");
            }
        });
        imp.speech_download_button.connect_clicked(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| {
                if speech::Store::default().is_downloading() {
                    speech::Store::default().cancel();
                    return;
                }
                utils::spawn(async move {
                    speech::dialog::download(&obj).await;
                });
            }
        ));
        imp.speech_remove_button.connect_clicked(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_| {
                speech::Store::default().remove_all();
                obj.update_speech_download();
            }
        ));

        // The store outlives the dialog.
        let store = speech::Store::default();
        let group = glib::SignalGroup::new::<speech::Store>();
        for property in ["is-downloading", "progress"] {
            group.connect_notify_local(
                Some(property),
                clone!(
                    #[weak(rename_to = obj)]
                    self,
                    move |_, _| obj.update_speech_download()
                ),
            );
        }
        group.set_target(Some(&store));
        let _ = imp.speech_signal_group.set(group);
    }

    /// Offers the languages of the chosen model for the dictation.
    fn update_speech_languages(&self) {
        let row = &*self.imp().speech_language_row;
        let model = speech::selected_model();
        let chosen = gio::Settings::new(config::APP_ID).string("speech-language");
        let names: Vec<String> = std::iter::once(gettext("Automatic"))
            .chain(model.languages().map(speech::catalog::language_name))
            .collect();
        row.set_model(Some(&gtk::StringList::new(
            &names.iter().map(String::as_str).collect::<Vec<_>>(),
        )));
        row.set_selected(
            model
                .languages()
                .position(|language| language == chosen)
                .map_or(0, |index| index as u32 + 1),
        );
        row.set_visible(names.len() > 2);
    }

    fn update_speech_download(&self) {
        let imp = self.imp();
        let store = speech::Store::default();
        let model = speech::selected_model();
        let is_downloading = store.is_downloading();
        let is_installed = store.is_installed(model);

        let (subtitle, button) = if is_downloading {
            let percent = (store.progress() * 100.0).floor().to_string();
            (
                gettext_f("Downloading… {percent}%", &[("percent", &percent)]),
                gettext("Cancel"),
            )
        } else if is_installed {
            (gettext("Downloaded"), String::new())
        } else {
            (
                gettext_f(
                    "Not downloaded, about {size}",
                    &[("size", &glib::format_size(model.download_size()))],
                ),
                gettext("Download"),
            )
        };
        imp.speech_download_row.set_subtitle(&subtitle);
        imp.speech_download_button.set_label(&button);
        imp.speech_download_button
            .set_visible(is_downloading || !is_installed);
        imp.speech_remove_button
            .set_visible(is_installed && !is_downloading);
        imp.speech_model_row.set_sensitive(!is_downloading);
    }

    /// Shows the page called `name`, or the one of the MCP server as its row
    /// does.
    pub(crate) fn automation_show(&self, name: &str) {
        if name == "mcp" {
            let _ = WidgetExt::activate_action(self, "preferences.show-mcp", None);
        } else {
            self.pop_subpage();
            self.set_visible_page_name(name);
        }
    }

    /// The name of the page on screen.
    pub(crate) fn automation_page(&self) -> String {
        if self.imp().mcp_page.is_mapped() {
            "mcp".to_owned()
        } else {
            self.visible_page_name().unwrap_or_default().into()
        }
    }

    pub(crate) fn session(&self) -> &ui::Session {
        self.imp().session.get().unwrap()
    }
}

/// "N messages, M deleted · size" for the size of the message archive.
fn archive_size_text(statistics: crate::model::ArchiveStatistics) -> String {
    utils::freplace(
        gettext("{messages} messages, {deleted} deleted · {size}"),
        &[
            ("messages", &statistics.messages.to_string()),
            ("deleted", &statistics.deleted_messages.to_string()),
            ("size", &glib::format_size(statistics.size)),
        ],
    )
}
