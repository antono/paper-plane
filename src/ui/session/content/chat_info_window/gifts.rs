//! The gifts in the profile of a user: those the user received and shows
//! there, page by page.

use glib::clone;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

use super::ChatInfoWindow;
use crate::model;
use crate::ui;
use crate::ui::GiftInfo;
use crate::utils;

const PAGE_SIZE: i32 = 30;

/// The gifts loaded so far, and where the next page starts.
#[derive(Debug, Default)]
pub(crate) struct Gifts {
    /// Whose gifts are shown, 0 for a chat that is not with a user.
    user_id: i64,
    /// In the order of the tiles.
    gifts: Vec<GiftInfo>,
    next_offset: String,
    is_loading: bool,
    is_complete: bool,
}

impl Gifts {
    pub(super) fn shown(&self) -> &[GiftInfo] {
        &self.gifts
    }
}

impl ChatInfoWindow {
    /// Prepares the tab of the gifts. Returns whether the chat can have one,
    /// which is that of a user; its first page tells whether it is shown.
    pub(super) fn setup_gifts(&self) -> bool {
        let imp = self.imp();

        let user_id = match self.chat().unwrap().chat_type() {
            model::ChatType::Private(user) => user.id(),
            model::ChatType::Secret(secret) => secret.user_().id(),
            _ => return false,
        };
        imp.gifts.borrow_mut().user_id = user_id;

        imp.gifts_grid.connect_child_activated(clone!(
            #[weak(rename_to = obj)]
            self,
            move |_, child| {
                let gift = usize::try_from(child.index())
                    .ok()
                    .and_then(|index| obj.imp().gifts.borrow().gifts.get(index).cloned());
                if let Some(gift) = gift {
                    ui::show_gift_details(&gift, &obj.chat().unwrap().session_(), &obj);
                }
            }
        ));
        true
    }

    /// Loads the next page of the gifts, if there is one.
    pub(super) fn load_gifts_page(&self) {
        let (user_id, offset) = {
            let mut gifts = self.imp().gifts.borrow_mut();
            if gifts.is_loading || gifts.is_complete {
                return;
            }
            gifts.is_loading = true;
            (gifts.user_id, gifts.next_offset.clone())
        };
        let client_id = self.client_id();

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                let is_first_page = offset.is_empty();
                let result = tdlib::functions::get_received_gifts(
                    tdlib::enums::MessageSender::User(tdlib::types::MessageSenderUser { user_id }),
                    0,
                    false,
                    false,
                    false,
                    false,
                    false,
                    false,
                    false,
                    false,
                    false,
                    offset,
                    PAGE_SIZE,
                    client_id,
                )
                .await;
                obj.handle_gifts_page(is_first_page, result);
            }
        ));
    }

    fn handle_gifts_page(
        &self,
        is_first_page: bool,
        result: Result<tdlib::enums::ReceivedGifts, tdlib::types::Error>,
    ) {
        let imp = self.imp();

        match result {
            Ok(tdlib::enums::ReceivedGifts::ReceivedGifts(page)) => {
                let session = self.chat().unwrap().session_();
                let mut gifts = imp.gifts.borrow_mut();
                gifts.is_loading = false;
                gifts.is_complete = page.next_offset.is_empty();
                gifts.next_offset = page.next_offset;
                for received in page.gifts {
                    let gift = GiftInfo::from_received(received);
                    imp.gifts_grid.append(&ui::gift_tile(&gift, &session));
                    gifts.gifts.push(gift);
                }
            }
            Err(e) => {
                log::warn!("Failed to load the gifts: {e:?}");
                let mut gifts = imp.gifts.borrow_mut();
                gifts.is_loading = false;
                gifts.is_complete = true;
            }
        }

        if is_first_page {
            let has_gifts = !imp.gifts.borrow().gifts.is_empty();
            imp.shared_stack
                .page(&*imp.gifts_grid)
                .set_visible(has_gifts);
            self.first_page_done();
        }

        // Wait for the new content to be allocated before measuring it.
        glib::idle_add_local_once(clone!(
            #[weak(rename_to = obj)]
            self,
            move || obj.fill_viewport_if_needed()
        ));
    }
}
