use std::cell::Cell;
use std::cell::OnceCell;
use std::cell::RefCell;
use std::iter;

use adw::prelude::*;
use adw::subclass::prelude::*;
use glib::clone;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::graphene;
use gtk::CompositeTemplate;

use super::super::playback_manager;
use super::media_viewer_page::MediaViewerPage;
use super::media_viewer_page::MAX_ZOOM;
use super::media_viewer_page::ZOOM_STEP;
use super::save_media;
use crate::hotkeys;
use crate::model;
use crate::types::MessageId;
use crate::ui::ScaleRevealer;
use crate::ui::Session;
use crate::utils;

/// The number of media messages requested per search when older media is
/// loaded.
const MEDIA_PAGE_SIZE: i32 = 50;

/// How many pages from the beginning of the loaded media the next batch of
/// older media is fetched at the latest.
///
/// The beginning of the carousel holds the oldest media, which the user
/// reaches when navigating back in history.
const PRELOAD_AHEAD: usize = 3;

/// How many pages are kept alive on each side of the displayed one.
///
/// Pages further away are recycled, so that the viewer doesn't keep a
/// widget and a decoded image for every item of the media it browses. The
/// window is symmetric, so that the neighbors of the displayed item are
/// always ready while it is swiped.
const PAGE_WINDOW: usize = 2;

/// The duration of the animation that fades the background, in ms.
const ANIMATION_DURATION: u32 = 250;

/// How far a finger moves sideways before it counts as a swipe, in px.
const SWIPE_THRESHOLD: f64 = 8.0;

/// How far the pointer moves after a swipe before the navigation buttons
/// show up again, in px.
const POINTER_REVEAL_DISTANCE: f64 = 24.0;

/// An item shown by the media viewer.
#[derive(Debug, Clone)]
pub(crate) enum ViewerItem {
    /// A photo, identified by the file of its full-resolution version.
    Photo {
        file: tdlib::types::File,
        /// The files of the smaller sizes, the largest first. The chat shows
        /// one of them, so it is mostly there when the photo itself is not.
        smaller: Vec<tdlib::types::File>,
        /// The best preview at hand, shown while the photo is decoded or
        /// downloaded.
        placeholder: Option<gdk::Texture>,
    },
    /// A video or an animation (GIF), identified by the file of its media.
    Video {
        file: tdlib::types::File,
        /// A low-resolution preview shown while the video is decoded or
        /// downloaded.
        placeholder: Option<gdk::Texture>,
        /// Whether the item is an animation, which loops and stays muted.
        is_animation: bool,
    },
}

/// An entry of the media viewer: an item together with the id of the message
/// it belongs to.
///
/// The message ids are used to keep the pages of a media album together and
/// to avoid showing the same media twice.
#[derive(Debug, Clone)]
pub(crate) struct ViewerEntry {
    pub(crate) item: ViewerItem,
    pub(crate) message_id: MessageId,
}

impl ViewerItem {
    /// Builds the viewer item of the given photo.
    pub(crate) fn from_photo(
        photo: &tdlib::types::Photo,
        placeholder: Option<gdk::Texture>,
    ) -> Option<Self> {
        let mut sizes: Vec<_> = photo.sizes.iter().collect();
        // The order of TDLib is kept for equal sizes.
        sizes.sort_by_key(|size| size.width.max(size.height));
        let mut files = sizes.into_iter().rev().map(|size| size.photo.clone());

        Some(Self::Photo {
            file: files.next()?,
            smaller: files.collect(),
            placeholder: placeholder.or_else(|| {
                photo
                    .minithumbnail
                    .as_ref()
                    .and_then(crate::ui::texture_loader::minithumbnail)
            }),
        })
    }

    /// Builds the viewer item of the given message.
    ///
    /// The file is taken from the message content, which is a snapshot of
    /// the file state at the time the message was received. The tiles of a
    /// message track the file updates themselves, so they can provide a
    /// more recent state (see `MediaVideoTile::viewer_item`).
    ///
    /// Returns `None` for messages without viewable media content.
    pub(crate) fn from_message(message: &model::Message) -> Option<Self> {
        let content = message.content();

        match &content.0 {
            tdlib::enums::MessageContent::MessagePhoto(data) => Self::from_photo(&data.photo, None),
            tdlib::enums::MessageContent::MessageVideo(data) => Some(Self::Video {
                file: data.video.video.clone(),
                placeholder: data
                    .video
                    .minithumbnail
                    .as_ref()
                    .and_then(crate::ui::texture_loader::minithumbnail),
                is_animation: false,
            }),
            tdlib::enums::MessageContent::MessageAnimation(data) => Some(Self::Video {
                file: data.animation.animation.clone(),
                placeholder: data
                    .animation
                    .minithumbnail
                    .as_ref()
                    .and_then(crate::ui::texture_loader::minithumbnail),
                is_animation: true,
            }),
            _ => None,
        }
    }

    /// Whether this item is a photo, not a video or an animation.
    pub(crate) fn is_photo(&self) -> bool {
        matches!(self, Self::Photo { .. })
    }

    /// The file of this item.
    pub(crate) fn file(&self) -> &tdlib::types::File {
        match self {
            Self::Photo { file, .. } | Self::Video { file, .. } => file,
        }
    }

    /// The best preview of this item at hand, if any.
    pub(crate) fn placeholder(&self) -> Option<&gdk::Texture> {
        match self {
            Self::Photo { placeholder, .. } | Self::Video { placeholder, .. } => {
                placeholder.as_ref()
            }
        }
    }
}

/// Builds the viewer item of the given message for the media stream.
///
/// The stream only contains the photos and videos of the chat, matching
/// `SearchMessagesFilter::PhotoAndVideo`, so animations are excluded from
/// it even though the viewer can display them.
fn stream_item(message: &model::Message) -> Option<ViewerItem> {
    match ViewerItem::from_message(message) {
        Some(ViewerItem::Video {
            is_animation: true, ..
        }) => None,
        item => item,
    }
}

/// Collects the entries of the media messages of the loaded history of the
/// given chat that are newer than the message with the given id, in
/// chronological order.
///
/// The history contains the messages that are currently loaded in the chat,
/// which usually includes all the media around the message the viewer was
/// opened for. Media that is newer but not loaded is not part of the result.
fn collect_newer_entries(chat: &model::Chat, anchor_newest_id: MessageId) -> Vec<ViewerEntry> {
    let Some(history) = chat.history() else {
        return Vec::new();
    };

    let mut entries = Vec::new();

    for i in (0..history.n_items()).rev() {
        let Some(item) = history.item(i).and_downcast::<model::ChatHistoryItem>() else {
            continue;
        };

        let Some(message) = item.message() else {
            continue;
        };

        if message.media_album_id() != 0 {
            let Some(album) = message.media_album() else {
                continue;
            };

            entries.extend(album.messages().into_iter().filter_map(|message| {
                if message.id() <= anchor_newest_id {
                    return None;
                }

                stream_item(&message).map(|item| ViewerEntry {
                    item,
                    message_id: message.id(),
                })
            }));
        } else {
            if message.id() <= anchor_newest_id {
                continue;
            }

            entries.extend(stream_item(message).map(|item| ViewerEntry {
                item,
                message_id: message.id(),
            }));
        }
    }

    entries
}

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/content/media_viewer.ui")]
    pub(crate) struct MediaViewer {
        #[template_child]
        pub(super) toolbar_view: TemplateChild<adw::ToolbarView>,
        #[template_child]
        pub(super) header_bar: TemplateChild<adw::HeaderBar>,
        #[template_child]
        pub(super) revealer: TemplateChild<ScaleRevealer>,
        #[template_child]
        pub(super) carousel: TemplateChild<adw::Carousel>,
        #[template_child]
        pub(super) previous_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) next_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) zoom_box: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) save_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub(super) context_menu_model: TemplateChild<gio::MenuModel>,
        /// The menu shown on a right click or a long press on the media.
        pub(super) context_menu: OnceCell<gtk::PopoverMenu>,
        /// The page whose zoom the buttons follow, with its handler.
        pub(super) zoom_handler:
            RefCell<Option<(glib::WeakRef<MediaViewerPage>, glib::SignalHandlerId)>>,
        /// The session this viewer belongs to.
        pub(super) session: glib::WeakRef<model::ClientStateSession>,
        /// The chat whose media is browsed by this viewer.
        pub(super) chat: glib::WeakRef<model::Chat>,
        /// The entries shown by the viewer, in chronological order, from
        /// the oldest to the newest message.
        ///
        /// This is the single source of truth of the content of the viewer:
        /// the carousel only holds the pages of the entries around the
        /// displayed one, which are recycled as the user navigates.
        pub(super) entries: RefCell<Vec<ViewerEntry>>,
        /// The live page of each entry, if any.
        ///
        /// This is always aligned with `entries`: the page of an entry is
        /// `Some` only while the entry is within the window of pages kept
        /// alive around the displayed one.
        pub(super) pages: RefCell<Vec<Option<MediaViewerPage>>>,
        /// The pages that were recycled and can be reused for other
        /// entries.
        pub(super) pool: RefCell<Vec<MediaViewerPage>>,
        /// Whether the live pages are currently being reconciled with the
        /// entries, in which case the page changes caused by the inserts
        /// and removals of the carousel are ignored.
        pub(super) is_reconciling: Cell<bool>,
        /// The id of the oldest media message that is shown. Fetched
        /// messages with a greater or equal id are known already and are
        /// filtered out.
        pub(super) oldest_message_id: Cell<MessageId>,
        /// The id from which the next batch of older media is searched, or
        /// `0` if there is none.
        pub(super) next_older_id: Cell<MessageId>,
        /// Whether there may be older media to load.
        pub(super) has_more: Cell<bool>,
        /// Whether a batch of older media is currently being searched.
        pub(super) is_fetching: Cell<bool>,
        /// The index of the currently displayed item.
        pub(super) active_index: Cell<usize>,
        /// The page of the currently displayed item, if any.
        pub(super) active_page: glib::WeakRef<MediaViewerPage>,
        /// Whether the viewer was closed, in which case no item may be
        /// displayed anymore.
        ///
        /// The completion of a download is asynchronous, so it may still
        /// arrive after the viewer was closed.
        pub(super) closed: Cell<bool>,
        /// Incremented every time the viewer is opened, used to discard the
        /// results of asynchronous operations that became out-of-date.
        pub(super) open_generation: Cell<u64>,
        /// Whether the carousel still has to be brought to the active page
        /// once it is laid out, see [`super::MediaViewer::pin_active_page`].
        pub(super) settle_pending: Cell<bool>,
        /// The API to keep track of the animation that fades the background.
        pub(super) fade_animation: OnceCell<adw::TimedAnimation>,
        /// Whether the navigation buttons are hidden because the user
        /// swipes through the media.
        pub(super) buttons_hidden_by_swipe: Cell<bool>,
        /// Where the pointer was when the buttons were hidden, the distance
        /// it has to move from there to show them again.
        pub(super) pointer_at_hide: Cell<Option<(f64, f64)>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MediaViewer {
        const NAME: &'static str = "PaplMediaViewer";
        type Type = super::MediaViewer;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);

            klass.install_action("media-viewer.close", None, |viewer, _, _| {
                viewer.close();
            });
            klass.install_action("media-viewer.zoom-in", None, |viewer, _, _| {
                viewer.zoom_active_page(Some(ZOOM_STEP));
            });
            klass.install_action("media-viewer.zoom-out", None, |viewer, _, _| {
                viewer.zoom_active_page(Some(1.0 / ZOOM_STEP));
            });
            klass.install_action("media-viewer.zoom-reset", None, |viewer, _, _| {
                viewer.zoom_active_page(None);
            });
            klass.install_action("media-viewer.copy", None, |viewer, _, _| {
                viewer.copy_active_item();
            });
            klass.install_action("media-viewer.save", None, |viewer, _, _| {
                viewer.save_active_item();
            });
            klass.install_action("media-viewer.previous", None, |viewer, _, _| {
                viewer.navigate(-1);
            });
            klass.install_action("media-viewer.next", None, |viewer, _, _| {
                viewer.navigate(1);
            });
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for MediaViewer {
        fn constructed(&self) {
            self.parent_constructed();

            let obj = self.obj();

            let imp = obj.imp();

            // The keys of the viewer, see `hotkeys`.
            hotkeys::attach(
                &*obj,
                hotkeys::Group::MediaViewer,
                false,
                gtk::ShortcutScope::Local,
                clone!(
                    #[weak]
                    obj,
                    #[upgrade_or]
                    false,
                    move |action, arg| obj.is_visible() && hotkeys::activate(&obj, action, arg)
                ),
            );

            imp.previous_button.connect_clicked(clone!(
                #[weak]
                obj,
                move |_| {
                    obj.navigate(-1);
                }
            ));
            imp.next_button.connect_clicked(clone!(
                #[weak]
                obj,
                move |_| {
                    obj.navigate(1);
                }
            ));

            obj.setup_swipe_detection();
            obj.setup_context_menu();

            imp.carousel.connect_page_changed(clone!(
                #[weak]
                obj,
                move |_, index| {
                    obj.handle_page_changed(index);
                }
            ));

            imp.revealer.connect_transition_done(clone!(
                #[weak]
                obj,
                move |revealer| {
                    if !revealer.reveal_child() {
                        obj.set_visible(false);
                    }
                }
            ));
        }

        fn dispose(&self) {
            if let Some(manager) = self.obj().playback_manager() {
                manager.stop();
            }

            if let Some(menu) = self.context_menu.get() {
                menu.unparent();
            }
            self.dispose_template();
        }
    }

    impl WidgetImpl for MediaViewer {
        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.toolbar_view.measure(gtk::Orientation::Vertical, width);

            let allocation = gtk::Allocation::new(0, 0, width, height);
            self.toolbar_view.size_allocate(&allocation, baseline);

            // Before anything is drawn: a carousel that shows another page
            // than the active one is scrolled now and laid out again, so
            // that the first frame of the opening already shows the right
            // photo.
            if self.obj().settle_on_active_page() {
                self.toolbar_view.size_allocate(&allocation, baseline);
            }

            if let Some(menu) = self.context_menu.get() {
                menu.present();
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();

            let progress = self.fade_animation().value();

            if progress > 0.0 {
                let background_color = gdk::RGBA::new(0.0, 0.0, 0.0, progress as f32);
                let bounds = graphene::Rect::new(0.0, 0.0, obj.width() as f32, obj.height() as f32);
                snapshot.append_color(&background_color, &bounds);
            }

            obj.snapshot_child(&*self.toolbar_view, snapshot);
        }
    }

    impl MediaViewer {
        /// The file of the displayed item and the name suggested for it.
        ///
        /// The name is taken from the message when it is loaded, else it is
        /// made up from the kind of the item.
        pub(super) fn active_entry_savable_file(&self) -> Option<save_media::SavableFile> {
            let entries = self.entries.borrow();
            let entry = entries.get(self.active_index.get())?;
            let message = self
                .chat
                .upgrade()
                .and_then(|chat| chat.message(entry.message_id));
            if let Some(file) = message.as_ref().and_then(save_media::message_savable_file) {
                if file.file_id == entry.item.file().id {
                    return Some(file);
                }
            }
            let (prefix, extension) = match &entry.item {
                ViewerItem::Photo { .. } => ("photo", ".jpg"),
                ViewerItem::Video {
                    is_animation: true, ..
                } => ("animation", ".mp4"),
                ViewerItem::Video { .. } => ("video", ".mp4"),
            };
            Some(save_media::SavableFile {
                file_id: entry.item.file().id,
                name: format!("{prefix}_{}{extension}", entry.message_id),
            })
        }

        /// The API to keep track of the animation that fades the background.
        pub(super) fn fade_animation(&self) -> &adw::TimedAnimation {
            self.fade_animation.get_or_init(|| {
                let obj = self.obj();
                let target = adw::CallbackAnimationTarget::new(clone!(
                    #[weak]
                    obj,
                    move |value| {
                        obj.imp().header_bar.set_opacity(value);

                        obj.queue_draw();
                    }
                ));

                // Not adw::TimedAnimation::new(): libadwaita annotates the
                // returned reference as not transferred, so the binding takes
                // another one and the animation is never freed.
                adw::TimedAnimation::builder()
                    .widget(&*obj)
                    .value_from(0.0)
                    .value_to(1.0)
                    .duration(ANIMATION_DURATION)
                    .target(&target)
                    .build()
            })
        }
    }
}

glib::wrapper! {
    pub(crate) struct MediaViewer(ObjectSubclass<imp::MediaViewer>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl MediaViewer {
    /// Opens the media viewer on the given entries, starting at `index`.
    ///
    /// The viewer is an overlay of the session that the given widget
    /// belongs to and is revealed with an animation that starts at that
    /// widget.
    ///
    /// The viewer browses the media of the chat of the entries like a
    /// timeline: navigating to the left scrolls back in history, towards
    /// older media, which is searched with TDLib and prepended as the user
    /// reaches it, while the media that is newer than the initially
    /// displayed group is taken from the loaded history of the chat.
    pub(crate) fn present(
        parent: &impl IsA<gtk::Widget>,
        chat: &model::Chat,
        entries: Vec<ViewerEntry>,
        index: usize,
    ) {
        if entries.is_empty() {
            return;
        }

        let Some(session) = parent
            .ancestor(Session::static_type())
            .and_downcast::<Session>()
        else {
            return;
        };

        session.show_media_viewer(parent, chat, entries, index);
    }

    /// Scrolls the carousel to the page of the active item if it shows
    /// another one, once the carousel is laid out after an opening.
    ///
    /// Called right after the carousel is allocated, when it knows where
    /// its pages are and scrolls at once. Returns whether it was scrolled,
    /// in which case it has to be allocated again.
    fn settle_on_active_page(&self) -> bool {
        let imp = self.imp();

        if !imp.settle_pending.get() || imp.closed.get() {
            return false;
        }

        let Some(page) = imp.active_page.upgrade() else {
            return false;
        };
        let Some(position) = (0..imp.carousel.n_pages())
            .find(|&i| imp.carousel.nth_page(i) == *page.upcast_ref::<gtk::Widget>())
        else {
            return false;
        };
        let is_settled = || (imp.carousel.position() - position as f64).abs() < 0.001;

        if is_settled() {
            imp.settle_pending.set(false);
            return false;
        }

        log::debug!(
            "Media viewer: the carousel is at {} instead of {position}, scrolling",
            imp.carousel.position()
        );
        imp.carousel.scroll_to(&page, false);

        if is_settled() {
            imp.settle_pending.set(false);
        } else {
            // The carousel gives a new page its size in the next frame only:
            // try again then.
            self.add_tick_callback(|viewer, _| {
                if viewer.imp().settle_pending.get() {
                    viewer.imp().carousel.queue_resize();
                }
                glib::ControlFlow::Break
            });
        }

        true
    }

    /// Makes the carousel show the active page from its next layout on.
    ///
    /// The viewer decides which page is the active one, and the carousel
    /// follows. It must not be asked to scroll right after pages were added
    /// or removed: it only learns where its pages are when it is laid out,
    /// and defers the scroll to an idle handler that may run before that.
    /// All the new pages are at the position 0 then, so it goes to a wrong
    /// page, and tells so with `page-changed` as if the user went there.
    ///
    /// So the scroll is made by [`Self::settle_on_active_page`] within the
    /// layout, and until then the page changes of the carousel are ignored.
    fn pin_active_page(&self) {
        let imp = self.imp();
        imp.settle_pending.set(true);
        // Not queue_allocate(), which would lay out the carousel alone,
        // without the viewer that scrolls it.
        imp.carousel.queue_resize();
    }

    /// Prepares the viewer to show the given entries, starting at `index`,
    /// and reveals it with a transition from `source_widget`.
    ///
    /// The viewer browses the media of the chat of the entries like a
    /// timeline: navigating to the left scrolls back in history, towards
    /// older media, which is searched with TDLib and prepended as the user
    /// reaches it, while the media that is newer than the initially
    /// displayed group is taken from the loaded history of the chat.
    pub(crate) fn open(
        &self,
        source_widget: &impl IsA<gtk::Widget>,
        chat: &model::Chat,
        entries: Vec<ViewerEntry>,
        index: usize,
    ) {
        if entries.is_empty() {
            return;
        }

        let imp = self.imp();
        let session = chat.session_();

        imp.open_generation.set(imp.open_generation.get() + 1);
        imp.closed.set(false);
        imp.buttons_hidden_by_swipe.set(false);
        imp.pointer_at_hide.set(None);
        imp.is_fetching.set(false);

        // The shared playback is deliberately left alone here: stopping it
        // tears its pipeline down synchronously on the main thread, which
        // blocks for as long as the audio device takes to respond, so the
        // UI would freeze before any photo is shown. A video of a previous
        // opening is still stopped by the deactivation of its page below,
        // and a video of this opening takes the stream over when it plays.

        imp.session.set(Some(&session));
        imp.chat.set(Some(chat));

        let anchor_newest_id = entries.iter().map(|entry| entry.message_id).max().unwrap();
        let prefix = collect_newer_entries(chat, anchor_newest_id);
        let index = index.min(entries.len() - 1);

        let anchor_oldest_id = entries.iter().map(|entry| entry.message_id).min().unwrap();
        imp.oldest_message_id.set(anchor_oldest_id);
        imp.next_older_id.set(anchor_oldest_id);
        imp.has_more.set(true);

        let recycled: Vec<MediaViewerPage> = imp.pages.borrow_mut().drain(..).flatten().collect();
        for page in recycled {
            page.deactivate();
            imp.carousel.remove(&page);
            imp.pool.borrow_mut().push(page);
        }

        *imp.entries.borrow_mut() = entries.into_iter().chain(prefix).collect();
        *imp.pages.borrow_mut() = vec![None; imp.entries.borrow().len()];
        imp.active_page.set(None);
        imp.active_index.set(index);

        self.reconcile_pages(&session);
        self.pin_active_page();

        // The transition starts before the media is displayed, so that the
        // viewer shows up with the placeholder of the active page even if
        // the display of the media takes a while.
        self.reveal(source_widget);

        self.display_item(imp.active_index.get());

        self.maybe_fetch_older();
    }

    /// Whether the viewer is shown and not being closed.
    pub(crate) fn is_open(&self) -> bool {
        self.is_visible() && !self.imp().closed.get()
    }

    /// Reveals the viewer with a transition that starts at `source_widget`.
    fn reveal(&self, source_widget: &impl IsA<gtk::Widget>) {
        let imp = self.imp();

        self.set_visible(true);
        self.grab_focus();

        imp.revealer
            .set_source_widget(Some(source_widget.upcast_ref()));
        imp.revealer.set_reveal_child(true);

        let animation = imp.fade_animation();
        animation.set_value_from(animation.value());
        animation.set_value_to(1.0);
        animation.play();
    }

    /// Closes the viewer, transitioning back to its source widget.
    pub(crate) fn close(&self) {
        let imp = self.imp();

        if imp.closed.get() {
            return;
        }

        imp.closed.set(true);
        imp.settle_pending.set(false);

        if let Some(page) = imp.active_page.upgrade() {
            page.deactivate();
        }

        imp.revealer.set_reveal_child(false);

        let animation = imp.fade_animation();
        animation.set_value_from(animation.value());
        animation.set_value_to(0.0);
        animation.play();
    }

    /// Makes sure that a page exists for every entry within the window
    /// around the displayed one, and recycles the pages outside of it.
    ///
    /// The carousel only ever holds the pages of the window, in the order
    /// of the entries. Inserts and removals shift the indices reported by
    /// the carousel, so the changes it reports while this method runs are
    /// ignored and the index of the displayed page is re-derived from the
    /// page itself afterwards.
    fn reconcile_pages(&self, session: &model::ClientStateSession) {
        let imp = self.imp();

        if imp.closed.get() {
            return;
        }

        let count = imp.entries.borrow().len();
        if count == 0 {
            return;
        }

        imp.is_reconciling.set(true);
        // While the user swipes, the carousel itself keeps its position as
        // pages come and go.
        let is_resting = imp.carousel.position().fract() == 0.0;
        let mut has_changed = false;

        let active = imp.active_index.get().min(count - 1);
        imp.active_index.set(active);

        let start = active.saturating_sub(PAGE_WINDOW);
        let end = (active + PAGE_WINDOW).min(count - 1);

        let recycled: Vec<MediaViewerPage> = {
            let mut pages = imp.pages.borrow_mut();
            let mut recycled = Vec::new();

            for (i, slot) in pages.iter_mut().enumerate() {
                if (i < start || i > end) && slot.is_some() {
                    recycled.push(slot.take().unwrap());
                }
            }

            recycled
        };

        for page in recycled {
            page.deactivate();
            imp.carousel.remove(&page);
            imp.pool.borrow_mut().push(page);
            has_changed = true;
        }

        // Create or reuse a page for every entry of the window that has
        // none yet.
        for i in start..=end {
            if imp.pages.borrow()[i].is_some() {
                continue;
            }

            let page = self.make_page(session, i);

            let position = imp.pages.borrow()[..i]
                .iter()
                .filter(|slot| slot.is_some())
                .count() as u32;
            imp.carousel.insert(&page, position as i32);

            imp.pages.borrow_mut()[i] = Some(page);
            has_changed = true;
        }

        if has_changed && is_resting {
            self.pin_active_page();
        }

        if let Some(selected) = imp.active_page.upgrade() {
            if let Some(index) = imp
                .pages
                .borrow()
                .iter()
                .position(|slot| slot.as_ref() == Some(&selected))
            {
                imp.active_index.set(index);
            }
        }

        imp.is_reconciling.set(false);

        self.update_navigation(imp.active_index.get());
    }

    /// Creates a page for the entry at the given index, reusing a recycled
    /// page if there is one.
    fn make_page(&self, session: &model::ClientStateSession, index: usize) -> MediaViewerPage {
        let imp = self.imp();
        let entry = imp.entries.borrow()[index].clone();
        let page = imp.pool.borrow_mut().pop().unwrap_or_default();

        page.set_item(session, entry.item, self.playback_manager().as_ref());

        page
    }

    /// The shared playback engine of the session this viewer belongs to.
    fn playback_manager(&self) -> Option<playback_manager::PlaybackManager> {
        self.ancestor(Session::static_type())
            .and_downcast::<Session>()
            .map(|session| session.playback_manager().clone())
    }

    /// Updates the navigation UI for the given index.
    fn update_navigation(&self, index: usize) {
        let imp = self.imp();
        let count = imp.entries.borrow().len();

        let shown = !imp.buttons_hidden_by_swipe.get();
        imp.previous_button
            .set_visible(shown && (index > 0 || imp.has_more.get()));
        imp.next_button.set_visible(shown && index + 1 < count);
    }

    /// Hides the navigation buttons once the user swipes with a touchpad or
    /// a finger, and shows them again when a mouse moves.
    ///
    /// The controllers only observe the events, the swipe itself is handled
    /// by the carousel.
    fn setup_swipe_detection(&self) {
        let imp = self.imp();

        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
        scroll.connect_scroll(clone!(
            #[weak(rename_to = obj)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |controller, dx, dy| {
                let is_touchpad = controller
                    .current_event_device()
                    .is_some_and(|d| d.source() == gdk::InputSource::Touchpad);
                if is_touchpad && dx.abs() > dy.abs() {
                    obj.hide_buttons_for_swipe();
                }
                glib::Propagation::Proceed
            }
        ));
        imp.carousel.add_controller(scroll);

        let drag = gtk::GestureDrag::new();
        drag.set_touch_only(true);
        drag.set_propagation_phase(gtk::PropagationPhase::Capture);
        drag.connect_drag_update(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, dx, dy| {
                if dx.abs() >= SWIPE_THRESHOLD && dx.abs() > dy.abs() {
                    obj.hide_buttons_for_swipe();
                }
            }
        ));
        imp.carousel.add_controller(drag);

        let motion = gtk::EventControllerMotion::new();
        motion.connect_motion(clone!(
            #[weak(rename_to = obj)]
            self,
            move |controller, x, y| {
                let is_touch = controller
                    .current_event_device()
                    .is_some_and(|d| d.source() == gdk::InputSource::Touchscreen);
                if !is_touch {
                    obj.handle_pointer_motion(x, y);
                }
            }
        ));
        self.add_controller(motion);
    }

    /// Hides the navigation buttons while the user swipes, if the carousel
    /// can be swiped.
    fn hide_buttons_for_swipe(&self) {
        let imp = self.imp();

        if !imp.carousel.is_interactive() || imp.buttons_hidden_by_swipe.get() {
            return;
        }

        imp.buttons_hidden_by_swipe.set(true);
        imp.pointer_at_hide.set(None);
        self.update_navigation(imp.active_index.get());
    }

    /// Shows the navigation buttons again once the pointer moved far
    /// enough since they were hidden.
    fn handle_pointer_motion(&self, x: f64, y: f64) {
        let imp = self.imp();

        if !imp.buttons_hidden_by_swipe.get() {
            return;
        }

        let Some((x0, y0)) = imp.pointer_at_hide.get() else {
            // The first motion after the swipe only tells where the pointer
            // rests.
            imp.pointer_at_hide.set(Some((x, y)));
            return;
        };

        if (x - x0).hypot(y - y0) >= POINTER_REVEAL_DISTANCE {
            self.show_buttons_after_swipe();
        }
    }

    /// Shows the navigation buttons hidden by a swipe.
    fn show_buttons_after_swipe(&self) {
        let imp = self.imp();

        imp.buttons_hidden_by_swipe.set(false);
        imp.pointer_at_hide.set(None);
        self.update_navigation(imp.active_index.get());
    }

    /// Navigates to the next or previous item, if there is one.
    ///
    /// Navigating towards the beginning of the loaded media, which holds
    /// the oldest media, fetches more of it, so that the next navigation
    /// can continue.
    fn navigate(&self, delta: i32) {
        let imp = self.imp();

        let count = imp.entries.borrow().len() as i64;
        let index = imp.active_index.get() as i64 + delta as i64;

        if index < 0 {
            if delta < 0 {
                self.maybe_fetch_older();
            }

            return;
        }

        if index >= count {
            return;
        }

        // The carousel is not laid out yet and cannot scroll.
        if imp.settle_pending.get() {
            self.go_to(index as usize);
            self.pin_active_page();
            return;
        }

        let Some(page) = imp.pages.borrow().get(index as usize).cloned().flatten() else {
            return;
        };

        imp.carousel.scroll_to(&page, true);
    }

    /// Makes the page of the entry at `index` the active one, wherever the
    /// carousel is.
    fn go_to(&self, index: usize) {
        let imp = self.imp();

        // Before reconcile_pages, which keeps the pages around the displayed
        // one.
        self.display_item(index);

        if let Some(session) = imp.session.upgrade() {
            self.reconcile_pages(&session);
        }

        self.update_navigation(imp.active_index.get());
        self.maybe_preload(imp.active_index.get());
    }

    /// Updates the navigation UI and displays the page the carousel settled
    /// on.
    ///
    /// `page-changed` is emitted only once the settle animation is done, so
    /// the items the carousel flies through during a swipe are never loaded.
    /// While the carousel is still to be brought to the active page, it is
    /// not where the user went, and is ignored.
    fn handle_page_changed(&self, index: u32) {
        let imp = self.imp();

        if imp.closed.get() || imp.is_reconciling.get() || imp.settle_pending.get() {
            return;
        }

        let widget = imp.carousel.nth_page(index);
        let Some(page) = widget.downcast_ref::<MediaViewerPage>() else {
            return;
        };

        let Some(entry_index) = imp
            .pages
            .borrow()
            .iter()
            .position(|slot| slot.as_ref() == Some(page))
        else {
            return;
        };

        if let Some(selected) = imp.active_page.upgrade() {
            if selected == *page {
                imp.active_index.set(entry_index);
                self.update_navigation(entry_index);
                self.maybe_preload(entry_index);

                return;
            }
        }

        self.go_to(entry_index);
    }

    /// Fetches the next batch of older media if the user is close to the
    /// beginning of the loaded media.
    fn maybe_preload(&self, index: usize) {
        let imp = self.imp();

        if imp.has_more.get() && index <= PRELOAD_AHEAD {
            self.maybe_fetch_older();
        }
    }

    /// Fetches the next batch of older media, if there may be one and none
    /// is being fetched already.
    fn maybe_fetch_older(&self) {
        let imp = self.imp();

        if imp.closed.get() || !imp.has_more.get() || imp.is_fetching.get() {
            return;
        }

        let Some(session) = imp.session.upgrade() else {
            return;
        };

        let Some(chat) = imp.chat.upgrade() else {
            return;
        };

        imp.is_fetching.set(true);

        let from_id = imp.next_older_id.get();
        let generation = imp.open_generation.get();

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let result = chat.search_media_messages(from_id, MEDIA_PAGE_SIZE).await;

                let imp = obj.imp();

                if imp.closed.get() || imp.open_generation.get() != generation {
                    return;
                }

                imp.is_fetching.set(false);

                match result {
                    Ok(page) => obj.handle_media_page(&session, page),
                    Err(error) => {
                        log::warn!("Failed to search media messages: {error:?}");
                        imp.has_more.set(false);
                        obj.update_navigation(imp.active_index.get());
                    }
                }
            }
        ));
    }

    /// Adds the fetched page of media messages to the viewer.
    ///
    /// The messages are in reverse chronological order and are prepended
    /// one by one, so that the pages end up in chronological order at the
    /// beginning of the carousel. The pages of a media album stay together,
    /// since its messages are consecutive and every batch is a contiguous
    /// range of messages.
    fn handle_media_page(&self, session: &model::ClientStateSession, page: model::MediaSearchPage) {
        let imp = self.imp();

        imp.has_more.set(page.next_from_message_id != 0);
        imp.next_older_id.set(page.next_from_message_id);

        let oldest_known_id = imp.oldest_message_id.get();
        let fetched: Vec<model::Message> = page
            .messages
            .into_iter()
            .filter(|message| message.id() < oldest_known_id)
            .collect();

        if fetched.is_empty() {
            self.update_navigation(imp.active_index.get());
            return;
        }

        if let Some(oldest) = fetched.last().map(|message| message.id()) {
            imp.oldest_message_id.set(oldest);
        }

        let new_entries: Vec<ViewerEntry> = fetched
            .iter()
            .filter_map(|message| {
                stream_item(message).map(|item| ViewerEntry {
                    item,
                    message_id: message.id(),
                })
            })
            .collect();

        if new_entries.is_empty() {
            self.update_navigation(imp.active_index.get());
            return;
        }

        let n_new = new_entries.len();
        imp.active_index.set(imp.active_index.get() + n_new);
        imp.entries
            .borrow_mut()
            .splice(0..0, new_entries.into_iter().rev());
        imp.pages
            .borrow_mut()
            .splice(0..0, iter::repeat_n(None, n_new));

        self.reconcile_pages(session);

        self.update_navigation(imp.active_index.get());

        self.maybe_preload(imp.active_index.get());
    }

    /// Shows the menu with "Copy" and "Save" on a right click or a long press (touch)
    /// on the media.
    fn setup_context_menu(&self) {
        let imp = self.imp();
        let menu = gtk::PopoverMenu::from_model(Some(&*imp.context_menu_model));
        menu.set_has_arrow(false);
        menu.set_halign(gtk::Align::Start);
        menu.set_parent(self);
        imp.context_menu.set(menu).unwrap();

        let right_click = gtk::GestureClick::new();
        right_click.set_button(gdk::BUTTON_SECONDARY);
        right_click.connect_pressed(clone!(
            #[weak(rename_to = obj)]
            self,
            move |gesture, _, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                obj.show_context_menu(&*obj.imp().carousel, x, y);
            }
        ));
        imp.carousel.add_controller(right_click);

        let long_press = gtk::GestureLongPress::new();
        long_press.set_touch_only(true);
        long_press.connect_pressed(clone!(
            #[weak(rename_to = obj)]
            self,
            move |gesture, x, y| {
                gesture.set_state(gtk::EventSequenceState::Claimed);
                obj.show_context_menu(&*obj.imp().carousel, x, y);
            }
        ));
        imp.carousel.add_controller(long_press);
    }

    /// Shows the context menu at `x`, `y` of `widget`.
    fn show_context_menu(&self, widget: &impl IsA<gtk::Widget>, x: f64, y: f64) {
        let imp = self.imp();
        // A popover needs the surface of a window.
        if self.root().is_none() || imp.active_entry_savable_file().is_none() {
            return;
        }
        let Some(menu) = imp.context_menu.get() else {
            return;
        };
        let point = widget
            .compute_point(self, &graphene::Point::new(x as f32, y as f32))
            .unwrap_or_else(|| graphene::Point::new(x as f32, y as f32));
        menu.set_pointing_to(Some(&gdk::Rectangle::new(
            point.x() as i32,
            point.y() as i32,
            1,
            1,
        )));
        menu.popup();
    }

    /// Saves the file of the displayed item where the user picks.
    /// Copies the displayed photo or video to the clipboard.
    fn copy_active_item(&self) {
        let imp = self.imp();
        let Some(session) = imp.session.upgrade() else {
            return;
        };
        let item = imp
            .entries
            .borrow()
            .get(imp.active_index.get())
            .map(|entry| (entry.item.file().id, entry.item.is_photo()));
        if let Some((file_id, is_photo)) = item {
            save_media::copy(self, &session, file_id, is_photo);
        }
    }

    fn save_active_item(&self) {
        let imp = self.imp();
        let Some(session) = imp.session.upgrade() else {
            return;
        };
        if let Some(file) = imp.active_entry_savable_file() {
            save_media::save(self, &session, file);
        }
    }

    /// Zooms the displayed photo by `factor`, or back to fit with `None`.
    fn zoom_active_page(&self, factor: Option<f64>) {
        let Some(page) = self.imp().active_page.upgrade() else {
            return;
        };
        match factor {
            Some(factor) => page.zoom_by(factor, None),
            None => page.set_zoom(1.0, None),
        }
    }

    /// Makes the zoom buttons and the carousel follow the zoom of `page`.
    fn follow_zoom_of(&self, page: &MediaViewerPage) {
        let imp = self.imp();
        if let Some((old, handler)) = imp.zoom_handler.take() {
            if let Some(old) = old.upgrade() {
                old.disconnect(handler);
            }
        }
        let handler = page.connect_notify_local(
            Some("zoom"),
            clone!(
                #[weak(rename_to = obj)]
                self,
                move |page, _| obj.update_zoom_ui(page)
            ),
        );
        imp.zoom_handler.replace(Some((page.downgrade(), handler)));
        self.update_zoom_ui(page);
    }

    /// Shows the zoom buttons for photos, and keeps the carousel from
    /// swiping while a photo is zoomed in, so that dragging scrolls it.
    fn update_zoom_ui(&self, page: &MediaViewerPage) {
        let imp = self.imp();
        let zoom = page.zoom();
        imp.zoom_box.set_visible(page.can_zoom());
        self.action_set_enabled("media-viewer.zoom-in", page.can_zoom() && zoom < MAX_ZOOM);
        self.action_set_enabled("media-viewer.zoom-out", zoom > 1.0);
        self.action_set_enabled("media-viewer.zoom-reset", zoom > 1.0);
        imp.carousel.set_interactive(zoom <= 1.0);
    }

    /// The message of the page that is really on screen, in the middle of the
    /// carousel, whatever the viewer believes to display.
    pub(crate) fn shown_page(&self) -> Option<(MessageId, MediaViewerPage)> {
        let imp = self.imp();
        let middle = imp.carousel.width() as f32 / 2.0;
        let pages = imp.pages.borrow();
        pages
            .iter()
            .zip(imp.entries.borrow().iter())
            .find_map(|(page, entry)| {
                let page = page.as_ref()?;
                let bounds = page.compute_bounds(&*imp.carousel)?;
                (bounds.x() <= middle && middle < bounds.x() + bounds.width())
                    .then(|| (entry.message_id, page.clone()))
            })
    }

    #[cfg(test)]
    fn shown_message_id(&self) -> Option<MessageId> {
        self.shown_page().map(|(id, _)| id)
    }

    /// Displays the item at the given index.
    ///
    /// The previously displayed page is deactivated, so that at most one
    /// item is fully decoded and one video is played at any time. The
    /// display itself is up to the page: a photo is decoded right away,
    /// while the playback of a video is started as soon as its file is
    /// downloaded.
    fn display_item(&self, index: usize) {
        let imp = self.imp();

        if imp.closed.get() {
            return;
        }

        let Some(page) = imp.pages.borrow().get(index).cloned().flatten() else {
            return;
        };

        imp.active_index.set(index);

        if let Some(previous_page) = imp.active_page.upgrade() {
            if previous_page != page {
                previous_page.deactivate();
            }
        }
        imp.active_page.set(Some(&page));
        self.follow_zoom_of(&page);

        page.activate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::test_support::*;

    const CHAT: i64 = ME;
    const ALBUM: i64 = 777;

    #[test]
    fn viewer_items_of_messages() {
        isolated(|| {
            let session = session();
            let chat = add_chat(&session, CHAT);

            let photo = model::Message::new(&chat, message(CHAT, 1, DAY, 0, photo("")));
            let item = ViewerItem::from_message(&photo).unwrap();
            assert!(matches!(item, ViewerItem::Photo { .. }));
            // The largest size of the photo is shown
            assert_eq!(item.file().id, 1);
            assert!(item.placeholder().is_none());

            let text = model::Message::new(&chat, message(CHAT, 2, DAY, 0, text("hi")));
            assert!(ViewerItem::from_message(&text).is_none());
            assert!(stream_item(&text).is_none());
        });
    }

    #[test]
    fn newer_entries_include_album_members() {
        isolated(|| {
            let session = session();
            let chat = add_chat(&session, CHAT);
            let history = model::ChatHistoryModel::new(&chat);

            new_message(&session, message(CHAT, 1, DAY, 0, photo("")));
            new_message(&session, message(CHAT, 2, DAY, 0, text("not media")));
            for id in 3..=5 {
                new_message(&session, message(CHAT, id, DAY, ALBUM, photo("")));
            }
            new_message(&session, message(CHAT, 6, DAY, 0, photo("")));

            let ids = |anchor| -> Vec<MessageId> {
                collect_newer_entries(&chat, anchor)
                    .iter()
                    .map(|entry| entry.message_id)
                    .collect()
            };

            // From the oldest to the newest, album members one by one
            assert_eq!(ids(0), [1, 3, 4, 5, 6]);
            assert_eq!(ids(1), [3, 4, 5, 6]);
            assert_eq!(ids(4), [5, 6]);
            assert!(ids(6).is_empty());

            drop(history);
            assert!(collect_newer_entries(&chat, 0).is_empty());
        });
    }
}

/// Runs the main loops for `duration`: the default one, of GTK and its
/// frames, and that of the isolated check.
#[cfg(test)]
fn run_for(duration: std::time::Duration) {
    let deadline = std::time::Instant::now() + duration;
    loop {
        while glib::MainContext::default().iteration(false) {}
        while glib::MainContext::ref_thread_default().iteration(false) {}
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Runs the main loop until `widget` has just had a frame, so that the next
/// one is a while away.
#[cfg(test)]
fn run_until_frame(widget: &impl IsA<gtk::Widget>) {
    let clock = widget.frame_clock().expect("a widget in a window");
    let painted = std::rc::Rc::new(Cell::new(false));
    let handler = clock.connect_after_paint({
        let painted = painted.clone();
        move |_| painted.set(true)
    });
    widget.queue_draw();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !painted.get() && std::time::Instant::now() < deadline {
        glib::MainContext::default().iteration(false);
    }
    clock.disconnect(handler);
    assert!(painted.get(), "no frame");
}

/// Checks of the media viewer that need GTK, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_check() {
    use crate::model::test_support::*;

    eprintln!("media viewer: open an album, close");

    isolated(|| {
        let session = session();
        let chat = add_chat(&session, ME);
        let history = model::ChatHistoryModel::new(&chat);
        for id in 1..=3 {
            new_message(&session, message(ME, id, DAY, 77, photo("")));
        }
        new_message(&session, message(ME, 4, DAY, 0, text("not media")));

        let album = chat.message(1).unwrap().media_album().unwrap();
        let entries: Vec<ViewerEntry> = album
            .messages()
            .iter()
            .filter_map(|message| {
                ViewerItem::from_message(message).map(|item| ViewerEntry {
                    item,
                    message_id: message.id(),
                })
            })
            .collect();
        assert_eq!(entries.len(), 3);

        let viewer: MediaViewer = glib::Object::new();
        let source = gtk::Picture::new();
        viewer.open(&source, &chat, entries, 1);

        let imp = viewer.imp();
        assert!(viewer.is_visible());
        assert!(!imp.closed.get());
        assert_eq!(imp.entries.borrow().len(), 3);
        assert_eq!(imp.active_index.get(), 1);
        let active = imp.pages.borrow()[1].clone();
        assert!(active.is_some(), "the page of the opened photo exists");

        viewer.close();
        assert!(imp.closed.get());
        // Closing twice is harmless.
        viewer.close();

        let animation = imp.fade_animation().clone();
        drop(active);
        assert_freed(viewer, "the media viewer");
        assert_freed(animation, "the fade animation of the media viewer");

        drop(history);
    });

    eprintln!("media viewer: the opened photo of an album is the one on screen");

    isolated(|| {
        let session = session();
        let chat = add_chat(&session, ME);
        let entries: Vec<ViewerEntry> = (1..=4)
            .map(|id| ViewerEntry {
                item: ViewerItem::Photo {
                    file: downloaded_photo_file(820 + id),
                    smaller: vec![],
                    placeholder: None,
                },
                message_id: id.into(),
            })
            .collect();
        let viewer: MediaViewer = glib::Object::new();
        viewer.set_visible(false);
        let window = gtk::Window::builder()
            .default_width(400)
            .default_height(300)
            .child(&viewer)
            .build();
        window.present();

        let mut wrong = vec![];
        for round in 0..24usize {
            let index = [3, 0, 2, 1][round % 4];
            // Right after a frame everything idle runs before the viewer is
            // laid out, otherwise the layout comes first.
            if round % 3 != 0 {
                run_until_frame(&window);
            }
            viewer.open(&gtk::Picture::new(), &chat, entries.clone(), index);
            run_for(std::time::Duration::from_millis(120));
            let shown = viewer.shown_message_id();
            let active = viewer.imp().active_index.get();
            if shown != Some(index as i64 + 1) || active != index {
                wrong.push((round, index + 1, shown, active + 1));
            }
            viewer.close();
            run_for(std::time::Duration::from_millis(if round % 2 == 0 {
                20
            } else {
                400
            }));
        }
        assert!(
            wrong.is_empty(),
            "other photos than the opened ones (round, opened, shown, active): {wrong:?}"
        );
        window.destroy();
    });

    eprintln!("media viewer: paging to older media and navigation");

    isolated(|| {
        let session = session();
        let chat = add_chat(&session, ME);
        let _history = model::ChatHistoryModel::new(&chat);
        for id in 10..=11 {
            new_message(&session, message(ME, id, DAY, 0, photo("")));
        }
        let entry = |id| {
            let message = chat.message(id).unwrap();
            ViewerEntry {
                item: ViewerItem::from_message(&message).unwrap(),
                message_id: id,
            }
        };
        let ids = |viewer: &MediaViewer| -> Vec<MessageId> {
            viewer
                .imp()
                .entries
                .borrow()
                .iter()
                .map(|e| e.message_id)
                .collect()
        };

        // Opened at photo 10; photo 11 is newer, from the loaded history.
        let viewer: MediaViewer = glib::Object::new();
        let window = gtk::Window::builder()
            .default_width(400)
            .default_height(300)
            .child(&viewer)
            .build();
        window.present();
        viewer.open(&gtk::Picture::new(), &chat, vec![entry(10)], 0);
        let imp = viewer.imp();
        let settle = || {
            run_for(std::time::Duration::from_millis(100));
            assert!(!imp.settle_pending.get(), "the carousel does not settle");
        };
        settle();
        // The search of the fake session failed: there may be older media.
        imp.has_more.set(true);
        viewer.update_navigation(0);
        assert_eq!(ids(&viewer), [10, 11]);
        assert_eq!(viewer.shown_message_id(), Some(10));
        assert_eq!(imp.active_index.get(), 0);
        // There may be older media: the previous button is shown.
        assert!(imp.previous_button.is_visible());
        assert!(imp.next_button.is_visible());

        // A page of older media (newest first, with a non-media message) is
        // prepended in chronological order; the displayed photo stays.
        let older = |id, content| model::Message::new(&chat, message(ME, id, DAY, 0, content));
        viewer.handle_media_page(
            &session,
            model::MediaSearchPage {
                messages: vec![
                    older(9, photo("")),
                    older(8, text("no")),
                    older(7, photo("")),
                ],
                next_from_message_id: 7,
            },
        );
        assert_eq!(ids(&viewer), [7, 9, 10, 11]);
        assert_eq!(imp.active_index.get(), 2);
        assert!(imp.has_more.get());
        assert_eq!(imp.next_older_id.get(), 7);
        settle();
        assert_eq!(viewer.shown_message_id(), Some(10));

        // Messages already shown are not added twice; the end of the media
        // hides the previous button at the oldest photo.
        viewer.handle_media_page(
            &session,
            model::MediaSearchPage {
                messages: vec![older(9, photo(""))],
                next_from_message_id: 0,
            },
        );
        assert_eq!(ids(&viewer), [7, 9, 10, 11]);
        assert!(!imp.has_more.get());

        // The carousel settles on the oldest photo: it is displayed.
        let oldest_page = imp.pages.borrow()[0].clone().expect("a page of photo 7");
        let position = (0..imp.carousel.n_pages())
            .find(|&i| imp.carousel.nth_page(i) == *oldest_page.upcast_ref::<gtk::Widget>())
            .unwrap();
        viewer.handle_page_changed(position);
        assert_eq!(imp.active_index.get(), 0);
        assert_eq!(imp.active_page.upgrade().as_ref(), Some(&oldest_page));
        assert!(!imp.previous_button.is_visible());
        assert!(imp.next_button.is_visible());
        settle();
        assert_eq!(viewer.shown_message_id(), Some(7));
        // Nothing before the oldest photo: navigating back stays.
        viewer.navigate(-1);
        assert_eq!(imp.active_index.get(), 0);

        // A swipe hides the navigation buttons, and they stay hidden as
        // the user swipes on.
        viewer.hide_buttons_for_swipe();
        assert!(!imp.next_button.is_visible());
        viewer.update_navigation(1);
        assert!(!imp.previous_button.is_visible());
        assert!(!imp.next_button.is_visible());
        viewer.update_navigation(0);
        // Moving the mouse shows them again, but not the first motion,
        // which only tells where the pointer rests.
        viewer.handle_pointer_motion(100.0, 100.0);
        assert!(!imp.next_button.is_visible());
        viewer.handle_pointer_motion(105.0, 100.0);
        assert!(!imp.next_button.is_visible());
        viewer.handle_pointer_motion(100.0 + POINTER_REVEAL_DISTANCE, 100.0);
        assert!(!imp.previous_button.is_visible());
        assert!(imp.next_button.is_visible());

        // A page change of a carousel that is not laid out yet is not one of
        // the user: the opened photo stays.
        viewer.pin_active_page();
        viewer.handle_page_changed(1);
        assert_eq!(imp.active_index.get(), 0);
        // Navigating before the carousel is laid out goes there too.
        viewer.navigate(1);
        settle();
        assert_eq!(imp.active_index.get(), 1);
        assert_eq!(viewer.shown_message_id(), Some(9));
        viewer.close();
        window.destroy();
    });

    eprintln!("media viewer: zoom buttons and keys");

    isolated(|| {
        let session = session();
        let chat = add_chat(&session, ME);
        let entry = ViewerEntry {
            item: ViewerItem::Photo {
                file: downloaded_photo_file(810),
                smaller: vec![],
                placeholder: None,
            },
            message_id: 1,
        };
        let viewer: MediaViewer = glib::Object::new();
        viewer.open(&gtk::Picture::new(), &chat, vec![entry], 0);
        let imp = viewer.imp();
        let page = imp.active_page.upgrade().expect("a displayed page");

        // A downloaded photo shows the zoom buttons.
        assert!(imp.zoom_box.is_visible());
        assert!(imp.carousel.is_interactive());
        // Unzoomed, the scrolled window of the page lets the swipes through
        // to the carousel.
        assert!(!page.scrolls_photo());

        // Zoomed in, the carousel does not swipe, so dragging scrolls.
        viewer
            .activate_action("media-viewer.zoom-in", None)
            .unwrap();
        assert_eq!(page.zoom(), ZOOM_STEP);
        assert!(!imp.carousel.is_interactive());
        assert!(page.scrolls_photo());
        // Zoomed in, a swipe scrolls the photo: the buttons stay.
        viewer.hide_buttons_for_swipe();
        assert!(!imp.buttons_hidden_by_swipe.get());
        viewer
            .activate_action("media-viewer.zoom-out", None)
            .unwrap();
        assert_eq!(page.zoom(), 1.0);
        viewer
            .activate_action("media-viewer.zoom-in", None)
            .unwrap();
        viewer
            .activate_action("media-viewer.zoom-in", None)
            .unwrap();
        assert_eq!(page.zoom(), ZOOM_STEP * ZOOM_STEP);

        viewer
            .activate_action("media-viewer.zoom-reset", None)
            .unwrap();
        assert_eq!(page.zoom(), 1.0);
        assert!(imp.carousel.is_interactive());
        assert!(!page.scrolls_photo());
        viewer.close();
    });

    eprintln!("media viewer: save the displayed item");

    isolated(|| {
        let session = session();
        let chat = add_chat(&session, ME);
        let entries = vec![
            ViewerEntry {
                item: ViewerItem::Photo {
                    file: downloaded_photo_file(137),
                    smaller: vec![],
                    placeholder: None,
                },
                message_id: 1,
            },
            ViewerEntry {
                item: ViewerItem::Video {
                    file: file(138),
                    placeholder: None,
                    is_animation: true,
                },
                message_id: 2,
            },
        ];
        let viewer: MediaViewer = glib::Object::new();
        let window = gtk::Window::new();
        window.set_child(Some(&viewer));
        window.present();
        viewer.open(&gtk::Picture::new(), &chat, entries, 0);
        let imp = viewer.imp();

        // The message is not loaded: the name comes from the kind.
        assert!(imp.save_button.is_visible());
        assert_eq!(
            imp.active_entry_savable_file(),
            Some(save_media::SavableFile {
                file_id: 137,
                name: "photo_1.jpg".to_owned(),
            })
        );
        // Copy and Save are for every item.
        let photos: Vec<_> = imp
            .entries
            .borrow()
            .iter()
            .map(|entry| entry.item.is_photo())
            .collect();
        assert_eq!(photos, [true, false], "a photo is also copied as an image");
        // A right click shows the menu with Copy and Save.
        viewer.show_context_menu(&*imp.carousel, 10.0, 10.0);
        assert!(imp.context_menu.get().unwrap().is_visible());
        imp.context_menu.get().unwrap().popdown();

        // What is saved follows the displayed item.
        imp.active_index.set(1);
        assert_eq!(
            imp.active_entry_savable_file().map(|file| file.name),
            Some("animation_2.mp4".to_owned())
        );
        viewer.close();
        window.destroy();
    });
}
