//! What became of the messages that the MCP tools send.
//!
//! TDLib answers a request to send with a message that has a temporary id,
//! and tells later with an update whether Telegram took it, and its final id.

use std::cell::RefCell;
use std::time::Duration;
use std::time::Instant;

use futures::future::Either;
use gtk::glib;
use tdlib::types;

/// A sent message, with its final id, or why it was not sent.
struct Outcome {
    old_id: i64,
    chat_id: i64,
    message: types::Message,
    error: Option<String>,
}

thread_local! {
    /// The watches, by the TDLib client of their messages.
    static WATCHES: RefCell<Vec<(i32, async_channel::Sender<Outcome>)>> = RefCell::default();
}

fn tell(client_id: i32, outcome: impl Fn() -> Outcome) {
    WATCHES.with_borrow_mut(|watches| {
        watches.retain(|(id, sender)| {
            if *id == client_id {
                sender.try_send(outcome()).is_ok()
            } else {
                !sender.is_closed()
            }
        });
    });
}

pub(crate) fn message_sent(client_id: i32, update: &types::UpdateMessageSendSucceeded) {
    tell(client_id, || Outcome {
        old_id: update.old_message_id,
        chat_id: update.message.chat_id,
        message: update.message.clone(),
        error: None,
    });
}

pub(crate) fn message_failed(client_id: i32, update: &types::UpdateMessageSendFailed) {
    tell(client_id, || Outcome {
        old_id: update.old_message_id,
        chat_id: update.message.chat_id,
        message: update.message.clone(),
        error: Some(update.error.message.clone()),
    });
}

/// A message after waiting for Telegram to take it.
#[derive(Debug, PartialEq)]
pub(super) enum Sent {
    Done(types::Message),
    Failed(types::Message, String),
    /// Telegram has not told yet; the id is still the temporary one.
    Pending(types::Message),
}

/// Remembers the outcomes from its creation on. It is made before the
/// request to send: the outcome may come before the answer is handled.
pub(super) struct Watch(async_channel::Receiver<Outcome>);

impl Watch {
    pub(super) fn new(client_id: i32) -> Self {
        let (sender, receiver) = async_channel::unbounded();
        WATCHES.with_borrow_mut(|watches| watches.push((client_id, sender)));
        Self(receiver)
    }

    /// Waits for the outcomes of `messages`, for at most `timeout`.
    pub(super) async fn wait(self, messages: Vec<types::Message>, timeout: Duration) -> Vec<Sent> {
        let deadline = Instant::now() + timeout;
        let mut sent: Vec<Sent> = messages
            .into_iter()
            .map(|message| match message.sending_state {
                None => Sent::Done(message),
                Some(_) => Sent::Pending(message),
            })
            .collect();
        while sent.iter().any(|sent| matches!(sent, Sent::Pending(_))) {
            let left = deadline.saturating_duration_since(Instant::now());
            let outcome = futures::future::select(
                Box::pin(self.0.recv()),
                Box::pin(glib::timeout_future(left)),
            )
            .await;
            let Either::Left((Ok(outcome), _)) = outcome else {
                break;
            };
            let pending = sent.iter_mut().find(|sent| {
                matches!(sent, Sent::Pending(message)
                    if message.id == outcome.old_id && message.chat_id == outcome.chat_id)
            });
            if let Some(pending) = pending {
                *pending = match outcome.error {
                    None => Sent::Done(outcome.message),
                    Some(error) => Sent::Failed(outcome.message, error),
                };
            }
        }
        sent
    }
}
