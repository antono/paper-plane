use std::cell::RefCell;
use std::sync::OnceLock;

use glib::clone;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::CompositeTemplate;

use crate::model;
use crate::ui;
use crate::ui::GiftInfo;
use crate::ui::MessageBaseExt;

/// The edge of the picture of the gift.
const PICTURE_SIZE: i32 = 176;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/content/message_row/gift.ui")]
    pub(crate) struct MessageGift {
        pub(super) message: glib::WeakRef<model::Message>,
        pub(super) handler_id: RefCell<Option<glib::SignalHandlerId>>,
        #[template_child]
        pub(super) message_bubble: TemplateChild<ui::MessageBubble>,
        #[template_child]
        pub(super) picture: TemplateChild<ui::GiftPicture>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MessageGift {
        const NAME: &'static str = "PaplMessageGift";
        type Type = super::MessageGift;
        type ParentType = ui::MessageBase;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
            klass.bind_template_callbacks();
            klass.set_css_name("messagegift");

            klass.install_action("message-row.open", None, |obj, _, _| obj.open());
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for MessageGift {
        fn properties() -> &'static [glib::ParamSpec] {
            static PROPERTIES: OnceLock<Vec<glib::ParamSpec>> = OnceLock::new();
            PROPERTIES.get_or_init(|| {
                vec![glib::ParamSpecObject::builder::<model::Message>("message")
                    .explicit_notify()
                    .build()]
            })
        }

        fn set_property(&self, _id: usize, value: &glib::Value, pspec: &glib::ParamSpec) {
            match pspec.name() {
                "message" => self.obj().set_message(value.get().unwrap()),
                _ => unimplemented!(),
            }
        }

        fn property(&self, _id: usize, pspec: &glib::ParamSpec) -> glib::Value {
            match pspec.name() {
                "message" => self.message.upgrade().to_value(),
                _ => unimplemented!(),
            }
        }
    }

    impl WidgetImpl for MessageGift {}
    impl ui::MessageBaseImpl for MessageGift {}

    #[gtk::template_callbacks]
    impl MessageGift {
        #[template_callback]
        fn on_picture_released(&self) {
            self.obj().open();
        }
    }
}

glib::wrapper! {
    /// A gift in the chat history: its picture, name and price, and the text
    /// it was sent with. A click on the picture shows the details.
    pub(crate) struct MessageGift(ObjectSubclass<imp::MessageGift>)
        @extends gtk::Widget, ui::MessageBase,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl MessageBaseExt for MessageGift {
    type Message = model::Message;

    fn set_message(&self, message: &Self::Message) {
        let imp = self.imp();

        let old_message = imp.message.upgrade();
        if old_message.as_ref() == Some(message) {
            return;
        }
        if let (Some(old_message), Some(handler_id)) = (old_message, imp.handler_id.take()) {
            old_message.disconnect(handler_id);
        }

        imp.message_bubble.update_from_message(message, false);

        // E.g. the gift is refunded.
        let handler_id = message.connect_content_notify(clone!(
            #[weak(rename_to = obj)]
            self,
            move |message| obj.update_gift(message)
        ));
        imp.handler_id.replace(Some(handler_id));
        self.update_gift(message);

        imp.message.set(Some(message));
        self.notify("message");
    }
}

impl MessageGift {
    fn update_gift(&self, message: &model::Message) {
        let Some(gift) = GiftInfo::from_message(message) else {
            return;
        };
        let imp = self.imp();
        imp.picture
            .set_gift(&gift, PICTURE_SIZE, &message.chat_().session_());
        imp.message_bubble.set_label(gift.markup());
    }

    /// Shows the details of the gift.
    pub(crate) fn open(&self) {
        let Some(message) = self.imp().message.upgrade() else {
            return;
        };
        if let Some(gift) = GiftInfo::from_message(&message) {
            ui::show_gift_details(&gift, &message.chat_().session_(), self);
        }
    }

    /// The markup of the text of the gift, for the end-to-end tests.
    pub(crate) fn automation_state(&self) -> String {
        self.imp().message_bubble.label_text().replace('\n', "|")
    }
}
