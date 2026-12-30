//! The bubble of a poll or a quiz, as in the official clients: the question,
//! the kind of the poll and its options. Before voting, the options are radio
//! buttons (a vote is sent on a click) or, for multiple answers, check buttons
//! and a Vote button. Once the user voted or the poll is closed, every option
//! shows its percentage and a bar relative to the most chosen option, the
//! chosen options a check mark, and the options of a quiz whether they are
//! correct.

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::OnceLock;

use gettextrs::gettext;
use glib::clone;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::CompositeTemplate;

use crate::i18n::ngettext_f;
use crate::model;
use crate::ui;
use crate::ui::MessageBaseExt;
use crate::utils;

mod imp {
    use super::*;

    #[derive(Debug, Default, CompositeTemplate)]
    #[template(resource = "/app/drey/paper-plane/ui/session/content/message_row/poll.ui")]
    pub(crate) struct MessagePoll {
        pub(super) message: glib::WeakRef<model::Message>,
        pub(super) handler_id: RefCell<Option<glib::SignalHandlerId>>,
        /// The options checked for a vote in a poll with multiple answers.
        pub(super) selection: RefCell<BTreeSet<i32>>,
        /// Whether the user just answered a quiz here, so that its
        /// explanation is shown if the answer is wrong.
        pub(super) quiz_answered: Cell<bool>,
        #[template_child]
        pub(super) message_bubble: TemplateChild<ui::MessageBubble>,
        #[template_child]
        pub(super) question_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) kind_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) explanation_button: TemplateChild<gtk::MenuButton>,
        #[template_child]
        pub(super) explanation_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) description_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub(super) options_box: TemplateChild<gtk::Box>,
        #[template_child]
        pub(super) vote_button: TemplateChild<gtk::Button>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for MessagePoll {
        const NAME: &'static str = "PaplMessagePoll";
        type Type = super::MessagePoll;
        type ParentType = ui::MessageBase;

        fn class_init(klass: &mut Self::Class) {
            Self::bind_template(klass);
            Self::bind_template_callbacks(klass);

            klass.set_css_name("messagepoll");
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for MessagePoll {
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

        fn dispose(&self) {
            if let (Some(message), Some(handler_id)) =
                (self.message.upgrade(), self.handler_id.take())
            {
                message.disconnect(handler_id);
            }
        }
    }

    impl WidgetImpl for MessagePoll {}
    impl ui::MessageBaseImpl for MessagePoll {}

    #[gtk::template_callbacks]
    impl MessagePoll {
        #[template_callback]
        fn on_vote_button_clicked(&self) {
            let option_ids = self.selection.borrow().iter().copied().collect::<Vec<_>>();
            if !option_ids.is_empty() {
                self.obj().vote(option_ids);
            }
        }
    }
}

glib::wrapper! {
    pub(crate) struct MessagePoll(ObjectSubclass<imp::MessagePoll>)
        @extends gtk::Widget, ui::MessageBase,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl MessageBaseExt for MessagePoll {
    type Message = model::Message;

    fn set_message(&self, message: &Self::Message) {
        let imp = self.imp();

        let old_message = imp.message.upgrade();
        if old_message.as_ref() == Some(message) {
            return;
        }

        if let Some(old_message) = old_message {
            if let Some(handler_id) = imp.handler_id.take() {
                old_message.disconnect(handler_id);
            }
        }
        imp.selection.borrow_mut().clear();
        imp.quiz_answered.set(false);

        imp.message_bubble.update_from_message(message, false);
        imp.message_bubble.add_message_label_class("caption");
        imp.message_bubble.add_message_label_class("dim-label");

        let handler_id = message.connect_content_notify(clone!(
            #[weak(rename_to = obj)]
            self,
            move |message| obj.update(message)
        ));
        imp.handler_id.replace(Some(handler_id));

        imp.message.set(Some(message));
        self.update(message);
        self.notify("message");
    }
}

impl MessagePoll {
    fn update(&self, message: &model::Message) {
        let tdlib::enums::MessageContent::MessagePoll(data) = message.content().0 else {
            return;
        };
        let imp = self.imp();
        let poll = &data.poll;

        imp.question_label
            .set_label(&utils::parse_formatted_text(poll.question.clone()));
        imp.kind_label.set_label(&kind_text(poll));

        let description = utils::parse_formatted_text(data.description.clone());
        imp.description_label
            .set_visible(!data.description.text.is_empty());
        imp.description_label.set_label(&description);

        let explanation = quiz_explanation(poll);
        imp.explanation_button
            .set_visible(!explanation.text.is_empty());
        imp.explanation_label
            .set_label(&utils::parse_formatted_text(explanation));

        if imp.quiz_answered.get() && has_answered(poll) {
            imp.quiz_answered.set(false);
            if answered_quiz_wrong(poll) && !quiz_explanation(poll).text.is_empty() {
                self.show_explanation();
            }
        }

        self.update_options(poll);
        imp.message_bubble
            .set_label(utils::escape(&footer_text(poll)));
    }

    fn update_options(&self, poll: &tdlib::types::Poll) {
        let imp = self.imp();

        while let Some(child) = imp.options_box.first_child() {
            imp.options_box.remove(&child);
        }

        let results = shows_results(poll);
        let votable = can_vote(poll);
        let multiple = poll.allows_multiple_answers;
        let sending = poll.options.iter().any(|option| option.is_being_chosen);
        let max_votes = poll
            .options
            .iter()
            .map(|option| option.voter_count)
            .max()
            .unwrap_or(0);
        let correct = correct_option_ids(poll);

        // Selected options that are gone (the poll changed) are forgotten.
        imp.selection
            .borrow_mut()
            .retain(|id| (*id as usize) < poll.options.len());

        let mut group: Option<gtk::CheckButton> = None;
        for id in option_order(poll) {
            let option = &poll.options[id as usize];
            let text = utils::parse_formatted_text(option.text.clone());

            let row = if results {
                result_row(
                    &text,
                    option,
                    fill_fraction(option.voter_count, max_votes),
                    correct.as_ref().map(|correct| correct.contains(&id)),
                )
            } else {
                // The text is beside the button, not in it: a check button
                // does not measure the height of a wrapped label for its
                // width.
                let button = gtk::CheckButton::builder()
                    .valign(gtk::Align::Start)
                    .build();
                let label = gtk::Label::builder()
                    .label(&text)
                    .use_markup(true)
                    .wrap(true)
                    .wrap_mode(gtk::pango::WrapMode::WordChar)
                    .xalign(0.0)
                    .hexpand(true)
                    .build();
                button.update_relation(&[gtk::accessible::Relation::LabelledBy(&[
                    label.upcast_ref()
                ])]);
                let click = gtk::GestureClick::new();
                click.connect_released(clone!(
                    #[weak]
                    button,
                    move |_, _, _, _| {
                        if button.is_sensitive() {
                            button.set_active(!button.is_active());
                        }
                    }
                ));
                label.add_controller(click);

                if multiple {
                    button.set_active(imp.selection.borrow().contains(&id));
                } else {
                    match &group {
                        Some(group) => button.set_group(Some(group)),
                        None => group = Some(button.clone()),
                    }
                }
                button.set_active(button.is_active() || option.is_being_chosen);
                button.set_sensitive(votable && !sending);

                button.connect_toggled(clone!(
                    #[weak(rename_to = obj)]
                    self,
                    move |button| obj.on_option_toggled(id, button.is_active())
                ));

                let row = gtk::Box::builder()
                    .spacing(6)
                    .css_classes(["poll-option"])
                    .build();
                row.append(&button);
                row.append(&label);
                if option.is_being_chosen {
                    row.append(&gtk::Spinner::builder().spinning(true).build());
                }
                row.upcast()
            };
            imp.options_box.append(&row);
        }

        imp.vote_button
            .set_visible(!results && votable && multiple && !sending);
        imp.vote_button
            .set_sensitive(!imp.selection.borrow().is_empty());
    }

    fn on_option_toggled(&self, id: i32, active: bool) {
        let Some(poll) = self.imp().message.upgrade().and_then(|m| m.poll()) else {
            return;
        };
        if !can_vote(&poll) {
            return;
        }

        if poll.allows_multiple_answers {
            let imp = self.imp();
            let mut selection = imp.selection.borrow_mut();
            if active {
                selection.insert(id);
            } else {
                selection.remove(&id);
            }
            imp.vote_button.set_sensitive(!selection.is_empty());
        } else if active {
            self.vote(vec![id]);
        }
    }

    fn vote(&self, option_ids: Vec<i32>) {
        let Some(message) = self.imp().message.upgrade() else {
            return;
        };
        let is_quiz = matches!(
            message.poll().map(|poll| poll.r#type),
            Some(tdlib::enums::PollType::Quiz(_))
        );
        self.imp().quiz_answered.set(is_quiz);
        self.imp().selection.borrow_mut().clear();

        utils::spawn(clone!(
            #[weak(rename_to = obj)]
            self,
            async move {
                if let Err(e) = message.set_poll_answer(option_ids).await {
                    log::warn!("Error voting in a poll: {e:?}");
                    obj.imp().quiz_answered.set(false);
                    utils::show_toast(&obj, e.message);
                    // The options show again that nothing was chosen.
                    obj.update(&message);
                }
            }
        ));
    }

    fn show_explanation(&self) {
        let Some(poll) = self.imp().message.upgrade().and_then(|m| m.poll()) else {
            return;
        };
        let button = &self.imp().explanation_button;
        if !quiz_explanation(&poll).text.is_empty() && button.is_mapped() {
            button.popup();
        }
    }
}

impl MessagePoll {
    /// What the poll shows, for the automation: the kind, the footer,
    /// whether it shows buttons or results, and every option as
    /// `<text>:<percentage>:<marks>`.
    pub(crate) fn automation_state(&self) -> String {
        let Some(poll) = self.imp().message.upgrade().and_then(|m| m.poll()) else {
            return String::new();
        };
        let mode = if shows_results(&poll) {
            "results"
        } else if can_vote(&poll) {
            "vote"
        } else {
            "locked"
        };
        let correct = correct_option_ids(&poll);
        let options = option_order(&poll)
            .into_iter()
            .map(|id| {
                let option = &poll.options[id as usize];
                let mut marks = String::new();
                if option.is_chosen {
                    marks.push('c');
                }
                if correct
                    .as_ref()
                    .is_some_and(|correct| correct.contains(&id))
                {
                    marks.push('r');
                }
                format!("{}:{}:{marks}", option.text.text, option.vote_percentage)
            })
            .collect::<Vec<_>>()
            .join(";");
        format!(
            "{}\t{}\t{mode}\t{options}",
            kind_text(&poll),
            footer_text(&poll)
        )
    }

    /// Clicks the option shown at `position`, as the user does.
    pub(crate) fn click_option(&self, position: usize) {
        let buttons =
            std::iter::successors(self.imp().options_box.first_child(), |w| w.next_sibling())
                .filter_map(|row| row.first_child().and_downcast::<gtk::CheckButton>())
                .collect::<Vec<_>>();
        match buttons.get(position) {
            Some(button) if button.is_sensitive() => {
                button.set_active(!button.is_active());
            }
            _ => log::warn!("The poll has no option to click at {position}"),
        }
    }

    /// Clicks the Vote button of a poll with multiple answers.
    pub(crate) fn click_vote(&self) {
        let button = &self.imp().vote_button;
        if button.is_visible() && button.is_sensitive() {
            button.emit_clicked();
        } else {
            log::warn!("The Vote button of the poll cannot be clicked");
        }
    }
}

/// The row of an option with the results: its percentage, its text, a bar and
/// whether it was chosen or is the correct answer of a quiz.
fn result_row(
    text: &str,
    option: &tdlib::types::PollOption,
    fraction: f64,
    is_correct: Option<bool>,
) -> gtk::Widget {
    // Boxes rather than a grid: a grid measures its height for the minimum
    // widths of its columns, more than a wrapped label needs at any width.
    let row = gtk::Box::builder()
        .spacing(9)
        .css_classes(["poll-result"])
        .build();
    if option.is_chosen {
        row.add_css_class("chosen");
    }

    let percentage = gtk::Label::builder()
        .label(format!("{}%", option.vote_percentage))
        .css_classes(["poll-percentage", "numeric"])
        .xalign(1.0)
        .yalign(0.0)
        .width_chars(4)
        .valign(gtk::Align::Start)
        .build();
    row.append(&percentage);

    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(3)
        .hexpand(true)
        .build();
    let label = gtk::Label::builder()
        .label(text)
        .use_markup(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.0)
        .build();
    column.append(&label);

    let bar = gtk::ProgressBar::builder()
        .fraction(fraction)
        .css_classes(["poll-bar"])
        .build();
    if is_correct == Some(true) {
        bar.add_css_class("correct");
    } else if is_correct == Some(false) && option.is_chosen {
        bar.add_css_class("wrong");
    }
    column.append(&bar);
    row.append(&column);

    let mark = match (is_correct, option.is_chosen) {
        (Some(true), _) => Some((
            "object-select-symbolic",
            "correct",
            gettext("Correct answer"),
        )),
        (Some(false), true) => Some(("window-close-symbolic", "wrong", gettext("Wrong answer"))),
        (None, true) => Some(("object-select-symbolic", "chosen", gettext("Your vote"))),
        _ => None,
    };
    if let Some((icon_name, class, tooltip)) = mark {
        let image = gtk::Image::builder()
            .icon_name(icon_name)
            .css_classes(["poll-mark", class])
            .tooltip_text(tooltip)
            .valign(gtk::Align::Center)
            .build();
        row.append(&image);
    }

    row.update_property(&[gtk::accessible::Property::Label(&format!(
        "{}, {}%",
        option.text.text, option.vote_percentage
    ))]);

    row.upcast()
}

/// The kind of the poll shown under its question, as the official clients.
pub(crate) fn kind_text(poll: &tdlib::types::Poll) -> String {
    let is_quiz = matches!(poll.r#type, tdlib::enums::PollType::Quiz(_));
    if poll.is_closed {
        gettext("Final Results")
    } else {
        match (is_quiz, poll.is_anonymous) {
            (true, true) => gettext("Anonymous Quiz"),
            (true, false) => gettext("Quiz"),
            (false, true) => gettext("Anonymous Poll"),
            (false, false) => gettext("Public Poll"),
        }
    }
}

/// The number of voters under the options, as the official clients.
pub(crate) fn footer_text(poll: &tdlib::types::Poll) -> String {
    let count = poll.total_voter_count;
    let is_quiz = matches!(poll.r#type, tdlib::enums::PollType::Quiz(_));
    match (count, is_quiz) {
        (0, true) => gettext("No answers"),
        (0, false) => gettext("No votes"),
        (count, true) => ngettext_f(
            "{num} answer",
            "{num} answers",
            count as u32,
            &[("num", &count.to_string())],
        ),
        (count, false) => ngettext_f(
            "{num} vote",
            "{num} votes",
            count as u32,
            &[("num", &count.to_string())],
        ),
    }
}

/// Whether the user chose an option of the poll.
pub(crate) fn has_answered(poll: &tdlib::types::Poll) -> bool {
    poll.options.iter().any(|option| option.is_chosen)
}

/// Whether the options show their results instead of buttons to vote: once
/// the user voted or the poll is closed, if the results can be seen at all.
pub(crate) fn shows_results(poll: &tdlib::types::Poll) -> bool {
    poll.can_see_results && (poll.is_closed || has_answered(poll))
}

/// Whether the user can vote in the poll now.
pub(crate) fn can_vote(poll: &tdlib::types::Poll) -> bool {
    !poll.is_closed && poll.vote_restriction_reason.is_none() && !has_answered(poll)
}

/// Whether the vote of the user can be retracted, as "Retract Vote" does.
pub(crate) fn can_retract_vote(poll: &tdlib::types::Poll) -> bool {
    !poll.is_closed
        && poll.allows_revoting
        && !matches!(poll.r#type, tdlib::enums::PollType::Quiz(_))
        && has_answered(poll)
}

/// The 0-based ids of the options in the order they are shown.
pub(crate) fn option_order(poll: &tdlib::types::Poll) -> Vec<i32> {
    let count = poll.options.len() as i32;
    let order = poll
        .option_order
        .iter()
        .copied()
        .filter(|id| (0..count).contains(id))
        .collect::<Vec<_>>();
    if order.len() == poll.options.len() {
        order
    } else {
        (0..count).collect()
    }
}

/// The length of the bar of an option: its votes relative to the most
/// chosen option, as the official clients draw it.
pub(crate) fn fill_fraction(votes: i32, max_votes: i32) -> f64 {
    if max_votes <= 0 {
        0.0
    } else {
        (f64::from(votes) / f64::from(max_votes)).clamp(0.0, 1.0)
    }
}

/// The correct options of a quiz, once TDLib tells them (after answering or
/// when the quiz is closed).
fn correct_option_ids(poll: &tdlib::types::Poll) -> Option<BTreeSet<i32>> {
    match &poll.r#type {
        tdlib::enums::PollType::Quiz(quiz) if !quiz.correct_option_ids.is_empty() => {
            Some(quiz.correct_option_ids.iter().copied().collect())
        }
        _ => None,
    }
}

/// Whether the user answered the quiz with a wrong option.
pub(crate) fn answered_quiz_wrong(poll: &tdlib::types::Poll) -> bool {
    let Some(correct) = correct_option_ids(poll) else {
        return false;
    };
    poll.options
        .iter()
        .enumerate()
        .any(|(id, option)| option.is_chosen && !correct.contains(&(id as i32)))
}

fn quiz_explanation(poll: &tdlib::types::Poll) -> tdlib::types::FormattedText {
    match &poll.r#type {
        tdlib::enums::PollType::Quiz(quiz) => quiz.explanation.clone(),
        _ => Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(text: &str, voter_count: i32, is_chosen: bool) -> tdlib::types::PollOption {
        tdlib::types::PollOption {
            text: tdlib::types::FormattedText {
                text: text.to_owned(),
                ..Default::default()
            },
            voter_count,
            is_chosen,
            ..Default::default()
        }
    }

    fn poll(options: Vec<tdlib::types::PollOption>) -> tdlib::types::Poll {
        tdlib::types::Poll {
            id: 137,
            question: tdlib::types::FormattedText {
                text: "Lunch?".to_owned(),
                ..Default::default()
            },
            total_voter_count: options.iter().map(|o| o.voter_count).sum(),
            options,
            recent_voter_ids: Vec::new(),
            can_get_voters: false,
            can_see_results: true,
            is_anonymous: true,
            allows_multiple_answers: false,
            allows_revoting: true,
            members_only: false,
            country_codes: Vec::new(),
            option_order: Vec::new(),
            r#type: tdlib::enums::PollType::Regular,
            open_period: 0,
            close_date: 0,
            is_closed: false,
            vote_restriction_reason: None,
        }
    }

    fn quiz(mut poll: tdlib::types::Poll, correct: Vec<i32>) -> tdlib::types::Poll {
        poll.r#type = tdlib::enums::PollType::Quiz(tdlib::types::PollTypeQuiz {
            correct_option_ids: correct,
            explanation: tdlib::types::FormattedText {
                text: "Because".to_owned(),
                ..Default::default()
            },
            explanation_media: None,
        });
        poll
    }

    #[test]
    fn kinds_follow_the_official_clients() {
        let mut p = poll(vec![option("Yes", 0, false)]);
        assert_eq!(kind_text(&p), "Anonymous Poll");
        p.is_anonymous = false;
        assert_eq!(kind_text(&p), "Public Poll");
        let mut q = quiz(p.clone(), vec![]);
        assert_eq!(kind_text(&q), "Quiz");
        q.is_anonymous = true;
        assert_eq!(kind_text(&q), "Anonymous Quiz");
        p.is_closed = true;
        assert_eq!(kind_text(&p), "Final Results");
    }

    #[test]
    fn footers_count_votes_or_answers() {
        assert_eq!(
            footer_text(&poll(vec![option("Yes", 0, false)])),
            "No votes"
        );
        assert_eq!(footer_text(&poll(vec![option("Yes", 1, false)])), "1 vote");
        assert_eq!(
            footer_text(&poll(vec![
                option("Yes", 100, false),
                option("No", 37, false)
            ])),
            "137 votes"
        );
        assert_eq!(
            footer_text(&quiz(poll(vec![option("A", 0, false)]), vec![])),
            "No answers"
        );
        assert_eq!(
            footer_text(&quiz(poll(vec![option("A", 137, false)]), vec![])),
            "137 answers"
        );
    }

    #[test]
    fn results_show_after_a_vote_or_when_closed() {
        let open = poll(vec![option("Yes", 3, false), option("No", 1, false)]);
        assert!(!shows_results(&open));
        assert!(can_vote(&open));
        assert!(!can_retract_vote(&open));

        let voted = poll(vec![option("Yes", 3, true), option("No", 1, false)]);
        assert!(shows_results(&voted));
        assert!(!can_vote(&voted));
        assert!(can_retract_vote(&voted));

        let mut closed = open.clone();
        closed.is_closed = true;
        assert!(shows_results(&closed));
        assert!(!can_vote(&closed));

        let mut hidden = voted.clone();
        hidden.can_see_results = false;
        assert!(!shows_results(&hidden));

        let mut restricted = open;
        restricted.vote_restriction_reason =
            Some(tdlib::enums::PollVoteRestrictionReason::Scheduled);
        assert!(!can_vote(&restricted));
    }

    #[test]
    fn quiz_answers_cannot_be_retracted() {
        let q = quiz(
            poll(vec![option("A", 1, true), option("B", 0, false)]),
            vec![1],
        );
        assert!(!can_retract_vote(&q));
        assert!(answered_quiz_wrong(&q));
        let right = quiz(
            poll(vec![option("A", 0, false), option("B", 1, true)]),
            vec![1],
        );
        assert!(!answered_quiz_wrong(&right));
    }

    #[test]
    fn bars_are_relative_to_the_most_chosen_option() {
        assert_eq!(fill_fraction(0, 0), 0.0);
        assert_eq!(fill_fraction(137, 137), 1.0);
        assert_eq!(fill_fraction(1, 4), 0.25);
    }

    #[test]
    fn options_follow_the_order_of_tdlib() {
        let mut p = poll(vec![
            option("A", 0, false),
            option("B", 0, false),
            option("C", 0, false),
        ]);
        assert_eq!(option_order(&p), vec![0, 1, 2]);
        p.option_order = vec![2, 0, 1];
        assert_eq!(option_order(&p), vec![2, 0, 1]);
        // An order that does not cover every option is ignored.
        p.option_order = vec![2, 7];
        assert_eq!(option_order(&p), vec![0, 1, 2]);
    }
}
