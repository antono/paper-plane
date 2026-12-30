//! Gifts: what the chat history and the profile show of a gift, its picture
//! and the dialog with its details.

use std::cell::Cell;

use adw::prelude::*;
use adw::subclass::prelude::*;
use gettextrs::gettext;
use gtk::gdk;
use gtk::glib;
use gtk::graphene;
use gtk::gsk;
use tdlib::enums::MessageContent;
use tdlib::enums::MessageSender;
use tdlib::enums::SentGift;
use tdlib::enums::UpgradedGiftAttributeRarity;

use crate::i18n::gettext_f;
use crate::i18n::ngettext_f;
use crate::model;
use crate::strings;
use crate::ui;
use crate::utils;

/// The edge of the picture of a gift in the details dialog.
const DIALOG_PICTURE_SIZE: i32 = 160;
/// The edge of the picture of a gift in the profile.
const TILE_PICTURE_SIZE: i32 = 88;

/// The colors behind the picture of a gift, as `0xRRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Backdrop {
    center: i32,
    edge: i32,
}

/// What is shown of a gift, whatever kind it is and wherever it comes from.
#[derive(Clone, Debug)]
pub(crate) struct GiftInfo {
    pub(crate) title: String,
    /// The price of a gift, or the model of a collectible one; may be empty.
    pub(crate) subtitle: String,
    /// What the sender wrote; may be empty.
    pub(crate) text: tdlib::types::FormattedText,
    sticker: Option<tdlib::types::Sticker>,
    backdrop: Option<Backdrop>,
    /// Who gave the gift, `None` if that is not known.
    sender: Option<MessageSender>,
    /// When the gift was received, 0 if that is not known.
    date: i32,
    /// The names and the values of the other details.
    attributes: Vec<(String, String)>,
}

impl GiftInfo {
    /// The gift of a message, or `None` for a message without one.
    pub(crate) fn from_message(message: &model::Message) -> Option<Self> {
        let mut info = Self::from_content(message.content().0)?;
        info.date = message.date();
        Some(info)
    }

    fn from_content(content: MessageContent) -> Option<Self> {
        Some(match content {
            MessageContent::MessageGift(data) => {
                let mut info = Self::regular(data.gift);
                info.text = data.text;
                info.sender = data.sender_id;
                if data.was_refunded {
                    info.set_refunded();
                }
                info
            }
            MessageContent::MessageUpgradedGift(data) => {
                let mut info = Self::upgraded(data.gift);
                info.sender = data.sender_id;
                #[cfg(tdlib_1_8_69)]
                if !data.text.text.is_empty() {
                    info.text = data.text;
                }
                info
            }
            MessageContent::MessageRefundedUpgradedGift(data) => {
                let mut info = Self::regular(data.gift);
                info.sender = Some(data.sender_id);
                info.set_refunded();
                info
            }
            MessageContent::MessageGiftedPremium(data) => Self {
                subtitle: premium_period(data.month_count, data.day_count),
                text: data.text,
                sender: user_sender(data.gifter_user_id),
                ..Self::new(gettext("Telegram Premium"), data.sticker)
            },
            MessageContent::MessagePremiumGiftCode(data) => Self {
                subtitle: premium_period(data.month_count, data.day_count),
                text: data.text,
                sender: data.creator_id,
                ..Self::new(gettext("Telegram Premium Gift Code"), data.sticker)
            },
            MessageContent::MessageGiftedStars(data) => Self {
                sender: user_sender(data.gifter_user_id),
                ..Self::new(stars(data.star_count), data.sticker)
            },
            _ => return None,
        })
    }

    /// A gift of a profile.
    pub(crate) fn from_received(received: tdlib::types::ReceivedGift) -> Self {
        let mut info = match received.gift {
            SentGift::Regular(data) => Self::regular(data.gift),
            SentGift::Upgraded(data) => Self::upgraded(data.gift),
        };
        info.sender = received.sender_id;
        info.date = received.date;
        // A collectible gift may have the text it was given with only in its
        // original details.
        if !received.text.text.is_empty() {
            info.text = received.text;
        }
        if received.was_refunded {
            info.set_refunded();
        }
        info
    }

    fn new(title: String, sticker: Option<tdlib::types::Sticker>) -> Self {
        Self {
            title,
            subtitle: String::new(),
            text: tdlib::types::FormattedText {
                text: String::new(),
                entities: vec![],
            },
            sticker,
            backdrop: None,
            sender: None,
            date: 0,
            attributes: vec![],
        }
    }

    fn regular(gift: tdlib::types::Gift) -> Self {
        let mut attributes = vec![];
        if let Some(limits) = gift.overall_limits {
            attributes.push((
                gettext("Availability"),
                gettext_f(
                    // Translators: how many of the gifts of a limited edition are left
                    "{remaining} of {total} left",
                    &[
                        ("remaining", &limits.remaining_count.to_string()),
                        ("total", &limits.total_count.to_string()),
                    ],
                ),
            ));
        }
        Self {
            subtitle: stars(gift.star_count),
            backdrop: gift.background.map(|background| Backdrop {
                center: background.center_color,
                edge: background.edge_color,
            }),
            attributes,
            ..Self::new(gettext("Gift"), Some(gift.sticker))
        }
    }

    fn upgraded(gift: tdlib::types::UpgradedGift) -> Self {
        let title = strings::upgraded_gift_name(&gift);
        let mut attributes = vec![
            (
                gettext("Model"),
                attribute(&gift.model.name, &gift.model.rarity),
            ),
            (
                gettext("Symbol"),
                attribute(&gift.symbol.name, &gift.symbol.rarity),
            ),
            (
                gettext("Backdrop"),
                attribute(&gift.backdrop.name, &gift.backdrop.rarity),
            ),
        ];
        if gift.max_upgraded_count > 0 {
            attributes.push((
                gettext("Quantity"),
                gettext_f(
                    // Translators: how many of the collectible gifts exist
                    "{count} of {total} issued",
                    &[
                        ("count", &gift.total_upgraded_count.to_string()),
                        ("total", &gift.max_upgraded_count.to_string()),
                    ],
                ),
            ));
        }
        let mut info = Self {
            subtitle: gift.model.name,
            backdrop: Some(Backdrop {
                center: gift.backdrop.colors.center_color,
                edge: gift.backdrop.colors.edge_color,
            }),
            attributes,
            ..Self::new(title, Some(gift.model.sticker))
        };
        if let Some(details) = gift.original_details {
            info.text = details.text;
        }
        info
    }

    fn set_refunded(&mut self) {
        self.subtitle = gettext("Refunded");
    }

    /// The markup below the picture of the gift in the chat history.
    pub(crate) fn markup(&self) -> String {
        let mut markup = format!("<b>{}</b>", glib::markup_escape_text(&self.title));
        if !self.subtitle.is_empty() {
            markup.push('\n');
            markup.push_str(&glib::markup_escape_text(&self.subtitle));
        }
        if !self.text.text.is_empty() {
            markup.push_str("\n\n");
            markup.push_str(&utils::parse_formatted_text(self.text.clone()));
        }
        markup
    }

    /// The rows of the details dialog.
    fn rows(&self, session: &model::ClientStateSession) -> Vec<(String, String)> {
        let mut rows = vec![(
            gettext("From"),
            self.sender
                .as_ref()
                .and_then(|sender| sender_name(session, sender))
                .unwrap_or_else(|| gettext("Unknown")),
        )];
        let date = (self.date > 0)
            .then(|| glib::DateTime::from_unix_local(self.date.into()).ok())
            .flatten()
            .and_then(|date| date.format("%x").ok());
        if let Some(date) = date {
            rows.push((gettext("Date"), date.into()));
        }
        rows.extend(self.attributes.iter().cloned());
        rows
    }
}

fn user_sender(user_id: i64) -> Option<MessageSender> {
    (user_id != 0).then_some(MessageSender::User(tdlib::types::MessageSenderUser {
        user_id,
    }))
}

fn sender_name(session: &model::ClientStateSession, sender: &MessageSender) -> Option<String> {
    match sender {
        MessageSender::User(user) => Some(strings::user_display_name(
            &session.user_or_fetch(user.user_id),
            true,
        )),
        MessageSender::Chat(chat) => session.try_chat(chat.chat_id).map(|chat| chat.title()),
    }
    .filter(|name| !name.is_empty())
}

/// An amount of Telegram Stars.
fn stars(count: i64) -> String {
    ngettext_f(
        "{num} Star",
        "{num} Stars",
        count.clamp(0, u32::MAX.into()) as u32,
        &[("num", &count.to_string())],
    )
}

/// How long a gifted Telegram Premium lasts, empty if that is not known.
fn premium_period(months: i32, days: i32) -> String {
    if months > 0 {
        ngettext_f(
            "{num} month",
            "{num} months",
            months as u32,
            &[("num", &months.to_string())],
        )
    } else if days > 0 {
        ngettext_f(
            "{num} day",
            "{num} days",
            days as u32,
            &[("num", &days.to_string())],
        )
    } else {
        String::new()
    }
}

/// The name of an attribute of a collectible gift and how rare it is.
fn attribute(name: &str, rarity: &UpgradedGiftAttributeRarity) -> String {
    let rarity = match rarity {
        UpgradedGiftAttributeRarity::PerMille(data) => per_mille(data.per_mille),
        UpgradedGiftAttributeRarity::Uncommon => gettext("uncommon"),
        UpgradedGiftAttributeRarity::Rare => gettext("rare"),
        UpgradedGiftAttributeRarity::Epic => gettext("epic"),
        UpgradedGiftAttributeRarity::Legendary => gettext("legendary"),
    };
    format!("{name} · {rarity}")
}

/// `per_mille` in percent. TDLib sends 0 for less than one per mille.
fn per_mille(per_mille: i32) -> String {
    match (per_mille / 10, per_mille % 10) {
        (0, 0) => "<0.1%".to_owned(),
        (percent, 0) => format!("{percent}%"),
        (percent, tenth) => format!("{percent}.{tenth}%"),
    }
}

/// A color of TDLib, `0xRRGGBB`.
fn rgba(color: i32) -> gdk::RGBA {
    let channel = |shift: i32| ((color >> shift) & 0xff) as f32 / 255.0;
    gdk::RGBA::new(channel(16), channel(8), channel(0), 1.0)
}

mod picture_imp {
    use super::*;

    #[derive(Debug, Default)]
    pub(crate) struct GiftPicture {
        pub(super) sticker: ui::Sticker,
        pub(super) backdrop: Cell<Option<Backdrop>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GiftPicture {
        const NAME: &'static str = "PaplGiftPicture";
        type Type = super::GiftPicture;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("giftpicture");
            klass.set_layout_manager_type::<gtk::BinLayout>();
            klass.set_accessible_role(gtk::AccessibleRole::Img);
        }
    }

    impl ObjectImpl for GiftPicture {
        fn constructed(&self) {
            self.parent_constructed();

            let obj = self.obj();
            // The rounded corners of the style clip the backdrop.
            obj.set_overflow(gtk::Overflow::Hidden);
            self.sticker.set_halign(gtk::Align::Center);
            self.sticker.set_valign(gtk::Align::Center);
            self.sticker.set_parent(&*obj);
        }

        fn dispose(&self) {
            self.sticker.unparent();
        }
    }

    impl WidgetImpl for GiftPicture {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            if let Some(backdrop) = self.backdrop.get() {
                let (width, height) = (self.obj().width() as f32, self.obj().height() as f32);
                snapshot.append_radial_gradient(
                    &graphene::Rect::new(0.0, 0.0, width, height),
                    &graphene::Point::new(width / 2.0, height / 2.0),
                    (width / 2.0).max(1.0),
                    (height / 2.0).max(1.0),
                    0.0,
                    1.0,
                    &[
                        gsk::ColorStop::new(0.0, rgba(backdrop.center)),
                        gsk::ColorStop::new(1.0, rgba(backdrop.edge)),
                    ],
                );
            }
            self.parent_snapshot(snapshot);
        }
    }
}

glib::wrapper! {
    /// The sticker of a gift on its backdrop.
    pub(crate) struct GiftPicture(ObjectSubclass<picture_imp::GiftPicture>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl GiftPicture {
    /// Shows the picture of `gift`, `size` pixels high.
    pub(crate) fn set_gift(&self, gift: &GiftInfo, size: i32, session: &model::ClientStateSession) {
        let imp = self.imp();

        self.update_property(&[gtk::accessible::Property::Label(&gift.title)]);
        imp.backdrop.set(gift.backdrop);
        imp.sticker.set_longer_side_size(size * 3 / 4);
        match &gift.sticker {
            Some(sticker) => {
                self.set_size_request(size, size);
                imp.sticker
                    .update_sticker(sticker.clone(), true, None, session.clone());
            }
            // TDLib may not know the sticker of e.g. gifted Stars.
            None => self.set_size_request(-1, -1),
        }
        self.set_visible(gift.sticker.is_some());
        self.queue_draw();
    }

    #[cfg(test)]
    fn backdrop(&self) -> Option<Backdrop> {
        self.imp().backdrop.get()
    }
}

/// The tile of a gift in the profile: the picture, the title and the
/// subtitle.
pub(crate) fn tile(gift: &GiftInfo, session: &model::ClientStateSession) -> gtk::Widget {
    let picture: GiftPicture = glib::Object::new();
    picture.set_gift(gift, TILE_PICTURE_SIZE, session);

    let label = |text: &str, class: &str| {
        gtk::Label::builder()
            .label(text)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(1)
            .hexpand(true)
            .css_classes([class])
            .build()
    };
    let tile = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(3)
        .css_classes(["gift-tile"])
        .build();
    tile.append(&picture);
    tile.append(&label(&gift.title, "caption-heading"));
    tile.append(&label(&gift.subtitle, "caption"));
    tile.upcast()
}

/// Shows the details of `gift` in a dialog over `parent`.
pub(crate) fn show_details(
    gift: &GiftInfo,
    session: &model::ClientStateSession,
    parent: &impl IsA<gtk::Widget>,
) {
    details_dialog(gift, session).present(Some(parent));
}

fn details_dialog(gift: &GiftInfo, session: &model::ClientStateSession) -> adw::Dialog {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_start(18)
        .margin_end(18)
        .margin_bottom(18)
        .build();

    let picture: GiftPicture = glib::Object::new();
    picture.set_halign(gtk::Align::Center);
    picture.set_gift(gift, DIALOG_PICTURE_SIZE, session);
    content.append(&picture);

    let label = |text: &str, classes: &[&str]| {
        gtk::Label::builder()
            .label(text)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .justify(gtk::Justification::Center)
            .css_classes(classes.to_vec())
            .build()
    };
    content.append(&label(&gift.title, &["title-2"]));
    if !gift.subtitle.is_empty() {
        content.append(&label(&gift.subtitle, &["dim-label"]));
    }
    if !gift.text.text.is_empty() {
        let text = label("", &[]);
        text.set_markup(&utils::parse_formatted_text(gift.text.clone()));
        content.append(&text);
    }

    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    for (title, value) in gift.rows(session) {
        list.append(
            &adw::ActionRow::builder()
                // Names are not markup.
                .use_markup(false)
                .title(title)
                .subtitle(value)
                .css_classes(["property"])
                .build(),
        );
    }
    content.append(&list);

    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    view.set_content(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .child(&content)
            .build(),
    ));

    adw::Dialog::builder()
        .title(&gift.title)
        .content_width(360)
        .css_classes(["gift-details"])
        .child(&view)
        .build()
}

/// The gifts of the profile of the end-to-end test.
#[cfg(test)]
fn test_gifts() -> Vec<GiftInfo> {
    let scenario: serde_json::Value =
        serde_json::from_str(include_str!("../../../../tests/e2e/scenarios/gifts.json")).unwrap();
    scenario["gifts"]["1006"]
        .as_array()
        .unwrap()
        .iter()
        .map(|gift| GiftInfo::from_received(serde_json::from_value(gift.clone()).unwrap()))
        .collect()
}

/// The checks of the gifts that need GTK, see `ui::tests`.
#[cfg(test)]
pub(crate) fn gtk_check() {
    use crate::model::test_support::*;

    eprintln!("gifts show their backdrop and details");

    isolated(|| {
        let session = session();
        add_user(&session, ME);
        let gifts = test_gifts();

        let picture: GiftPicture = glib::Object::new();
        picture.set_gift(&gifts[0], 137, &session);
        assert_eq!(
            picture.backdrop(),
            Some(Backdrop {
                center: 0x58a3e0,
                edge: 0x2b5c9e
            })
        );
        assert!(picture.is_visible());

        // The picture is reused for a gift without a backdrop and for one
        // whose sticker is not known.
        picture.set_gift(&gifts[2], 137, &session);
        assert_eq!(picture.backdrop(), None);
        picture.set_gift(&GiftInfo::new("Stars".to_owned(), None), 137, &session);
        assert!(!picture.is_visible());

        // The sender of the third gift is not known.
        assert_eq!(gifts[2].rows(&session)[0].1, "Unknown");
        assert_eq!(details_dialog(&gifts[0], &session).title(), gifts[0].title);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rarity_is_in_percent() {
        assert_eq!(per_mille(0), "<0.1%");
        assert_eq!(per_mille(4), "0.4%");
        assert_eq!(per_mille(15), "1.5%");
        assert_eq!(per_mille(20), "2%");
    }

    #[test]
    fn premium_lasts_months_or_days() {
        assert_eq!(premium_period(3, 90), "3 months");
        assert_eq!(premium_period(0, 7), "7 days");
        assert_eq!(premium_period(0, 0), "");
    }

    #[test]
    fn received_gifts_are_described() {
        let gifts = test_gifts();

        let collectible = &gifts[0];
        assert_eq!(collectible.title, "Desk Calendar #42");
        assert_eq!(collectible.subtitle, "Golden Hour");
        // The text is that of the original details.
        assert_eq!(collectible.text.text, "The first one");
        let attributes: Vec<_> = collectible
            .attributes
            .iter()
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(
            attributes,
            [
                "Golden Hour · 1.5%",
                "Comet · 0.4%",
                "Sapphire · rare",
                "42 of 1370 issued"
            ]
        );

        let regular = &gifts[1];
        assert_eq!(regular.subtitle, "137 Stars");
        assert_eq!(regular.attributes[0].1, "37 of 1370 left");
        assert_eq!(regular.markup(), "<b>Gift</b>\n137 Stars\n\nEnjoy");

        assert_eq!(gifts[3].subtitle, "Refunded");
    }
}
