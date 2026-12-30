//! A scripted stand-in for TDLib's JSON interface (`libtdjson`).
//!
//! Paper Plane talks to TDLib through three C functions: `td_create_client_id`,
//! `td_send` and `td_receive`. This library implements them on top of a
//! scenario (users, chats, messages, injected failures) instead of the
//! Telegram network, so the application can be driven end to end, offline
//! and deterministically.
//!
//! Environment:
//! - `FAKE_TDJSON_SCENARIO`: path of a scenario JSON file (see
//!   `scenario::Scenario`); the built-in two-chat scenario otherwise.
//! - `FAKE_TDJSON_LOG`: a file that gets one JSON line per request the
//!   application sends, for the tests to assert on.
//!
//! Requests the fake does not know are answered with an error, like TDLib
//! does for invalid requests, and logged with `"unsupported": true`.

pub mod scenario;

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::ffi::CStr;
use std::ffi::CString;
use std::io::Write;
use std::os::raw::c_char;
use std::os::raw::c_double;
use std::os::raw::c_int;
use std::sync::Condvar;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use serde::Serialize;
use serde_json::json;
use serde_json::Value;
use tdlib::enums;
use tdlib::types;

use scenario::Scenario;

/// The first id of messages sent through the fake.
const FIRST_SENT_MESSAGE_ID: i64 = 1 << 30;
/// Ids of messages that are still being sent.
const FIRST_PENDING_MESSAGE_ID: i64 = 1 << 40;

#[derive(Default)]
struct ClientState {
    started: bool,
    main_list_loaded: bool,
}

pub struct Engine {
    scenario: Scenario,
    clients: HashMap<i32, ClientState>,
    next_client_id: i32,
    outbox: VecDeque<String>,
    /// Objects sent only once their time has come, in that order, see
    /// `Scenario::upload_ms`.
    held: VecDeque<(Instant, String)>,
    /// The messages of every chat, by id.
    messages: HashMap<i64, BTreeMap<i64, types::Message>>,
    next_sent_id: i64,
    /// The id of the last group or channel the user created.
    next_created_chat_id: i64,
    next_pending_id: i64,
    /// The chats opened since their history was last asked for, see
    /// `Scenario::history_first_page`.
    short_history: std::collections::HashSet<i64>,
    log: Option<std::fs::File>,
    /// The reactions of every message, by chat and message id.
    reactions: HashMap<(i64, i64), Vec<scenario::ReactionSpec>>,
    /// The polls, by chat and message id, with the votes so far.
    polls: HashMap<(i64, i64), scenario::PollSpec>,
    /// Where downloaded files are written.
    files_dir: std::path::PathBuf,
    /// The last read incoming message of every chat, which `viewMessages`
    /// moves forward.
    last_read: HashMap<i64, i64>,
    /// The last read incoming message of the forum topics whose messages
    /// were viewed, by chat and topic id.
    topic_last_read: HashMap<(i64, i32), i64>,
    /// The members of the forums whose members were asked for, by chat id.
    members: HashMap<i64, Vec<types::ChatMember>>,
    /// The supergroups sent to the app, by id, as they are now.
    supergroups: HashMap<i64, types::Supergroup>,
    /// The titles of the basic groups the user created, by chat id.
    basic_group_titles: HashMap<i64, String>,
    /// The number of invite links made so far, which numbers the next one.
    invite_links: u32,
    /// How often the requests of `Scenario::fail` have failed, by `@type`.
    failures: HashMap<String, u32>,
    /// The forum topics that `updateForumTopicInfo` told of, by chat and
    /// topic id.
    announced_topics: std::collections::HashSet<(i64, i32)>,
    /// The drafts of the chats, by chat id.
    drafts: HashMap<i64, types::DraftMessage>,
    /// The files of `Scenario::files` whose download was asked for, by id,
    /// and when it is done.
    downloads: HashMap<i32, (Instant, types::File)>,
}

/// The photo every downloaded file is, but stickers.
const PHOTO: &[u8] = include_bytes!("../data/photo.png");
/// The animation of every animated emoji: a skin colored circle with a
/// `fitz` table, as in the animated emoji of Telegram.
const EMOJI: &[u8] = include_bytes!("../data/emoji.json");
/// The video of every animation (GIF): two seconds of a bouncing ball in
/// VP8, as small as a GIF of Telegram is large.
const ANIMATION: &[u8] = include_bytes!("../data/animation.webm");

impl Engine {
    pub fn new(scenario: Scenario, log: Option<std::fs::File>) -> Self {
        let mut messages = HashMap::new();
        let mut reactions = HashMap::new();
        let mut scenario = scenario;
        for chat in &mut scenario.chats {
            let first = chat.messages.iter().map(|m| m.id).min().unwrap_or(1);
            let oldest_ago = chat.messages.iter().map(|m| m.ago).max().unwrap_or(0);
            let filler = (1..=chat.filler).map(|n| scenario::MessageSpec {
                id: first - chat.filler - 1 + n,
                outgoing: n % 3 == 0,
                text: format!("Message {n}"),
                ago: oldest_ago + 60 * (chat.filler - n + 1) as i32,
                photo: false,
                animation: false,
                animation_thumbnail: Default::default(),
                document: None,
                voice: None,
                topic: None,
                animated_emoji: false,
                reply_to: None,
                reactions: vec![],
                edited: false,
                poll: None,
                content: None,
                pinned: false,
                album: 0,
            });
            let mut all: Vec<_> = filler.collect();
            all.append(&mut chat.messages);
            chat.messages = all;
        }
        let mut polls = HashMap::new();
        for chat in &scenario.chats {
            for m in &chat.messages {
                reactions.insert((chat.with.id, m.id), m.reactions.clone());
                if let Some(poll) = &m.poll {
                    polls.insert((chat.with.id, m.id), poll.clone());
                }
            }
            let mut chat_messages: BTreeMap<i64, types::Message> = chat
                .messages
                .iter()
                .map(|m| {
                    let sender = match (&chat.forum, m.outgoing) {
                        (_, true) => scenario.me.id,
                        (Some(forum), false) => forum.author.id,
                        (None, false) => chat.with.id,
                    };
                    let mut message = scenario::text_message(
                        chat.with.id,
                        m.id,
                        sender,
                        m.outgoing,
                        scenario.now - m.ago,
                        &m.text,
                        None,
                    );
                    // As TDLib: the messages of a chat with auto-delete
                    // disappear that long after they were sent.
                    if chat.auto_delete_time > 0 {
                        message.auto_delete_in = f64::from(chat.auto_delete_time - m.ago);
                    }
                    if m.photo {
                        message.content = scenario::photo_content(
                            scenario::photo_file_id(chat.with.id, m.id),
                            PHOTO.len() as i64,
                            &m.text,
                        );
                    }
                    let file_id = scenario::photo_file_id(chat.with.id, m.id);
                    if let Some(name) = &m.document {
                        message.content = scenario::document_content(file_id, name, &m.text);
                    } else if let Some(duration) = m.voice {
                        message.content = scenario::voice_note_content(file_id, duration, &m.text);
                    } else if m.animation {
                        message.content =
                            scenario::animation_content(file_id, ANIMATION.len() as i64, &m.text);
                        if m.animation_thumbnail == scenario::AnimationThumbnail::Missing {
                            if let enums::MessageContent::MessageAnimation(data) =
                                &mut message.content
                            {
                                data.animation.thumbnail = None;
                            }
                        }
                    } else if let Some(poll) = &m.poll {
                        message.content = scenario::poll_content(&m.text, poll);
                    } else if m.animated_emoji {
                        message.content =
                            scenario::animated_emoji_content(file_id, EMOJI.len() as i64, &m.text);
                    } else if let Some(content) = &m.content {
                        message.content = serde_json::from_value(content.clone())
                            .expect("the content of a message of the scenario");
                    } else if let enums::MessageContent::MessageText(data) = &mut message.content {
                        data.text.entities = scenario::url_entities(&m.text);
                    }
                    message.reply_to = m.reply_to.map(|id| scenario::reply_to(chat.with.id, id));
                    if chat.forum.is_some() {
                        message.topic_id = scenario::message_topic(
                            m.topic.unwrap_or(scenario::GENERAL_TOPIC_ID),
                        );
                    }
                    message.interaction_info = scenario::interaction_info(&m.reactions);
                    message.is_pinned = m.pinned;
                    message.media_album_id = m.album;
                    if m.edited {
                        message.edit_date = message.date + 60;
                    }
                    (m.id, message)
                })
                .collect();
            for id in &chat.mentions {
                if let Some(message) = chat_messages.get_mut(id).filter(|m| !m.is_outgoing) {
                    message.contains_unread_mention = true;
                }
            }
            messages.insert(chat.with.id, chat_messages);
        }

        Self {
            scenario,
            clients: HashMap::new(),
            next_client_id: 1,
            outbox: VecDeque::new(),
            held: VecDeque::new(),
            messages,
            next_sent_id: FIRST_SENT_MESSAGE_ID,
            next_created_chat_id: 5000,
            next_pending_id: FIRST_PENDING_MESSAGE_ID,
            short_history: Default::default(),
            log,
            reactions,
            polls,
            last_read: HashMap::new(),
            topic_last_read: HashMap::new(),
            members: HashMap::new(),
            supergroups: HashMap::new(),
            basic_group_titles: HashMap::new(),
            invite_links: 0,
            failures: HashMap::new(),
            announced_topics: Default::default(),
            drafts: HashMap::new(),
            downloads: HashMap::new(),
            files_dir: std::env::var_os("FAKE_TDJSON_FILES")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::temp_dir().join(format!("fake-tdjson-{}", std::process::id()))
                }),
        }
    }

    fn from_env() -> Self {
        let scenario = match std::env::var("FAKE_TDJSON_SCENARIO") {
            Ok(path) => std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("fake-tdjson: cannot read {path}: {e}")),
            Err(_) => scenario::DEFAULT_SCENARIO.to_owned(),
        };
        let scenario: Scenario =
            serde_json::from_str(&scenario).expect("fake-tdjson: invalid scenario");
        if scenario.hang_at_exit {
            hang_at_exit();
        }
        let log = std::env::var("FAKE_TDJSON_LOG").ok().map(|path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .unwrap_or_else(|e| panic!("fake-tdjson: cannot open {path}: {e}"))
        });
        Self::new(scenario, log)
    }

    pub fn create_client(&mut self) -> i32 {
        let id = self.next_client_id;
        self.next_client_id += 1;
        self.clients.insert(id, ClientState::default());
        id
    }

    /// Takes the next response or update, if there is one.
    pub fn pop(&mut self) -> Option<String> {
        let now = Instant::now();
        if let Some(due) = self.held.iter().position(|(at, _)| *at <= now) {
            return self.held.remove(due).map(|(_, object)| object);
        }
        self.outbox.pop_front()
    }

    /// When the next held object is due, if any.
    pub fn next_held(&self) -> Option<Instant> {
        self.held.iter().map(|(at, _)| *at).min()
    }

    fn download_file(&mut self, client_id: i32, request: &Value, extra: Option<&Value>) {
        let id = request["file_id"].as_i64().unwrap_or_default() as i32;
        if self.is_failing_thumbnail_file(id) {
            self.error(client_id, extra, 400, "FILE_REFERENCE_EXPIRED");
            return;
        }
        if let Some(file) = self.finished_download(id) {
            self.emit(client_id, enums::File::File(file), extra);
            return;
        }
        let content = self.scenario.files.get(&id);
        let content = content.map(|text| scenario::base64_decode(text));
        let delay = match &content {
            Some(_) => Duration::from_millis(self.scenario.download_delay_ms),
            None => Duration::ZERO,
        };
        let (name, data) = if let Some(content) = &content {
            (format!("{id}.png"), content.as_slice())
        } else if self.is_sticker_file(id) {
            (format!("{id}.json"), EMOJI)
        } else if self.is_animation_file(id) {
            (format!("{id}.webm"), ANIMATION)
        } else if self.is_animation_thumbnail_file(id) {
            (format!("{id}.mp4"), ANIMATION)
        } else {
            (format!("{id}.png"), PHOTO)
        };
        let path = self.files_dir.join(name);
        if std::fs::create_dir_all(&self.files_dir)
            .and_then(|_| std::fs::write(&path, data))
            .is_err()
        {
            self.error(client_id, extra, 500, "fake-tdjson cannot write the file");
            return;
        }
        let file = scenario::file(id, path.to_str(), data.len() as i64);
        if delay.is_zero() {
            self.emit(client_id, enums::File::File(file.clone()), extra);
            self.update(client_id, enums::Update::File(types::UpdateFile { file }));
            return;
        }
        // As TDLib: the answer tells that the download has begun (or,
        // when asked to wait, that it is done), its end is an update.
        self.downloads
            .insert(id, (Instant::now() + delay, file.clone()));
        if request["synchronous"].as_bool() == Some(true) {
            self.emit_later(client_id, enums::File::File(file.clone()), extra, delay);
        } else {
            let mut active = scenario::file(id, None, file.size);
            active.local.is_downloading_active = true;
            self.emit(client_id, enums::File::File(active), extra);
        }
        let update = enums::Update::File(types::UpdateFile { file });
        self.update_later(client_id, update, delay);
    }

    fn get_file(&mut self, client_id: i32, request: &Value, extra: Option<&Value>) {
        let id = request["file_id"].as_i64().unwrap_or_default() as i32;
        let file = self.finished_download(id);
        let file = file.unwrap_or_else(|| scenario::file(id, None, 137_000));
        self.emit(client_id, enums::File::File(file), extra);
    }

    /// The file with the given id, if its download is done.
    fn finished_download(&self, id: i32) -> Option<types::File> {
        let (done_at, file) = self.downloads.get(&id)?;
        (*done_at <= Instant::now()).then(|| file.clone())
    }

    /// Answers a request once `delay` has passed, or at once without one.
    fn emit_later(
        &mut self,
        client_id: i32,
        object: impl Serialize,
        extra: Option<&Value>,
        delay: Duration,
    ) {
        if delay.is_zero() {
            return self.emit(client_id, object, extra);
        }
        let mut value = serde_json::to_value(object).expect("serializable TDLib object");
        value["@client_id"] = json!(client_id);
        if let Some(extra) = extra {
            value["@extra"] = extra.clone();
        }
        self.held.push_back((Instant::now() + delay, value.to_string()));
    }

    /// Sends an update once `delay` has passed.
    fn update_later(&mut self, client_id: i32, update: enums::Update, delay: Duration) {
        let mut value = serde_json::to_value(update).expect("serializable TDLib object");
        value["@client_id"] = json!(client_id);
        self.held.push_back((Instant::now() + delay, value.to_string()));
    }

    fn emit(&mut self, client_id: i32, object: impl Serialize, extra: Option<&Value>) {
        let mut value = serde_json::to_value(object).expect("serializable TDLib object");
        value["@client_id"] = json!(client_id);
        if let Some(extra) = extra {
            value["@extra"] = extra.clone();
        }
        self.outbox.push_back(value.to_string());
    }

    fn update(&mut self, client_id: i32, update: enums::Update) {
        self.emit(client_id, update, None);
    }

    fn auth_state(&mut self, client_id: i32, state: enums::AuthorizationState) {
        self.update(
            client_id,
            enums::Update::AuthorizationState(types::UpdateAuthorizationState {
                authorization_state: state,
            }),
        );
    }

    fn log_request(&mut self, client_id: i32, request: &Value, supported: bool) {
        if let Some(log) = &mut self.log {
            let mut line = json!({ "client_id": client_id, "request": request });
            if !supported {
                line["unsupported"] = json!(true);
            }
            let _ = writeln!(log, "{line}");
            let _ = log.flush();
        }
    }

    /// Handles a request of the application.
    pub fn send(&mut self, client_id: i32, request: &str) {
        let request: Value = match serde_json::from_str(request) {
            Ok(request) => request,
            Err(_) => return,
        };
        let type_ = request["@type"].as_str().unwrap_or_default().to_owned();
        let extra = request.get("@extra").cloned();

        // TDLib announces the first state when a client gets its first request.
        let client = self.clients.entry(client_id).or_default();
        if !client.started {
            client.started = true;
            self.auth_state(client_id, enums::AuthorizationState::WaitTdlibParameters);
        }

        if let Some(failure) = self.scenario.fail.get(&type_).cloned() {
            let failed = self.failures.entry(type_.clone()).or_default();
            if failure.times.is_none_or(|times| *failed < times) {
                *failed += 1;
                self.log_request(client_id, &request, true);
                self.error(client_id, extra.as_ref(), failure.code, &failure.message);
                return;
            }
        }

        let supported = self.handle(client_id, &type_, &request, extra.as_ref());
        self.log_request(client_id, &request, supported);
        if !supported {
            self.error(
                client_id,
                extra.as_ref(),
                400,
                &format!("fake-tdjson does not implement {type_}"),
            );
        }
    }

    /// Puts a chat the user created on top of the main chat list, as
    /// TDLib does in an update after its `updateNewChat`.
    fn created_chat_on_top(&mut self, client_id: i32, chat_id: i64) {
        self.update(
            client_id,
            enums::Update::ChatPosition(types::UpdateChatPosition {
                chat_id,
                position: scenario::main_position(i64::MAX / 2 + chat_id.abs()),
            }),
        );
    }

    /// The id of the next group or channel the user creates.
    fn next_created_chat_id(&mut self) -> i64 {
        self.next_created_chat_id += 1;
        self.next_created_chat_id
    }

    fn ok(&mut self, client_id: i32, extra: Option<&Value>) {
        self.emit(client_id, json!({ "@type": "ok" }), extra);
    }

    fn error(&mut self, client_id: i32, extra: Option<&Value>, code: i32, message: &str) {
        self.emit(
            client_id,
            enums::Error::Error(types::Error {
                code,
                message: message.to_owned(),
            }),
            extra,
        );
    }

    /// The emoji of the icon of the topic `topic_id` of any forum.
    fn topic_icon(&self, topic_id: i32) -> Option<&str> {
        self.scenario
            .chats
            .iter()
            .filter_map(|chat| chat.forum.as_ref())
            .flat_map(|forum| &forum.topics)
            .find(|topic| topic.id == topic_id)
            .and_then(|topic| topic.icon.as_deref())
    }

    /// The messages of a forum topic that mention the user and were not seen.
    fn topic_unread_mention_count(&self, chat_id: i64, topic_id: i32) -> i32 {
        let stale = self
            .scenario
            .chats
            .iter()
            .filter(|chat| chat.with.id == chat_id)
            .filter_map(|chat| chat.forum.as_ref())
            .any(|forum| forum.stale_mention_counts);
        if stale {
            return 0;
        }
        let topic = scenario::message_topic(topic_id);
        self.messages.get(&chat_id).map_or(0, |messages| {
            messages
                .values()
                .filter(|m| m.contains_unread_mention && m.topic_id == topic)
                .count()
        }) as i32
    }

    /// The messages of a chat that mention the user and were not seen.
    fn unread_mention_count(&self, chat_id: i64) -> i32 {
        self.messages
            .get(&chat_id)
            .map_or(0, |messages| messages.values().filter(|m| m.contains_unread_mention).count())
            as i32
    }

    /// As TDLib, viewing messages reads the mentions among them and reads
    /// the chat up to the newest of them: `updateMessageMentionRead` and
    /// `updateChatReadInbox`. A forum is read topic by topic, and only when
    /// the messages are viewed in the history of their topic: then the
    /// topic is read with `updateForumTopic` (see [`Self::read_topic`]).
    fn view_messages(&mut self, client_id: i32, chat_id: i64, ids: &[i64], source: &str) {
        let Some(messages) = self.messages.get_mut(&chat_id) else {
            return;
        };
        let mut read_mentions = vec![];
        for id in ids {
            if let Some(message) = messages.get_mut(id).filter(|m| m.contains_unread_mention) {
                message.contains_unread_mention = false;
                read_mentions.push(*id);
            }
        }
        let is_forum = self
            .scenario
            .chats
            .iter()
            .any(|chat| chat.with.id == chat_id && chat.forum.is_some());
        let newest_viewed = ids.iter().copied().max().unwrap_or_default();
        let last_read = self.last_read.get(&chat_id).copied().unwrap_or_default();
        let read_inbox = (!is_forum && newest_viewed > last_read).then(|| {
            let unread_count = messages
                .range(newest_viewed + 1..)
                .filter(|(_, m)| !m.is_outgoing)
                .count() as i32;
            (newest_viewed, unread_count)
        });

        if let Some((last_read_inbox_message_id, unread_count)) = read_inbox {
            self.last_read.insert(chat_id, last_read_inbox_message_id);
            self.update(
                client_id,
                enums::Update::ChatReadInbox(types::UpdateChatReadInbox {
                    chat_id,
                    last_read_inbox_message_id,
                    unread_count,
                }),
            );
            self.send_unread_chat_counts(client_id);
        }
        let unread_mention_count = self.unread_mention_count(chat_id);
        for message_id in read_mentions {
            self.update(
                client_id,
                enums::Update::MessageMentionRead(types::UpdateMessageMentionRead {
                    chat_id,
                    message_id,
                    unread_mention_count,
                }),
            );
        }
        if is_forum && source == "messageSourceForumTopicHistory" {
            self.read_topic(client_id, chat_id, ids);
        }
    }

    /// Reads the forum topic of the messages `ids` up to the newest of them.
    fn read_topic(&mut self, client_id: i32, chat_id: i64, ids: &[i64]) {
        let topic_id = ids.iter().find_map(|id| {
            match self.messages.get(&chat_id)?.get(id)?.topic_id.as_ref()? {
                enums::MessageTopic::Forum(topic) => Some(topic.forum_topic_id),
                _ => None,
            }
        });
        let Some(spec) = topic_id.and_then(|id| self.topic_spec(chat_id, id)) else {
            return;
        };
        let newest_viewed = ids.iter().copied().max().unwrap_or_default();
        if newest_viewed <= self.topic_read_state(chat_id, &spec).0 {
            return;
        }
        self.topic_last_read.insert((chat_id, spec.id), newest_viewed);
        self.update(
            client_id,
            enums::Update::ForumTopic(types::UpdateForumTopic {
                chat_id,
                forum_topic_id: spec.id,
                is_pinned: spec.pinned,
                last_read_inbox_message_id: newest_viewed,
                last_read_outbox_message_id: 0,
                unread_mention_count: self.topic_unread_mention_count(chat_id, spec.id),
                unread_reaction_count: 0,
                unread_poll_vote_count: 0,
                notification_settings: scenario::notification_settings(),
                draft_message: None,
            }),
        );
    }

    /// As TDLib, which replaces a topic with the one the server sends and
    /// tells so with `updateForumTopic`, before it answers the request that
    /// fetched the topic.
    fn send_forum_topic_update(&mut self, client_id: i32, chat_id: i64, topic: &types::ForumTopic) {
        // The name and the icon of a topic are told when TDLib learns them.
        if self.announced_topics.insert((chat_id, topic.info.forum_topic_id)) {
            self.update(
                client_id,
                enums::Update::ForumTopicInfo(types::UpdateForumTopicInfo {
                    info: topic.info.clone(),
                }),
            );
        }
        self.update(
            client_id,
            enums::Update::ForumTopic(types::UpdateForumTopic {
                chat_id,
                forum_topic_id: topic.info.forum_topic_id,
                is_pinned: topic.is_pinned,
                last_read_inbox_message_id: topic.last_read_inbox_message_id,
                last_read_outbox_message_id: topic.last_read_outbox_message_id,
                unread_mention_count: topic.unread_mention_count,
                unread_reaction_count: 0,
                unread_poll_vote_count: 0,
                notification_settings: scenario::notification_settings(),
                draft_message: None,
            }),
        );
    }

    fn topic_spec(&self, chat_id: i64, topic_id: i32) -> Option<scenario::TopicSpec> {
        let chat = self.scenario.chats.iter().find(|c| c.with.id == chat_id)?;
        chat.forum.as_ref()?.topics.iter().find(|t| t.id == topic_id).cloned()
    }

    /// The last read incoming message of a forum topic and the number of
    /// incoming messages after it. Until the topic is read, the `unread`
    /// newest incoming messages of the scenario are unread.
    fn topic_read_state(&self, chat_id: i64, topic: &scenario::TopicSpec) -> (i64, i32) {
        let wanted = scenario::message_topic(topic.id);
        let incoming: Vec<i64> = self.messages.get(&chat_id).map_or(vec![], |messages| {
            messages
                .values()
                .filter(|m| m.topic_id == wanted && !m.is_outgoing)
                .map(|m| m.id)
                .collect()
        });
        let last_read = match self.topic_last_read.get(&(chat_id, topic.id)) {
            Some(id) => *id,
            None => match topic.unread.max(0) as usize {
                0 => incoming.last().copied().unwrap_or_default(),
                n if n >= incoming.len() => 0,
                n => incoming[incoming.len() - n] - 1,
            },
        };
        let unread = incoming.iter().filter(|id| **id > last_read).count() as i32;
        (last_read, unread)
    }

    fn ready(&mut self, client_id: i32) {
        let me = scenario::user(&self.scenario.me);
        self.update(client_id, enums::Update::User(types::UpdateUser { user: me }));
        for contact in self.scenario.contacts.clone() {
            let user = scenario::user(&contact);
            self.update(client_id, enums::Update::User(types::UpdateUser { user }));
        }
        self.auth_state(client_id, enums::AuthorizationState::Ready);
    }

    /// Returns whether the request is supported.
    fn handle(&mut self, client_id: i32, type_: &str, request: &Value, extra: Option<&Value>) -> bool {
        match type_ {
            // Settings and notifications about what the user looks at
            // Viewing reads the messages, as in TDLib, see view_messages.
            "viewMessages" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let ids: Vec<i64> = request["message_ids"]
                    .as_array()
                    .map(|ids| ids.iter().filter_map(Value::as_i64).collect())
                    .unwrap_or_default();
                let source = request["source"]["@type"].as_str().unwrap_or_default().to_owned();
                self.ok(client_id, extra);
                self.view_messages(client_id, chat_id, &ids, &source);
            }
            "openChat" => {
                if self.scenario.history_first_page > 0 {
                    let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                    self.short_history.insert(chat_id);
                }
                self.ok(client_id, extra);
            }
            "setLogVerbosityLevel" | "setOption" | "closeChat"
            | "sendChatAction" | "toggleChatIsMarkedAsUnread"
            | "toggleChatIsPinned" | "setChatNotificationSettings" | "addRecentlyFoundChat"
            | "optimizeStorage" => self.ok(client_id, extra),

            "setTdlibParameters" => {
                // Like TDLib, keep a binlog in the database directory, by
                // which the application finds the session again.
                if let Some(dir) = request["database_directory"].as_str().filter(|d| !d.is_empty()) {
                    let name = if request["use_test_dc"].as_bool() == Some(true) {
                        "td_test.binlog"
                    } else {
                        "td.binlog"
                    };
                    let dir = std::path::Path::new(dir);
                    let _ = std::fs::create_dir_all(dir)
                        .and_then(|_| std::fs::OpenOptions::new().create(true).append(true).open(dir.join(name)));
                }
                self.ok(client_id, extra);
                match self.scenario.auth.as_str() {
                    "ready" => self.ready(client_id),
                    "registration" => self.auth_state(
                        client_id,
                        enums::AuthorizationState::WaitRegistration(
                            types::AuthorizationStateWaitRegistration {
                                terms_of_service: types::TermsOfService {
                                    text: types::FormattedText {
                                        text: "Be nice".to_owned(),
                                        entities: vec![],
                                    },
                                    min_user_age: 0,
                                    show_popup: false,
                                }
                                // An Option with a newer TDLib
                                .into(),
                            },
                        ),
                    ),
                    // A login step Paper Plane does not implement
                    "email" => self.auth_state(
                        client_id,
                        enums::AuthorizationState::WaitEmailAddress(
                            types::AuthorizationStateWaitEmailAddress {
                                allow_apple_id: false,
                                allow_google_id: false,
                            },
                        ),
                    ),
                    _ => self.auth_state(client_id, enums::AuthorizationState::WaitPhoneNumber),
                }
            }
            "setAuthenticationPhoneNumber" => {
                let phone_number = request["phone_number"].as_str().unwrap_or_default().to_owned();
                self.ok(client_id, extra);
                self.auth_state(
                    client_id,
                    enums::AuthorizationState::WaitCode(types::AuthorizationStateWaitCode {
                        code_info: types::AuthenticationCodeInfo {
                            phone_number,
                            r#type: enums::AuthenticationCodeType::Sms(
                                types::AuthenticationCodeTypeSms {
                                    length: self.scenario.code.len() as i32,
                                },
                            ),
                            next_type: None,
                            timeout: 0,
                        },
                    }),
                );
            }
            "checkAuthenticationCode" => {
                if request["code"].as_str() == Some(self.scenario.code.as_str()) {
                    self.ok(client_id, extra);
                    self.ready(client_id);
                } else {
                    self.error(client_id, extra, 400, "PHONE_CODE_INVALID");
                }
            }
            "registerUser" => {
                let first = request["first_name"].as_str().unwrap_or_default();
                let last = request["last_name"].as_str().unwrap_or_default();
                if first.is_empty() {
                    self.error(client_id, extra, 400, "FIRSTNAME_INVALID");
                } else {
                    self.scenario.me.name = format!("{first} {last}").trim().to_owned();
                    self.ok(client_id, extra);
                    self.ready(client_id);
                }
            }
            "searchChats" | "searchChatsOnServer" => {
                let query = request["query"].as_str().unwrap_or_default().to_lowercase();
                self.play_remote_events_after_search(client_id, &query);
                let chat_ids: Vec<i64> = self
                    .scenario
                    .chats
                    .iter()
                    .filter(|c| !query.is_empty() && c.with.name.to_lowercase().contains(&query))
                    .map(|c| c.with.id)
                    .collect();
                self.emit(
                    client_id,
                    enums::Chats::Chats(types::Chats {
                        total_count: chat_ids.len() as i32,
                        chat_ids,
                    }),
                    extra,
                );
            }
            "searchContacts" => {
                let query = request["query"].as_str().unwrap_or_default().to_lowercase();
                let user_ids: Vec<i64> = self
                    .scenario
                    .chats
                    .iter()
                    .map(|c| &c.with)
                    .chain(&self.scenario.contacts)
                    .filter(|p| p.name.to_lowercase().contains(&query))
                    .map(|p| p.id)
                    .collect();
                self.emit(
                    client_id,
                    enums::Users::Users(types::Users {
                        total_count: user_ids.len() as i32,
                        user_ids,
                    }),
                    extra,
                );
            }
            "searchPublicChats" => {
                let query = request["query"].as_str().unwrap_or_default().to_lowercase();
                let found: Vec<scenario::Person> = self
                    .scenario
                    .public
                    .iter()
                    .filter(|p| p.name.to_lowercase().contains(&query))
                    .cloned()
                    .collect();
                // As TDLib does, the updates of the found chats come right
                // before the reply that names them.
                for person in &found {
                    if person.channel {
                        let (supergroup, chat) = scenario::channel(person);
                        self.update(
                            client_id,
                            enums::Update::Supergroup(types::UpdateSupergroup { supergroup }),
                        );
                        self.update(client_id, enums::Update::NewChat(types::UpdateNewChat { chat }));
                        continue;
                    }
                    let user = scenario::user(person);
                    self.update(client_id, enums::Update::User(types::UpdateUser { user }));
                    let chat = scenario::unlisted_chat(person);
                    self.update(client_id, enums::Update::NewChat(types::UpdateNewChat { chat }));
                }
                let chat_ids: Vec<i64> = found
                    .iter()
                    .map(|p| if p.channel { scenario::channel_chat_id(p) } else { p.id })
                    .collect();
                self.emit(
                    client_id,
                    enums::Chats::Chats(types::Chats {
                        total_count: chat_ids.len() as i32,
                        chat_ids,
                    }),
                    extra,
                );
            }
            "getContacts" => {
                let user_ids: Vec<i64> = self
                    .scenario
                    .chats
                    .iter()
                    .filter(|c| c.forum.is_none())
                    .map(|c| c.with.id)
                    .chain(self.scenario.contacts.iter().map(|p| p.id))
                    .collect();
                self.emit(
                    client_id,
                    enums::Users::Users(types::Users {
                        total_count: user_ids.len() as i32,
                        user_ids,
                    }),
                    extra,
                );
            }
            // As TDLib does, the chat comes with its updates before the
            // result.
            "createNewBasicGroupChat" => {
                let title = request["title"].as_str().unwrap_or_default().trim().to_owned();
                if title.is_empty() {
                    self.error(client_id, extra, 400, "CHAT_TITLE_EMPTY");
                    return true;
                }
                let user_ids: Vec<i64> = request["user_ids"]
                    .as_array()
                    .map(|ids| ids.iter().filter_map(|id| id.as_i64()).collect())
                    .unwrap_or_default();
                let (added, failed): (Vec<i64>, Vec<i64>) = user_ids
                    .into_iter()
                    .partition(|id| !self.scenario.uninvitable.contains(id));
                let id = self.next_created_chat_id();
                let (basic_group, chat) =
                    scenario::new_basic_group(id, &title, added.len() as i32 + 1);
                let chat_id = chat.id;
                self.basic_group_titles.insert(chat_id, title.clone());
                self.update(client_id, enums::Update::BasicGroup(types::UpdateBasicGroup { basic_group }));
                self.update(client_id, enums::Update::NewChat(types::UpdateNewChat { chat }));
                self.created_chat_on_top(client_id, chat_id);
                self.emit(
                    client_id,
                    enums::CreatedBasicGroupChat::CreatedBasicGroupChat(types::CreatedBasicGroupChat {
                        chat_id,
                        failed_to_add_members: types::FailedToAddMembers {
                            failed_to_add_members: failed
                                .into_iter()
                                .map(|user_id| types::FailedToAddMember {
                                    user_id,
                                    premium_would_allow_invite: false,
                                    premium_required_to_send_messages: false,
                                })
                                .collect(),
                        },
                    }),
                    extra,
                );
            }
            "createNewSupergroupChat" => {
                let title = request["title"].as_str().unwrap_or_default().trim().to_owned();
                if title.is_empty() {
                    self.error(client_id, extra, 400, "CHAT_TITLE_EMPTY");
                    return true;
                }
                if request["is_channel"].as_bool() != Some(true) {
                    // Only channels are created this way by the app.
                    return false;
                }
                let id = self.next_created_chat_id();
                let (supergroup, chat) = scenario::new_channel(id, &title);
                self.supergroups.insert(id, supergroup.clone());
                self.update(client_id, enums::Update::Supergroup(types::UpdateSupergroup { supergroup }));
                self.update(
                    client_id,
                    enums::Update::NewChat(types::UpdateNewChat { chat: chat.clone() }),
                );
                self.created_chat_on_top(client_id, chat.id);
                self.emit(client_id, enums::Chat::Chat(chat), extra);
            }
            // No advertisements, as in the channels the user created.
            "getChatSponsoredMessages" => self.emit(
                client_id,
                enums::SponsoredMessages::SponsoredMessages(types::SponsoredMessages {
                    messages: vec![],
                    messages_between: 0,
                }),
                extra,
            ),
            // The groups the user created: no description, the user is the
            // only member the app is told about.
            "getBasicGroupFullInfo" => self.emit(
                client_id,
                enums::BasicGroupFullInfo::BasicGroupFullInfo(types::BasicGroupFullInfo {
                    photo: None,
                    description: String::new(),
                    creator_user_id: self.scenario.me.id,
                    members: vec![],
                    can_hide_members: false,
                    can_toggle_aggressive_anti_spam: false,
                    invite_link: None,
                    bot_commands: vec![],
                }),
                extra,
            ),
            "getMe" => {
                let me = scenario::user(&self.scenario.me);
                self.emit(client_id, enums::User::User(me), extra);
            }
            "createPrivateChat" => {
                let user_id = request["user_id"].as_i64().unwrap_or_default();
                match self.scenario.chats.iter().find(|c| c.with.id == user_id).cloned() {
                    // The Saved Messages, which are in no chat list until
                    // something is saved.
                    None if user_id == self.scenario.me.id => {
                        let chat = scenario::unlisted_chat(&self.scenario.me);
                        self.messages.entry(chat.id).or_default();
                        self.update(
                            client_id,
                            enums::Update::NewChat(types::UpdateNewChat { chat: chat.clone() }),
                        );
                        self.emit(client_id, enums::Chat::Chat(chat), extra);
                    }
                    Some(spec) => {
                        let chat = scenario::private_chat(&spec, 0);
                        self.update(
                            client_id,
                            enums::Update::NewChat(types::UpdateNewChat { chat: chat.clone() }),
                        );
                        self.emit(client_id, enums::Chat::Chat(chat), extra);
                    }
                    // A contact, or the author of the messages of a forum,
                    // gets a new private chat.
                    None => match self
                        .scenario
                        .contacts
                        .iter()
                        .chain(self.scenario.chats.iter().filter_map(|c| c.forum.as_ref().map(|f| &f.author)))
                        .find(|p| p.id == user_id)
                    {
                        Some(contact) => {
                            let chat = scenario::unlisted_chat(contact);
                            self.update(
                                client_id,
                                enums::Update::NewChat(types::UpdateNewChat { chat: chat.clone() }),
                            );
                            self.emit(client_id, enums::Chat::Chat(chat), extra);
                        }
                        None => self.error(client_id, extra, 400, "USER_ID_INVALID"),
                    },
                }
            }
            "getUser" => {
                let id = request["user_id"].as_i64().unwrap_or_default();
                let person = std::iter::once(&self.scenario.me)
                    .chain(self.scenario.chats.iter().map(|c| &c.with))
                    .chain(&self.scenario.contacts)
                    .find(|p| p.id == id)
                    .cloned();
                match person {
                    Some(person) => {
                        self.emit(client_id, enums::User::User(scenario::user(&person)), extra)
                    }
                    None => self.error(client_id, extra, 404, "Not Found"),
                }
            }
            "loadChats" => {
                let is_main = request["chat_list"]["@type"] == "chatListMain";
                let client = self.clients.entry(client_id).or_default();
                if !is_main || client.main_list_loaded {
                    self.error(client_id, extra, 404, "Not Found");
                } else {
                    client.main_list_loaded = true;
                    self.send_chats(client_id);
                    self.ok(client_id, extra);
                }
            }
            "getChatHistory" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let from = request["from_message_id"].as_i64().unwrap_or_default();
                let offset = request["offset"].as_i64().unwrap_or_default();
                let mut limit = request["limit"].as_i64().unwrap_or(50).max(0) as usize;
                // TDLib answers with the messages it has in memory, if any:
                // for a chat that was just opened, often only the newest.
                if self.short_history.remove(&chat_id) {
                    limit = limit.min(self.scenario.history_first_page);
                }
                let messages = self.history(chat_id, from, offset, limit);
                let delay = Duration::from_millis(self.scenario.history_delay_ms);
                self.emit_later(
                    client_id,
                    enums::Messages::Messages(types::Messages {
                        total_count: messages.len() as i32,
                        messages: messages.into_iter().map(Some).collect(),
                    }),
                    extra,
                    delay,
                );
            }
            // The newest first, from `from_message_id` (inclusive) on.
            "searchChatMessages" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let from = request["from_message_id"].as_i64().unwrap_or_default();
                let limit = request["limit"].as_i64().unwrap_or(50).max(0) as usize;
                let filter = request["filter"]["@type"].as_str().unwrap_or_default();
                // Like TDLib, a query is looked for in the content (text,
                // captions, file names), here in its JSON.
                let query = request["query"].as_str().unwrap_or_default().to_lowercase();
                // Only the messages of one sender, if given.
                let sender = &request["sender_id"];
                let sender_id = sender["user_id"].as_i64().or(sender["chat_id"].as_i64());
                let topic = request["topic_id"]["forum_topic_id"]
                    .as_i64()
                    .and_then(|id| scenario::message_topic(id as i32));
                let matching: Vec<types::Message> = self
                    .messages
                    .get(&chat_id)
                    .map(|messages| {
                        messages
                            .values()
                            .rev()
                            .filter(|m| from == 0 || m.id <= from)
                            .filter(|m| scenario::matches_search_filter(m, filter))
                            .filter(|m| topic.is_none() || m.topic_id == topic)
                            .filter(|m| {
                                sender_id.is_none_or(|id| match &m.sender_id {
                                    enums::MessageSender::User(u) => u.user_id == id,
                                    enums::MessageSender::Chat(c) => c.chat_id == id,
                                })
                            })
                            .filter(|m| {
                                query.is_empty()
                                    || serde_json::to_string(&m.content)
                                        .unwrap_or_default()
                                        .to_lowercase()
                                        .contains(&query)
                            })
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                let page: Vec<types::Message> = matching.iter().take(limit).cloned().collect();
                let next_from_message_id = if matching.len() > page.len() {
                    page.last().map(|m| m.id - 1).unwrap_or_default()
                } else {
                    0
                };
                self.emit(
                    client_id,
                    enums::FoundChatMessages::FoundChatMessages(types::FoundChatMessages {
                        total_count: matching.len() as i32,
                        messages: page,
                        next_from_message_id,
                    }),
                    extra,
                );
            }
            "getMessage" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let id = request["message_id"].as_i64().unwrap_or_default();
                match self.messages.get(&chat_id).and_then(|m| m.get(&id)).cloned() {
                    Some(message) => self.emit(client_id, enums::Message::Message(message), extra),
                    None => self.error(client_id, extra, 404, "Not Found"),
                }
            }
            "getMessages" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let messages = request["message_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|id| {
                        let id = id.as_i64().unwrap_or_default();
                        self.messages.get(&chat_id).and_then(|m| m.get(&id)).cloned()
                    })
                    .collect::<Vec<_>>();
                self.emit(
                    client_id,
                    enums::Messages::Messages(types::Messages {
                        total_count: messages.len() as i32,
                        messages,
                    }),
                    extra,
                );
            }
            "getMessageProperties" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let id = request["message_id"].as_i64().unwrap_or_default();
                match self.messages.get(&chat_id).and_then(|m| m.get(&id)).cloned() {
                    Some(message) => {
                        let mut properties = scenario::message_properties(
                            &message,
                            &self.scenario.undeletable_for_all,
                            &self.scenario.uneditable,
                        );
                        properties.can_recognize_speech &= !self.scenario.no_speech_recognition;
                        self.emit(
                            client_id,
                            enums::MessageProperties::MessageProperties(properties),
                            extra,
                        )
                    }
                    None => self.error(client_id, extra, 404, "Not Found"),
                }
            }
            // Text without markup stays as it is, both ways.
            "parseMarkdown" | "getMarkdownText" => {
                let text: types::FormattedText = serde_json::from_value(request["text"].clone())
                    .unwrap_or(types::FormattedText {
                        text: String::new(),
                        entities: vec![],
                    });
                self.emit(client_id, enums::FormattedText::FormattedText(text), extra);
            }
            "getCountries" => self.emit(
                client_id,
                enums::Countries::Countries(types::Countries { countries: vec![] }),
                extra,
            ),
            "downloadFile" => self.download_file(client_id, request, extra),
            "getFile" => self.get_file(client_id, request, extra),
            "addMessageReaction" | "removeMessageReaction" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let message_id = request["message_id"].as_i64().unwrap_or_default();
                let emoji = scenario::reaction_key(&request["reaction_type"]);
                let adding = type_ == "addMessageReaction";
                let reactions = self.reactions.entry((chat_id, message_id)).or_default();
                match reactions.iter_mut().find(|r| r.emoji == emoji) {
                    Some(reaction) if reaction.chosen != adding => {
                        reaction.count += if adding { 1 } else { -1 };
                        reaction.chosen = adding;
                    }
                    Some(_) => {}
                    None if adding => reactions.push(scenario::ReactionSpec {
                        emoji,
                        count: 1,
                        chosen: true,
                    }),
                    None => {}
                }
                reactions.retain(|r| r.count > 0);
                let interaction_info = scenario::interaction_info(reactions);
                if let Some(message) =
                    self.messages.get_mut(&chat_id).and_then(|m| m.get_mut(&message_id))
                {
                    message.interaction_info = interaction_info.clone();
                }
                self.ok(client_id, extra);
                self.update(
                    client_id,
                    enums::Update::MessageInteractionInfo(types::UpdateMessageInteractionInfo {
                        chat_id,
                        message_id,
                        interaction_info,
                    }),
                );
            }
            "setPollAnswer" | "stopPoll" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let message_id = request["message_id"].as_i64().unwrap_or_default();
                let Some(poll) = self.polls.get_mut(&(chat_id, message_id)) else {
                    self.error(client_id, extra, 400, "MESSAGE_ID_INVALID");
                    return true;
                };
                if poll.closed {
                    self.error(client_id, extra, 400, "POLL_CLOSED");
                    return true;
                }
                if type_ == "stopPoll" {
                    poll.closed = true;
                } else {
                    poll.chosen = request["option_ids"]
                        .as_array()
                        .map(|ids| ids.iter().filter_map(Value::as_i64).map(|id| id as i32).collect())
                        .unwrap_or_default();
                }
                let poll = poll.clone();
                let Some(message) =
                    self.messages.get_mut(&chat_id).and_then(|m| m.get_mut(&message_id))
                else {
                    self.error(client_id, extra, 400, "MESSAGE_ID_INVALID");
                    return true;
                };
                let question = match &message.content {
                    enums::MessageContent::MessagePoll(data) => data.poll.question.text.clone(),
                    _ => String::new(),
                };
                message.content = scenario::poll_content(&question, &poll);
                let new_content = message.content.clone();
                self.ok(client_id, extra);
                self.update(
                    client_id,
                    enums::Update::MessageContent(types::UpdateMessageContent {
                        chat_id,
                        message_id,
                        new_content,
                    }),
                );
            }
            "getMessageAvailableReactions" => {
                let reactions =
                    enums::AvailableReactions::AvailableReactions(scenario::available_reactions());
                self.emit(client_id, reactions, extra);
            }
            "sendMessage" => self.send_message(client_id, request, extra),
            "getSupergroupMembers" => self.get_supergroup_members(client_id, request, extra),
            "setChatMemberStatus" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let user_id = request["member_id"]["user_id"].as_i64().unwrap_or_default();
                let status: Option<enums::ChatMemberStatus> =
                    serde_json::from_value(request["status"].clone()).ok();
                let member = self
                    .group_members(chat_id)
                    .iter_mut()
                    .find(|m| member_user_id(m) == user_id);
                match (member, status) {
                    (Some(member), Some(status)) => {
                        member.status = status;
                        self.ok(client_id, extra);
                    }
                    _ => self.error(client_id, extra, 400, "USER_NOT_PARTICIPANT"),
                }
            }
            // The private chat of a user has the id of the user, and follows
            // whether they are blocked.
            "setMessageSenderBlockList" => {
                let Some(user_id) = request["sender_id"]["user_id"].as_i64() else {
                    return false;
                };
                let block_list = (!request["block_list"].is_null())
                    .then(|| serde_json::from_value::<enums::BlockList>(request["block_list"].clone()).ok())
                    .flatten();
                self.update(
                    client_id,
                    enums::Update::ChatBlockList(types::UpdateChatBlockList {
                        chat_id: user_id,
                        block_list,
                    }),
                );
                self.ok(client_id, extra);
            }
            // As the server does for a chat without the action bar to report
            // spam: the user chooses why, then it is reported.
            "reportChat" => {
                let result = if request["option_id"].as_str().unwrap_or_default().is_empty() {
                    json!({
                        "@type": "reportChatResultOptionRequired",
                        "title": "Report",
                        "options": [
                            { "@type": "reportOption", "id": "b3RoZXI=", "text": "Other" },
                            { "@type": "reportOption", "id": "c3BhbQ==", "text": "Spam" },
                        ],
                    })
                } else {
                    json!({ "@type": "reportChatResultOk" })
                };
                self.emit(client_id, result, extra);
            }
            "banChatMember" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let user_id = request["member_id"]["user_id"].as_i64().unwrap_or_default();
                self.group_members(chat_id).retain(|m| member_user_id(m) != user_id);
                self.ok(client_id, extra);
            }
            "addChatMember" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let user_id = request["user_id"].as_i64().unwrap_or_default();
                let members = self.group_members(chat_id);
                if !members.iter().any(|m| member_user_id(m) == user_id) {
                    members.push(scenario::chat_member(user_id, scenario::member_status()));
                }
                let failed = enums::FailedToAddMembers::FailedToAddMembers(
                    types::FailedToAddMembers {
                        failed_to_add_members: vec![],
                    },
                );
                self.emit(client_id, failed, extra);
            }
            "replacePrimaryChatInviteLink" | "createChatInviteLink" => {
                self.invite_links += 1;
                let is_primary = request["@type"] == "replacePrimaryChatInviteLink";
                let link = scenario::invite_link(
                    format!("https://t.me/+fake{}", self.invite_links),
                    self.scenario.me.id,
                    is_primary,
                );
                self.emit(client_id, enums::ChatInviteLink::ChatInviteLink(link), extra);
            }
            "toggleSupergroupJoinByRequest" => {
                let join_by_request = request["join_by_request"].as_bool().unwrap_or_default();
                self.change_supergroup(client_id, request, extra, |supergroup| {
                    supergroup.join_by_request = join_by_request;
                });
            }
            "setSupergroupUsername" => {
                let username = request["username"].as_str().unwrap_or_default().to_owned();
                self.change_supergroup(client_id, request, extra, |supergroup| {
                    supergroup.usernames = scenario::usernames(&username);
                });
            }
            "checkChatUsername" => {
                let username = request["username"].as_str().unwrap_or_default();
                let valid = (5..=32).contains(&username.len())
                    && username.starts_with(|c: char| c.is_ascii_alphabetic())
                    && username.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                let result = if !valid {
                    enums::CheckChatUsernameResult::UsernameInvalid
                } else if self.scenario.taken_usernames.iter().any(|u| u == username) {
                    enums::CheckChatUsernameResult::UsernameOccupied
                } else {
                    enums::CheckChatUsernameResult::Ok
                };
                self.emit(client_id, result, extra);
            }
            // As TDLib does, the new chat comes with its updates before the
            // result.
            "upgradeBasicGroupChatToSupergroupChat" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let Some(title) = self.basic_group_titles.get(&chat_id).cloned() else {
                    self.error(client_id, extra, 400, "fake-tdjson upgrades only created groups");
                    return true;
                };
                let id = self.next_created_chat_id();
                let (supergroup, chat) = scenario::new_supergroup(id, &title, false);
                self.supergroups.insert(id, supergroup.clone());
                self.update(client_id, enums::Update::Supergroup(types::UpdateSupergroup { supergroup }));
                self.update(
                    client_id,
                    enums::Update::NewChat(types::UpdateNewChat { chat: chat.clone() }),
                );
                self.created_chat_on_top(client_id, chat.id);
                self.emit(client_id, enums::Chat::Chat(chat), extra);
            }
            // A group without bots, nor anything else of interest.
            // As TDLib, with fewer gifts than asked for whenever it likes:
            // four at a time, so that a profile needs a second page.
            "getReceivedGifts" => {
                let owner = request["owner_id"]["user_id"].as_i64().unwrap_or_default();
                let gifts = self
                    .scenario
                    .gifts
                    .get(&owner.to_string())
                    .cloned()
                    .unwrap_or_default();
                let offset: usize = request["offset"]
                    .as_str()
                    .and_then(|offset| offset.parse().ok())
                    .unwrap_or_default();
                let limit = request["limit"].as_u64().unwrap_or_default().min(4) as usize;
                let end = (offset + limit).min(gifts.len());
                let page = json!({
                    "@type": "receivedGifts",
                    "total_count": gifts.len(),
                    "gifts": gifts.get(offset..end).unwrap_or_default(),
                    "are_notifications_enabled": false,
                    "next_offset": if end < gifts.len() { end.to_string() } else { String::new() },
                });
                self.emit(client_id, page, extra);
            }
            "getSupergroupFullInfo" => {
                let info = enums::SupergroupFullInfo::SupergroupFullInfo(types::SupergroupFullInfo {
                    photo: None,
                    #[cfg(tdlib_1_8_69)]
                    community_id: 0,
                    description: String::new(),
                    member_count: 137,
                    administrator_count: 0,
                    restricted_count: 0,
                    banned_count: 0,
                    linked_chat_id: 0,
                    direct_messages_chat_id: 0,
                    slow_mode_delay: 0,
                    slow_mode_delay_expires_in: 0.0,
                    can_enable_paid_messages: false,
                    can_enable_paid_reaction: false,
                    can_get_members: true,
                    has_hidden_members: false,
                    can_hide_members: false,
                    can_set_sticker_set: false,
                    can_set_location: false,
                    can_get_statistics: false,
                    can_get_revenue_statistics: false,
                    can_get_star_revenue_statistics: false,
                    can_send_gift: false,
                    can_toggle_aggressive_anti_spam: false,
                    is_all_history_available: true,
                    can_have_sponsored_messages: false,
                    has_aggressive_anti_spam_enabled: false,
                    has_paid_media_allowed: false,
                    has_pinned_stories: false,
                    gift_count: 0,
                    my_boost_count: 0,
                    unrestrict_boost_count: 0,
                    outgoing_paid_message_star_count: 0,
                    sticker_set_id: 0,
                    custom_emoji_sticker_set_id: 0,
                    location: None,
                    invite_link: None,
                    guard_bot_user_id: 0,
                    bot_commands: vec![],
                    bot_verification: None,
                    main_profile_tab: None,
                    #[cfg(tdlib_1_8_69)]
                    share_theme: None,
                    upgraded_from_basic_group_id: 0,
                    upgraded_from_max_message_id: 0,
                });
                self.emit(client_id, info, extra);
            }
            "getForumTopics" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let limit = request["limit"].as_i64().unwrap_or(100).max(0) as usize;
                let offset_topic = request["offset_forum_topic_id"].as_i64().unwrap_or_default();
                let all = self.forum_topics(chat_id);
                // The page after the topic of the offset. As TDLib, the
                // offsets of the next page are the ones of the last topic of
                // this page, also on the last page: only an empty page tells
                // that there are no more topics.
                let start = match offset_topic {
                    0 => 0,
                    id => all
                        .iter()
                        .position(|t| i64::from(t.info.forum_topic_id) == id)
                        .map_or(all.len(), |position| position + 1),
                };
                let topics: Vec<types::ForumTopic> =
                    all.iter().skip(start).take(limit).cloned().collect();
                let last = topics.last();
                let page = types::ForumTopics {
                    total_count: all.len() as i32,
                    next_offset_date: last
                        .and_then(|t| t.last_message.as_ref())
                        .map_or(0, |m| m.date),
                    next_offset_message_id: last
                        .and_then(|t| t.last_message.as_ref())
                        .map_or(0, |m| m.id),
                    next_offset_forum_topic_id: last.map_or(0, |t| t.info.forum_topic_id),
                    topics,
                };
                for topic in &page.topics {
                    self.send_forum_topic_update(client_id, chat_id, topic);
                }
                self.emit(client_id, enums::ForumTopics::ForumTopics(page), extra);
            }
            // Only the icons of the topics have stickers; the app keeps the
            // place of any other custom emoji empty.
            "getCustomEmojiStickers" => {
                let stickers = request["custom_emoji_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| id.as_i64().or_else(|| id.as_str()?.parse().ok()))
                    .filter_map(|id| {
                        let topic_id = scenario::topic_of_icon(id)?;
                        let emoji = self.topic_icon(topic_id)?;
                        Some(scenario::topic_icon_sticker(topic_id, emoji, EMOJI.len() as i64))
                    })
                    .collect();
                self.emit(
                    client_id,
                    enums::Stickers::Stickers(types::Stickers { stickers }),
                    extra,
                );
            }
            "getForumTopic" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let id = request["forum_topic_id"].as_i64().unwrap_or_default() as i32;
                match self
                    .forum_topics(chat_id)
                    .into_iter()
                    .find(|t| t.info.forum_topic_id == id)
                {
                    Some(topic) => {
                        self.send_forum_topic_update(client_id, chat_id, &topic);
                        self.emit(client_id, enums::ForumTopic::ForumTopic(topic), extra)
                    }
                    None => self.error(client_id, extra, 400, "Topic not found"),
                }
            }
            "getForumTopicHistory" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let topic_id = request["forum_topic_id"].as_i64().unwrap_or_default() as i32;
                let from = request["from_message_id"].as_i64().unwrap_or_default();
                let offset = request["offset"].as_i64().unwrap_or_default();
                let limit = request["limit"].as_i64().unwrap_or(50).max(0) as usize;
                let messages = self.topic_history(chat_id, topic_id, from, offset, limit);
                self.emit(
                    client_id,
                    enums::Messages::Messages(types::Messages {
                        total_count: messages.len() as i32,
                        messages: messages.into_iter().map(Some).collect(),
                    }),
                    extra,
                );
            }
            // The chats of the scenario, for the MCP server, which asks
            // TDLib instead of the chat list of the application.
            "getChat" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                match self.scenario.chats.iter().find(|c| c.with.id == chat_id).cloned() {
                    Some(spec) => {
                        let last_read = self.last_read.get(&chat_id).copied().unwrap_or(0);
                        let mut chat = if spec.forum.is_some() {
                            scenario::forum_chat(&spec, last_read)
                        } else {
                            scenario::private_chat(&spec, last_read)
                        };
                        chat.unread_count = self.chat_unread_count(&spec);
                        chat.draft_message = self.drafts.get(&chat_id).cloned();
                        chat.chat_lists = vec![enums::ChatList::Main];
                        chat.chat_lists.extend(
                            self.scenario
                                .folders
                                .iter()
                                .filter(|folder| folder.chats.contains(&chat_id))
                                .map(|folder| scenario::folder_position(folder.id, 1).list),
                        );
                        chat.last_message =
                            self.messages.get(&chat_id).and_then(|m| m.values().next_back().cloned());
                        self.emit(client_id, enums::Chat::Chat(chat), extra);
                    }
                    None => self.error(client_id, extra, 400, "Chat not found"),
                }
            }
            "getChats" => {
                let limit = request["limit"].as_i64().unwrap_or(50).max(0) as usize;
                let folder_id = request["chat_list"]["chat_folder_id"].as_i64();
                let folder = folder_id.and_then(|id| {
                    self.scenario.folders.iter().find(|folder| i64::from(folder.id) == id)
                });
                let is_main = request["chat_list"]["@type"] == "chatListMain";
                let chat_ids: Vec<i64> = self
                    .scenario
                    .chats
                    .iter()
                    .map(|c| c.with.id)
                    .filter(|id| is_main || folder.is_some_and(|folder| folder.chats.contains(id)))
                    .take(limit)
                    .collect();
                self.emit(
                    client_id,
                    enums::Chats::Chats(types::Chats {
                        total_count: chat_ids.len() as i32,
                        chat_ids,
                    }),
                    extra,
                );
            }
            "editMessageText" => self.edit_message_text(client_id, request, extra),
            "forwardMessages" => self.forward_messages(client_id, request, extra),
            "deleteMessages" => self.delete_messages(client_id, request, extra),
            // As TDLib: the change comes as `updateMessageIsPinned`.
            "pinChatMessage" | "unpinChatMessage" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let id = request["message_id"].as_i64().unwrap_or_default();
                let is_pinned = type_ == "pinChatMessage";
                if self.set_pinned(client_id, chat_id, &[id], is_pinned) {
                    self.ok(client_id, extra);
                } else {
                    self.error(client_id, extra, 400, "MESSAGE_ID_INVALID");
                }
            }
            "unpinAllChatMessages" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let ids: Vec<i64> = self
                    .messages
                    .get(&chat_id)
                    .map(|messages| messages.values().filter(|m| m.is_pinned).map(|m| m.id).collect())
                    .unwrap_or_default();
                self.set_pinned(client_id, chat_id, &ids, false);
                self.ok(client_id, extra);
            }
            "close" => {
                self.ok(client_id, extra);
                self.auth_state(client_id, enums::AuthorizationState::Closing);
                self.auth_state(client_id, enums::AuthorizationState::Closed);
            }
            _ => return self.handle_more(client_id, type_, request, extra),
        }
        true
    }

    /// More of [`Self::handle`], the requests of the MCP server above all: in
    /// a debug build every request adds to the stack of the function.
    fn handle_more(
        &mut self,
        client_id: i32,
        type_: &str,
        request: &Value,
        extra: Option<&Value>,
    ) -> bool {
        match type_ {
            "setChatDraftMessage" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                match serde_json::from_value(request["draft_message"].clone()) {
                    Ok(draft) => self.drafts.insert(chat_id, draft),
                    Err(_) => self.drafts.remove(&chat_id),
                };
                self.ok(client_id, extra);
            }
            "getChatFolder" => {
                let id = request["chat_folder_id"].as_i64().unwrap_or_default();
                match self.scenario.folders.iter().find(|folder| i64::from(folder.id) == id) {
                    Some(folder) => {
                        let folder = json!({
                            "@type": "chatFolder",
                            "name": {
                                "@type": "chatFolderName",
                                "text": { "@type": "formattedText", "text": folder.name, "entities": [] },
                                "animate_custom_emoji": false,
                            },
                            "icon": { "@type": "chatFolderIcon", "name": "Custom" },
                            "color_id": -1,
                            "is_shareable": false,
                            "pinned_chat_ids": [],
                            "included_chat_ids": folder.chats,
                            "excluded_chat_ids": [],
                            "exclude_muted": false,
                            "exclude_read": false,
                            "exclude_archived": true,
                            "include_contacts": false,
                            "include_non_contacts": false,
                            "include_bots": true,
                            "include_groups": false,
                            "include_channels": false,
                        });
                        self.emit(client_id, folder, extra);
                    }
                    None => self.error(client_id, extra, 400, "Chat folder not found"),
                }
            }
            "getSupergroup" => {
                let id = request["supergroup_id"].as_i64().unwrap_or_default();
                match self.supergroups.get(&id).cloned() {
                    Some(group) => self.emit(client_id, enums::Supergroup::Supergroup(group), extra),
                    None => self.error(client_id, extra, 400, "Supergroup not found"),
                }
            }
            // The newest message no later than the date.
            "getChatMessageByDate" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let date = request["date"].as_i64().unwrap_or_default();
                let found = self.messages.get(&chat_id).and_then(|messages| {
                    messages.values().rev().find(|m| i64::from(m.date) <= date).cloned()
                });
                match found {
                    Some(message) => self.emit(client_id, enums::Message::Message(message), extra),
                    None => self.error(client_id, extra, 404, "Not Found"),
                }
            }
            "searchMessages" => self.search_messages(client_id, request, extra),
            // Links of the form https://t.me/c/<chat id>/<message id>.
            "getMessageLinkInfo" => {
                let url = request["url"].as_str().unwrap_or_default();
                let mut parts = url.rsplit('/').map(|part| part.parse::<i64>().unwrap_or_default());
                let id = parts.next().unwrap_or_default();
                let chat_id = parts.next().unwrap_or_default();
                let message = self.messages.get(&chat_id).and_then(|m| m.get(&id)).cloned();
                let info = json!({
                    "@type": "messageLinkInfo",
                    "is_public": false,
                    "chat_id": if self.messages.contains_key(&chat_id) { chat_id } else { 0 },
                    "topic_id": null,
                    "message": message.map(enums::Message::Message),
                    "media_timestamp": 0,
                    "checklist_task_id": 0,
                    "poll_option_id": "",
                    "for_album": false,
                });
                self.emit(client_id, info, extra);
            }
            // As TDLib, answers at once and recognizes afterwards.
            "recognizeSpeech" => {
                let chat_id = request["chat_id"].as_i64().unwrap_or_default();
                let id = request["message_id"].as_i64().unwrap_or_default();
                let message = self.messages.get_mut(&chat_id).and_then(|m| m.get_mut(&id));
                let Some(enums::MessageContent::MessageVoiceNote(content)) =
                    message.map(|message| &mut message.content)
                else {
                    self.error(client_id, extra, 400, "Message can't be recognized");
                    return true;
                };
                if content.caption.text == "Too long" {
                    self.error(client_id, extra, 400, "MSG_VOICE_TOO_LONG");
                    return true;
                }
                content.voice_note.speech_recognition_result = Some(
                    enums::SpeechRecognitionResult::Pending(types::SpeechRecognitionResultPending {
                        partial_text: "Call me".to_owned(),
                    }),
                );
                let partial = content.clone();
                content.voice_note.speech_recognition_result =
                    Some(enums::SpeechRecognitionResult::Text(types::SpeechRecognitionResultText {
                        text: "Call me at 137".to_owned(),
                    }));
                let done = content.clone();
                self.ok(client_id, extra);
                let update = |content| {
                    enums::Update::MessageContent(types::UpdateMessageContent {
                        chat_id,
                        message_id: id,
                        new_content: enums::MessageContent::MessageVoiceNote(content),
                    })
                };
                self.update(client_id, update(partial));
                self.update_later(client_id, update(done), Duration::from_millis(1500));
            }
            "sendMessageAlbum" => self.send_album(client_id, request, extra),
            _ => return false,
        }
        true
    }

    /// Pins or unpins the messages `ids` of the chat `chat_id` and tells the
    /// app. Returns whether they all exist.
    fn set_pinned(&mut self, client_id: i32, chat_id: i64, ids: &[i64], is_pinned: bool) -> bool {
        let mut changed = Vec::new();
        let Some(messages) = self.messages.get_mut(&chat_id) else {
            return false;
        };
        for id in ids {
            let Some(message) = messages.get_mut(id) else {
                return false;
            };
            if message.is_pinned != is_pinned {
                message.is_pinned = is_pinned;
                changed.push(*id);
            }
        }
        for message_id in changed {
            self.update(
                client_id,
                enums::Update::MessageIsPinned(types::UpdateMessageIsPinned {
                    chat_id,
                    message_id,
                    is_pinned,
                }),
            );
        }
        true
    }

    /// Whether the user owns the supergroup of the chat `chat_id`.
    fn owns_supergroup(&self, chat_id: i64) -> bool {
        self.supergroups.get(&-chat_id).is_some_and(|supergroup| {
            matches!(supergroup.status, enums::ChatMemberStatus::Creator(_))
        })
    }

    /// Changes the supergroup of the request with `change`, tells the app
    /// and answers ok.
    fn change_supergroup(
        &mut self,
        client_id: i32,
        request: &Value,
        extra: Option<&Value>,
        change: impl FnOnce(&mut types::Supergroup),
    ) {
        let id = request["supergroup_id"].as_i64().unwrap_or_default();
        let Some(supergroup) = self.supergroups.get_mut(&id) else {
            self.error(client_id, extra, 400, "CHANNEL_INVALID");
            return;
        };
        change(supergroup);
        let supergroup = supergroup.clone();
        self.update(client_id, enums::Update::Supergroup(types::UpdateSupergroup { supergroup }));
        self.ok(client_id, extra);
    }

    /// The members of the supergroup chat `chat_id`: the user, the author of
    /// its messages if it is a forum, and the people of the other chats, in
    /// that order.
    fn group_members(&mut self, chat_id: i64) -> &mut Vec<types::ChatMember> {
        if !self.members.contains_key(&chat_id) {
            let me = self.scenario.me.id;
            let owner = self.owns_supergroup(chat_id);
            let mut members = vec![scenario::chat_member(
                me,
                if owner { scenario::creator() } else { scenario::member_status() },
            )];
            let others = self.scenario.chats.iter().filter_map(|c| match &c.forum {
                Some(forum) if c.with.id == chat_id => Some(forum.author.id),
                None if c.with.id > 0 && c.with.id != me => Some(c.with.id),
                _ => None,
            });
            members.extend(others.map(|id| scenario::chat_member(id, scenario::member_status())));
            self.members.insert(chat_id, members);
        }
        self.members.get_mut(&chat_id).unwrap()
    }

    /// The name of every person of the scenario, by id.
    fn person_name(&self, id: i64) -> String {
        let people = std::iter::once(&self.scenario.me)
            .chain(self.scenario.contacts.iter())
            .chain(self.scenario.chats.iter().map(|c| &c.with))
            .chain(self.scenario.chats.iter().filter_map(|c| c.forum.as_ref().map(|f| &f.author)));
        people
            .filter(|p| p.id == id)
            .map(|p| p.name.clone())
            .next()
            .unwrap_or_default()
    }

    /// A page of the members of a forum, of those whose name contains the
    /// query of the search filter if there is one.
    fn get_supergroup_members(&mut self, client_id: i32, request: &Value, extra: Option<&Value>) {
        let chat_id = -request["supergroup_id"].as_i64().unwrap_or_default();
        let query = request["filter"]["query"].as_str().unwrap_or_default().to_lowercase();
        let offset = request["offset"].as_u64().unwrap_or_default() as usize;
        let limit = request["limit"].as_u64().unwrap_or(200) as usize;
        let members = self.group_members(chat_id).clone();
        let found: Vec<_> = members
            .into_iter()
            .filter(|m| self.person_name(member_user_id(m)).to_lowercase().contains(&query))
            .collect();
        let total_count = found.len() as i32;
        let page = found.into_iter().skip(offset).take(limit).collect();
        let members = enums::ChatMembers::ChatMembers(types::ChatMembers {
            total_count,
            members: page,
        });
        self.emit(client_id, members, extra);
    }

    /// The unread count of a chat as TDLib keeps it. The one of a forum
    /// does not follow the reads of its topics: it stays as the server
    /// sent it with the chat.
    fn chat_unread_count(&self, spec: &scenario::ChatSpec) -> i32 {
        if spec.forum.is_some() {
            return spec.unread;
        }
        let last_read = self.last_read.get(&spec.with.id).copied().unwrap_or_default();
        self.messages.get(&spec.with.id).map_or(0, |messages| {
            messages
                .range(last_read + 1..)
                .filter(|(_, m)| !m.is_outgoing)
                .count() as i32
        })
    }

    /// `updateUnreadChatCount` of the main chat list and of every folder:
    /// as in TDLib, the chats of the list whose own unread count is not 0.
    fn send_unread_chat_counts(&mut self, client_id: i32) {
        let chats = self.scenario.chats.clone();
        let unread: Vec<i64> = chats
            .iter()
            .filter(|spec| self.chat_unread_count(spec) > 0)
            .map(|spec| spec.with.id)
            .collect();
        let mut lists = vec![(enums::ChatList::Main, chats.len(), unread.len())];
        for folder in &self.scenario.folders {
            lists.push((
                enums::ChatList::Folder(types::ChatListFolder {
                    chat_folder_id: folder.id,
                }),
                folder.chats.len(),
                unread.iter().filter(|id| folder.chats.contains(id)).count(),
            ));
        }
        for (chat_list, total_count, unread_count) in lists {
            self.update(
                client_id,
                enums::Update::UnreadChatCount(types::UpdateUnreadChatCount {
                    chat_list,
                    total_count: total_count as i32,
                    unread_count: unread_count as i32,
                    unread_unmuted_count: unread_count as i32,
                    marked_as_unread_count: 0,
                    marked_as_unread_unmuted_count: 0,
                }),
            );
        }
    }

    fn send_chats(&mut self, client_id: i32) {
        let chats = self.scenario.chats.clone();
        let count = chats.len() as i64;
        if !self.scenario.folders.is_empty() {
            let folders = scenario::chat_folders(&self.scenario.folders);
            self.update(client_id, enums::Update::ChatFolders(folders));
        }
        for (i, spec) in chats.iter().enumerate() {
            if let Some(forum) = &spec.forum {
                let user = scenario::user(&forum.author);
                self.update(client_id, enums::Update::User(types::UpdateUser { user }));
                let supergroup = scenario::forum_supergroup(spec.with.id, forum.owner, false);
                self.supergroups.insert(supergroup.id, supergroup.clone());
                self.update(
                    client_id,
                    enums::Update::Supergroup(types::UpdateSupergroup { supergroup }),
                );
            } else {
                let user = scenario::user(&spec.with);
                self.update(client_id, enums::Update::User(types::UpdateUser { user }));
            }

            let last = self.messages[&spec.with.id].values().next_back().cloned();
            let last_read = last
                .as_ref()
                .map(|m| {
                    let ids: Vec<i64> = self.messages[&spec.with.id].keys().copied().collect();
                    let unread = (spec.unread.max(0) as usize).min(ids.len());
                    if unread == 0 {
                        m.id
                    } else {
                        ids.get(ids.len() - unread - 1).copied().unwrap_or(0)
                    }
                })
                .unwrap_or(0);
            self.last_read.insert(spec.with.id, last_read);
            let mut chat = if spec.forum.is_some() {
                scenario::forum_chat(spec, last_read)
            } else {
                scenario::private_chat(spec, last_read)
            };
            chat.unread_mention_count = self.unread_mention_count(spec.with.id);
            self.update(client_id, enums::Update::NewChat(types::UpdateNewChat { chat }));

            // The first chat of the scenario is on top.
            let order = count - i as i64;
            let mut positions = vec![scenario::main_position(order)];
            for folder in &self.scenario.folders {
                if folder.chats.contains(&spec.with.id) {
                    positions.push(scenario::folder_position(folder.id, order));
                }
            }
            self.update(
                client_id,
                enums::Update::ChatLastMessage(types::UpdateChatLastMessage {
                    chat_id: spec.with.id,
                    last_message: last,
                    positions,
                }),
            );
        }
        self.send_unread_chat_counts(client_id);
    }

    /// The messages of a chat like `getChatHistory`: from `from` (the newest
    /// when 0) toward older ones, shifted by `offset` (negative for newer
    /// ones), newest first.
    /// Whether the file is the sticker of an animated emoji of a message or
    /// of the icon of a topic.
    fn is_sticker_file(&self, file_id: i32) -> bool {
        let topic_icon_files = scenario::topic_icon_file_id(1)..scenario::topic_icon_file_id(10_000);
        scenario::GIFT_STICKER_FILES.contains(&file_id)
            || (topic_icon_files.contains(&file_id)
            && self.topic_icon(file_id - scenario::topic_icon_file_id(0)).is_some())
            || self.messages
            .values()
            .flat_map(|chat| chat.values())
            .any(|message| match &message.content {
                enums::MessageContent::MessageAnimatedEmoji(data) => {
                    data.animated_emoji.sticker.as_ref().map(|s| s.sticker.id) == Some(file_id)
                }
                _ => false,
            })
    }

    fn is_animation_file(&self, file_id: i32) -> bool {
        self.messages
            .values()
            .flat_map(|chat| chat.values())
            .any(|message| match &message.content {
                enums::MessageContent::MessageAnimation(data) => {
                    data.animation.animation.id == file_id
                }
                _ => false,
            })
    }

    /// Whether the scenario wants the download of this thumbnail to fail.
    fn is_failing_thumbnail_file(&self, file_id: i32) -> bool {
        self.scenario.chats.iter().any(|chat| {
            chat.messages.iter().any(|m| {
                m.animation_thumbnail == scenario::AnimationThumbnail::Fails
                    && scenario::animation_thumbnail_file_id(scenario::photo_file_id(
                        chat.with.id,
                        m.id,
                    )) == file_id
            })
        })
    }

    /// Whether the file is the thumbnail of an animation of a message.
    fn is_animation_thumbnail_file(&self, file_id: i32) -> bool {
        self.messages
            .values()
            .flat_map(|chat| chat.values())
            .any(|message| match &message.content {
                enums::MessageContent::MessageAnimation(data) => data
                    .animation
                    .thumbnail
                    .as_ref()
                    .is_some_and(|thumbnail| thumbnail.file.id == file_id),
                _ => false,
            })
    }

    fn history(&self, chat_id: i64, from: i64, offset: i64, limit: usize) -> Vec<types::Message> {
        let Some(messages) = self.messages.get(&chat_id) else {
            return vec![];
        };
        let newest_first: Vec<&types::Message> = messages.values().rev().collect();
        let start = if from == 0 {
            0
        } else {
            newest_first.iter().position(|m| m.id <= from).unwrap_or(newest_first.len())
        } as i64;
        let start = (start + offset).clamp(0, newest_first.len() as i64) as usize;
        newest_first[start..].iter().take(limit).map(|m| (*m).clone()).collect()
    }

    /// The topics of the forum `chat_id`, with their last messages.
    fn forum_topics(&self, chat_id: i64) -> Vec<types::ForumTopic> {
        let Some(spec) = self.scenario.chats.iter().find(|c| c.with.id == chat_id) else {
            return vec![];
        };
        let Some(forum) = &spec.forum else {
            return vec![];
        };
        let mut topics: Vec<types::ForumTopic> = forum
            .topics
            .iter()
            .map(|topic| {
                let last = self
                    .topic_history(chat_id, topic.id, 0, 0, 1)
                    .into_iter()
                    .next();
                let mut topic_ = scenario::forum_topic(chat_id, topic, last, forum.author.id);
                let (last_read, unread) = self.topic_read_state(chat_id, topic);
                topic_.last_read_inbox_message_id = last_read;
                topic_.unread_count = unread;
                topic_.unread_mention_count = self.topic_unread_mention_count(chat_id, topic.id);
                topic_
            })
            .collect();
        topics.sort_by_key(|t| std::cmp::Reverse(t.order));
        topics
    }

    /// Like [`Self::history`], for the messages of a forum topic.
    fn topic_history(
        &self,
        chat_id: i64,
        topic_id: i32,
        from: i64,
        offset: i64,
        limit: usize,
    ) -> Vec<types::Message> {
        let Some(messages) = self.messages.get(&chat_id) else {
            return vec![];
        };
        let topic = scenario::message_topic(topic_id);
        let newest_first: Vec<&types::Message> =
            messages.values().rev().filter(|m| m.topic_id == topic).collect();
        let start = if from == 0 {
            0
        } else {
            newest_first.iter().position(|m| m.id <= from).unwrap_or(newest_first.len())
        } as i64;
        let start = (start + offset).clamp(0, newest_first.len() as i64) as usize;
        newest_first[start..].iter().take(limit).map(|m| (*m).clone()).collect()
    }

    /// Copies the messages to the target chat as messages of the user, with
    /// the forward info of the originals unless a copy was asked for. As for
    /// sendMessage, the pending message is announced first and then replaced
    /// by the sent one (the order is inferred, not checked against TDLib).
    fn forward_messages(&mut self, client_id: i32, request: &Value, extra: Option<&Value>) {
        let chat_id = request["chat_id"].as_i64().unwrap_or_default();
        let from_chat_id = request["from_chat_id"].as_i64().unwrap_or_default();
        if !self.messages.contains_key(&chat_id) || !self.messages.contains_key(&from_chat_id) {
            self.error(client_id, extra, 400, "Chat not found");
            return;
        }
        let send_copy = request["send_copy"].as_bool().unwrap_or(false);
        let me = self.scenario.me.id;
        let date = self.scenario.now + 1;
        let ids: Vec<i64> = request["message_ids"]
            .as_array()
            .map(|ids| ids.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();

        let mut copies = vec![];
        for id in ids {
            let Some(original) = self.messages[&from_chat_id].get(&id).cloned() else {
                continue;
            };
            let pending_id = self.next_pending_id;
            self.next_pending_id += 1;
            let sent_id = self.next_sent_id;
            self.next_sent_id += 1;

            let mut copy = original.clone();
            copy.chat_id = chat_id;
            copy.is_outgoing = true;
            copy.sender_id = enums::MessageSender::User(types::MessageSenderUser { user_id: me });
            copy.date = date;
            copy.forward_info = (!send_copy).then(|| types::MessageForwardInfo {
                origin: match &original.sender_id {
                    enums::MessageSender::User(user) => {
                        enums::MessageOrigin::User(types::MessageOriginUser {
                            sender_user_id: user.user_id,
                        })
                    }
                    enums::MessageSender::Chat(chat) => {
                        enums::MessageOrigin::Chat(types::MessageOriginChat {
                            sender_chat_id: chat.chat_id,
                            author_signature: String::new(),
                        })
                    }
                },
                date: original.date,
                source: None,
                public_service_announcement_type: String::new(),
            });

            let mut pending = copy.clone();
            pending.id = pending_id;
            pending.sending_state = Some(enums::MessageSendingState::Pending(
                types::MessageSendingStatePending { sending_id: 0 },
            ));
            let mut sent = copy;
            sent.id = sent_id;
            sent.sending_state = None;
            copies.push((pending, sent, pending_id));
        }

        let messages = types::Messages {
            total_count: copies.len() as i32,
            messages: copies.iter().map(|(p, _, _)| Some(p.clone())).collect(),
        };
        self.emit(client_id, enums::Messages::Messages(messages), extra);
        for (pending, sent, pending_id) in copies {
            self.update(
                client_id,
                enums::Update::NewMessage(types::UpdateNewMessage { message: pending }),
            );
            self.messages
                .get_mut(&chat_id)
                .unwrap()
                .insert(sent.id, sent.clone());
            self.update(
                client_id,
                enums::Update::MessageSendSucceeded(types::UpdateMessageSendSucceeded {
                    message: sent,
                    old_message_id: pending_id,
                }),
            );
        }
    }

    /// Removes the messages. Deleting for everyone fails for the messages
    /// that the scenario lists as undeletable for all.
    fn edit_message_text(&mut self, client_id: i32, request: &Value, extra: Option<&Value>) {
        let chat_id = request["chat_id"].as_i64().unwrap_or_default();
        let id = request["message_id"].as_i64().unwrap_or_default();
        let text = request["input_message_content"]["text"]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let me = self.scenario.me.id;
        let date = self.scenario.now + 2;
        let Some(message) = self.messages.get_mut(&chat_id).and_then(|m| m.get_mut(&id)) else {
            self.error(client_id, extra, 400, "MESSAGE_ID_INVALID");
            return;
        };
        if !message.is_outgoing {
            self.error(client_id, extra, 400, "MESSAGE_AUTHOR_REQUIRED");
            return;
        }
        message.content = scenario::text_message(chat_id, id, me, true, date, &text, None).content;
        message.edit_date = date;
        let edited = message.clone();
        self.emit(client_id, enums::Message::Message(edited.clone()), extra);
        self.update(
            client_id,
            enums::Update::MessageContent(types::UpdateMessageContent {
                chat_id,
                message_id: id,
                new_content: edited.content,
            }),
        );
    }

    fn delete_messages(&mut self, client_id: i32, request: &Value, extra: Option<&Value>) {
        let chat_id = request["chat_id"].as_i64().unwrap_or_default();
        if !self.messages.contains_key(&chat_id) {
            self.error(client_id, extra, 400, "Chat not found");
            return;
        }
        let revoke = request["revoke"].as_bool().unwrap_or(false);
        let ids: Vec<i64> = request["message_ids"]
            .as_array()
            .map(|ids| ids.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        if revoke && ids.iter().any(|id| self.scenario.undeletable_for_all.contains(id)) {
            self.error(client_id, extra, 400, "MESSAGE_DELETE_FORBIDDEN");
            return;
        }
        for id in &ids {
            self.messages.get_mut(&chat_id).unwrap().remove(id);
        }
        self.update(
            client_id,
            enums::Update::DeleteMessages(types::UpdateDeleteMessages {
                chat_id,
                message_ids: ids,
                is_permanent: true,
                from_cache: false,
            }),
        );
        self.ok(client_id, extra);
    }

    /// The messages of all chats, the newest first; the offset is the number
    /// of the messages before the page.
    fn search_messages(&mut self, client_id: i32, request: &Value, extra: Option<&Value>) {
        let query = request["query"].as_str().unwrap_or_default().to_lowercase();
        let filter = request["filter"]["@type"].as_str().unwrap_or_default();
        let offset: usize = request["offset"].as_str().unwrap_or_default().parse().unwrap_or(0);
        let limit = request["limit"].as_u64().unwrap_or(50) as usize;
        let min_date = request["min_date"].as_i64().unwrap_or_default();
        let max_date = match request["max_date"].as_i64() {
            None | Some(0) => i64::MAX,
            Some(date) => date,
        };
        let mut found: Vec<types::Message> = self
            .messages
            .values()
            .flat_map(|messages| messages.values())
            .filter(|m| (min_date..=max_date).contains(&i64::from(m.date)))
            .filter(|m| scenario::matches_search_filter(m, filter))
            .filter(|m| {
                let content = serde_json::to_string(&m.content).unwrap_or_default();
                content.to_lowercase().contains(&query)
            })
            .cloned()
            .collect();
        found.sort_by_key(|m| std::cmp::Reverse((m.date, m.chat_id, m.id)));
        let end = offset.saturating_add(limit);
        let next_offset = if found.len() > end { end.to_string() } else { String::new() };
        let page = types::FoundMessages {
            total_count: found.len() as i32,
            messages: found.into_iter().skip(offset).take(limit).collect(),
            next_offset,
        };
        self.emit(client_id, enums::FoundMessages::FoundMessages(page), extra);
    }

    /// The pending and the sent message of a request to send `content`, or
    /// why the fake does not send it.
    fn outgoing(
        &mut self,
        request: &Value,
        content: &Value,
        album_id: i64,
    ) -> Result<(types::Message, types::Message), &'static str> {
        let chat_id = request["chat_id"].as_i64().unwrap_or_default();
        if !self.messages.contains_key(&chat_id) {
            return Err("fake-tdjson only sends to known chats");
        }
        let me = self.scenario.me.id;
        let date = self.scenario.now + 1;
        let file_id = 900_000 + self.next_pending_id as i32;
        let local_name = |key: &str| {
            content[key][key]["path"]
                .as_str()
                .and_then(|p| std::path::Path::new(p).file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let caption = content["caption"]["text"].as_str().unwrap_or_default().to_owned();
        let (text, message_content) = match content["@type"].as_str() {
            Some("inputMessageText") => {
                (content["text"]["text"].as_str().unwrap_or_default().to_owned(), None)
            }
            Some("inputMessagePhoto") => {
                (caption.clone(), Some(scenario::photo_content(file_id, 1000, &caption)))
            }
            Some("inputMessageDocument") => {
                let name = local_name("document");
                (caption.clone(), Some(scenario::document_content(file_id, &name, &caption)))
            }
            Some("inputMessageVoiceNote") => {
                (caption.clone(), Some(scenario::voice_note_content(file_id, 1, &caption)))
            }
            _ => return Err("fake-tdjson cannot send this content"),
        };
        let topic = request["topic_id"]["forum_topic_id"]
            .as_i64()
            .and_then(|id| scenario::message_topic(id as i32));
        // A reply to a message (message_id 0 is no reply)
        let reply_to = match request["reply_to"]["message_id"].as_i64() {
            Some(id) if id != 0 => {
                let quote = &request["reply_to"]["quote"];
                Some(scenario::reply_to_quote(chat_id, id, quote))
            }
            _ => None,
        };
        let build = |id, sending_state| {
            let mut message = scenario::text_message(chat_id, id, me, true, date, &text, sending_state);
            if let Some(content) = message_content.clone() {
                message.content = content;
            }
            message.reply_to = reply_to.clone();
            message.topic_id = topic.clone();
            message.media_album_id = album_id;
            message
        };
        let pending = build(
            self.next_pending_id,
            Some(enums::MessageSendingState::Pending(
                types::MessageSendingStatePending { sending_id: 0 },
            )),
        );
        self.next_pending_id += 1;
        let sent = build(self.next_sent_id, None);
        self.next_sent_id += 1;
        Ok((pending, sent))
    }

    /// Tells the app of a message it sent, after the answer to the request.
    fn deliver(&mut self, client_id: i32, pending: types::Message, sent: types::Message) {
        let old_message_id = pending.id;
        let is_text = matches!(sent.content, enums::MessageContent::MessageText(_));
        let refused = match &sent.content {
            enums::MessageContent::MessageText(content) => {
                self.scenario.refused_texts.contains(&content.text.text)
            }
            _ => false,
        };
        self.update(
            client_id,
            enums::Update::NewMessage(types::UpdateNewMessage { message: pending.clone() }),
        );
        if refused {
            let error = types::Error {
                code: 400,
                message: "CHAT_WRITE_FORBIDDEN".to_owned(),
            };
            self.update(
                client_id,
                enums::Update::MessageSendFailed(types::UpdateMessageSendFailed {
                    message: pending,
                    old_message_id,
                    error,
                }),
            );
            return;
        }
        self.messages.get_mut(&sent.chat_id).unwrap().insert(sent.id, sent.clone());
        let succeeded = enums::Update::MessageSendSucceeded(types::UpdateMessageSendSucceeded {
            message: sent,
            old_message_id,
        });
        if !is_text && self.scenario.upload_ms > 0 {
            let delay = Duration::from_millis(self.scenario.upload_ms);
            self.update_later(client_id, succeeded, delay);
        } else {
            self.update(client_id, succeeded);
        }
    }

    fn send_message(&mut self, client_id: i32, request: &Value, extra: Option<&Value>) {
        let content = &request["input_message_content"];
        match self.outgoing(request, content, 0) {
            Ok((pending, sent)) => {
                self.emit(client_id, enums::Message::Message(pending.clone()), extra);
                self.deliver(client_id, pending, sent);
                let text = content["text"]["text"]
                    .as_str()
                    .or(content["caption"]["text"].as_str())
                    .unwrap_or_default();
                let events = self.remote_events(|event| event.after_sent == text);
                self.play_remote_events(client_id, events);
            }
            Err(e) => self.error(client_id, extra, 400, e),
        }
    }

    fn send_album(&mut self, client_id: i32, request: &Value, extra: Option<&Value>) {
        let album_id = self.next_pending_id;
        let contents = request["input_message_contents"].as_array().cloned().unwrap_or_default();
        let messages: Result<Vec<_>, _> = contents
            .iter()
            .map(|content| self.outgoing(request, content, album_id))
            .collect();
        match messages {
            Ok(messages) => {
                let album = types::Messages {
                    total_count: messages.len() as i32,
                    messages: messages.iter().map(|(pending, _)| Some(pending.clone())).collect(),
                };
                self.emit(client_id, enums::Messages::Messages(album), extra);
                for (pending, sent) in messages {
                    self.deliver(client_id, pending, sent);
                }
            }
            Err(e) => self.error(client_id, extra, 400, e),
        }
    }

    fn remote_events(&self, when: impl Fn(&scenario::RemoteEvent) -> bool) -> Vec<scenario::RemoteEvent> {
        self.scenario.remote.iter().filter(|event| when(event)).cloned().collect()
    }

    fn play_remote_events_after_search(&mut self, client_id: i32, query: &str) {
        let events = self.remote_events(|event| {
            !event.after_search.is_empty() && event.after_search.to_lowercase() == query
        });
        self.play_remote_events(client_id, events);
    }

    /// Plays the edits, deletions and new messages of the other
    /// participants, as TDLib reports them: the new content, then the date
    /// of the edit; deletions as permanent ones; a new message, then the
    /// unread count of the chat. A message that is already there (the
    /// sidebar searches twice, locally and on the server) is not sent again.
    fn play_remote_events(&mut self, client_id: i32, events: Vec<scenario::RemoteEvent>) {
        for event in events {
            self.play_incoming(client_id, &event);
            let Some(messages) = self.messages.get_mut(&event.chat) else {
                continue;
            };
            if let Some(edit) = &event.edit {
                let edit_date = self.scenario.now + 2;
                if let Some(message) = messages.get_mut(&edit.message) {
                    if let enums::MessageContent::MessageText(data) = &mut message.content {
                        data.text.text = edit.text.clone();
                        data.text.entities = scenario::url_entities(&edit.text);
                    }
                    message.edit_date = edit_date;
                    let new_content = message.content.clone();
                    self.update(
                        client_id,
                        enums::Update::MessageContent(types::UpdateMessageContent {
                            chat_id: event.chat,
                            message_id: edit.message,
                            new_content,
                        }),
                    );
                    self.update(
                        client_id,
                        enums::Update::MessageEdited(types::UpdateMessageEdited {
                            chat_id: event.chat,
                            message_id: edit.message,
                            edit_date,
                            reply_markup: None,
                        }),
                    );
                }
            }
            if !event.delete.is_empty() {
                let messages = self.messages.get_mut(&event.chat).unwrap();
                for id in &event.delete {
                    messages.remove(id);
                }
                self.update(
                    client_id,
                    enums::Update::DeleteMessages(types::UpdateDeleteMessages {
                        chat_id: event.chat,
                        message_ids: event.delete.clone(),
                        is_permanent: true,
                        from_cache: false,
                    }),
                );
            }
        }
    }
}

impl Engine {
    fn play_incoming(&mut self, client_id: i32, event: &scenario::RemoteEvent) {
        let date = self.scenario.now;
        for incoming in &event.incoming {
            let Some(messages) = self.messages.get_mut(&event.chat) else {
                return;
            };
            if messages.contains_key(&incoming.id) {
                continue;
            }
            let message = scenario::text_message(
                event.chat,
                incoming.id,
                event.chat,
                false,
                date,
                &incoming.text,
                None,
            );
            messages.insert(incoming.id, message.clone());
            let last_read = self.last_read.get(&event.chat).copied().unwrap_or_default();
            let unread_count = messages
                .range(last_read + 1..)
                .filter(|(_, m)| !m.is_outgoing)
                .count() as i32;
            self.update(
                client_id,
                enums::Update::NewMessage(types::UpdateNewMessage { message }),
            );
            self.update(
                client_id,
                enums::Update::ChatReadInbox(types::UpdateChatReadInbox {
                    chat_id: event.chat,
                    last_read_inbox_message_id: last_read,
                    unread_count,
                }),
            );
        }
        self.send_unread_chat_counts(client_id);
    }
}

// ---------------------------------------------------------------------------
// The C interface of libtdjson

extern "C" {
    fn atexit(callback: extern "C" fn()) -> c_int;
}

extern "C" fn hang_forever() {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

/// Makes a normal exit of the process hang, as the teardown of libtdjson
/// can; `_exit` skips the handler.
fn hang_at_exit() {
    // SAFETY: registers a plain function without captured state.
    unsafe { atexit(hang_forever) };
}

static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
static WAKE: Condvar = Condvar::new();

thread_local! {
    /// The last string returned by `td_receive`, valid until the next call
    /// on the same thread, as with TDLib.
    static RECEIVED: std::cell::RefCell<CString> = std::cell::RefCell::new(CString::default());
}

fn with_engine<R>(f: impl FnOnce(&mut Engine) -> R) -> R {
    let mut engine = ENGINE.lock().unwrap();
    let engine = engine.get_or_insert_with(Engine::from_env);
    f(engine)
}

#[no_mangle]
pub extern "C" fn td_create_client_id() -> c_int {
    with_engine(|e| e.create_client())
}

/// # Safety
/// `request` must be a valid NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn td_send(client_id: c_int, request: *const c_char) {
    let request = unsafe { CStr::from_ptr(request) }.to_string_lossy().into_owned();
    with_engine(|e| e.send(client_id, &request));
    WAKE.notify_all();
}

#[no_mangle]
pub extern "C" fn td_receive(timeout: c_double) -> *const c_char {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout.max(0.0));
    let mut guard = ENGINE.lock().unwrap();
    loop {
        let engine = guard.get_or_insert_with(Engine::from_env);
        if let Some(next) = engine.pop() {
            drop(guard);
            return RECEIVED.with(|received| {
                *received.borrow_mut() = CString::new(next).unwrap_or_default();
                received.borrow().as_ptr()
            });
        }
        let now = Instant::now();
        if now >= deadline {
            return std::ptr::null();
        }
        let until = engine.next_held().map_or(deadline, |at| at.min(deadline));
        guard = WAKE.wait_timeout(guard, until.saturating_duration_since(now)).unwrap().0;
    }
}

/// Synchronous requests are not used by Paper Plane.
#[no_mangle]
pub extern "C" fn td_execute(_request: *const c_char) -> *const c_char {
    std::ptr::null()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        Engine::new(serde_json::from_str(scenario::DEFAULT_SCENARIO).unwrap(), None)
    }

    fn drain(engine: &mut Engine) -> Vec<Value> {
        std::iter::from_fn(|| engine.pop())
            .map(|s| serde_json::from_str(&s).unwrap())
            .collect()
    }

    fn types(values: &[Value]) -> Vec<String> {
        values
            .iter()
            .map(|v| {
                let t = v["@type"].as_str().unwrap().to_owned();
                match v.get("authorization_state") {
                    Some(state) => format!("{t}:{}", state["@type"].as_str().unwrap()),
                    None => t,
                }
            })
            .collect()
    }

    #[test]
    fn starts_logged_in() {
        let mut e = engine();
        let c = e.create_client();
        e.send(c, r#"{"@type":"setLogVerbosityLevel","new_verbosity_level":0,"@extra":1}"#);
        e.send(c, r#"{"@type":"setTdlibParameters","@extra":2}"#);
        let out = drain(&mut e);
        assert_eq!(
            types(&out),
            [
                "updateAuthorizationState:authorizationStateWaitTdlibParameters",
                "ok",
                "ok",
                "updateUser",
                "updateAuthorizationState:authorizationStateReady",
            ]
        );
        assert!(out.iter().all(|v| v["@client_id"] == c));
        assert_eq!(out[1]["@extra"], 1);
    }

    #[test]
    fn every_object_parses_as_tdlib_types() {
        let mut e = engine();
        let c = e.create_client();
        for request in [
            r#"{"@type":"setTdlibParameters","@extra":1}"#,
            r#"{"@type":"getMe","@extra":2}"#,
            r#"{"@type":"loadChats","chat_list":{"@type":"chatListMain"},"limit":20,"@extra":3}"#,
            r#"{"@type":"getChatHistory","chat_id":1001,"from_message_id":0,"offset":0,"limit":10,"only_local":false,"@extra":4}"#,
            r#"{"@type":"sendMessage","chat_id":1001,"input_message_content":{"@type":"inputMessageText","text":{"@type":"formattedText","text":"hi","entities":[]},"clear_draft":true},"@extra":5}"#,
        ] {
            e.send(c, request);
        }
        for value in drain(&mut e) {
            if value.get("@extra").is_some() {
                continue;
            }
            let update: Result<enums::Update, _> = serde_json::from_value(value.clone());
            assert!(update.is_ok(), "{value}: {update:?}");
        }
    }

    #[test]
    fn history_pages() {
        let e = engine();
        let ids = |from, offset, limit| -> Vec<i64> {
            e.history(1001, from, offset, limit).iter().map(|m| m.id).collect()
        };
        assert_eq!(ids(0, 0, 2), [3, 2]);
        assert_eq!(ids(2, 0, 10), [2, 1]);
        assert_eq!(ids(1, -2, 10), [3, 2, 1]);
        assert!(ids(0, 0, 10).len() == 3);
    }

    #[test]
    fn injected_failures() {
        let mut scenario: Scenario = serde_json::from_str(scenario::DEFAULT_SCENARIO).unwrap();
        scenario.fail.insert(
            "viewMessages".into(),
            scenario::Failure {
                times: None,
                code: 500,
                message: "injected".into(),
            },
        );
        let mut e = Engine::new(scenario, None);
        let c = e.create_client();
        e.send(c, r#"{"@type":"setOption","@extra":1}"#);
        e.send(c, r#"{"@type":"viewMessages","@extra":2}"#);
        let out = drain(&mut e);
        assert_eq!(out.last().unwrap()["@type"], "error");
        assert_eq!(out.last().unwrap()["message"], "injected");
    }

    /// Viewing messages reads the chat up to the newest of them and the
    /// mentions among them, with updates that parse as TDLib types; the
    /// mention is not found any more, and viewing older messages reads
    /// nothing.
    #[test]
    fn viewing_reads_messages_and_mentions() {
        let scenario: Scenario = serde_json::from_str(
            r#"{"me": {"id": 137, "name": "Me"}, "chats": [{"with": {"id": 1001, "name": "Alice"},
                "unread": 2, "mentions": [2], "messages": [
                {"id": 1, "text": "read"},
                {"id": 2, "text": "@me"},
                {"id": 3, "text": "newest"}]}]}"#,
        )
        .unwrap();
        let mut e = Engine::new(scenario, None);
        let c = e.create_client();
        let view = |e: &mut Engine, ids: &str| {
            e.send(
                c,
                &format!(r#"{{"@type":"viewMessages","chat_id":1001,"message_ids":[{ids}],"@extra":1}}"#),
            );
            drain(e)
        };
        let search = |e: &mut Engine| {
            e.send(
                c,
                r#"{"@type":"searchChatMessages","chat_id":1001,"from_message_id":0,"limit":10,"filter":{"@type":"searchMessagesFilterUnreadMention"},"@extra":2}"#,
            );
            drain(e).last().unwrap()["total_count"].as_i64().unwrap()
        };
        assert_eq!(e.unread_mention_count(1001), 1);
        assert_eq!(search(&mut e), 1);

        let out = view(&mut e, "1,2");
        let read = out.iter().find(|v| v["@type"] == "updateChatReadInbox").unwrap();
        assert_eq!(read["last_read_inbox_message_id"], 2);
        assert_eq!(read["unread_count"], 1);
        let mention = out.iter().find(|v| v["@type"] == "updateMessageMentionRead").unwrap();
        assert_eq!(mention["message_id"], 2);
        assert_eq!(mention["unread_mention_count"], 0);
        for update in out.iter().filter(|v| v["@type"] != "ok") {
            serde_json::from_value::<enums::Update>(update.clone()).unwrap();
        }
        assert_eq!(search(&mut e), 0);

        // Already read: nothing more to tell.
        assert_eq!(types(&view(&mut e, "1")), ["ok"]);

        let out = view(&mut e, "3");
        let read = out.iter().find(|v| v["@type"] == "updateChatReadInbox").unwrap();
        assert_eq!(read["unread_count"], 0);
    }

    /// As TDLib, a forum topic is read only when its messages are viewed in
    /// its history: the topic then has a new last read message and fewer
    /// unread messages.
    #[test]
    fn viewing_in_a_topic_reads_the_topic() {
        let scenario: Scenario = serde_json::from_str(
            r#"{"me": {"id": 137, "name": "Me"}, "chats": [{"with": {"id": -100, "name": "Forum"},
                "forum": {"author": {"id": 1001, "name": "Alice"}, "topics": [
                    {"id": 1, "name": "General"}, {"id": 3, "name": "Bugs", "unread": 2}]},
                "messages": [
                {"id": 1, "text": "general"},
                {"id": 2, "topic": 3, "text": "read"},
                {"id": 3, "topic": 3, "text": "unread"},
                {"id": 4, "topic": 3, "text": "newest"}]}]}"#,
        )
        .unwrap();
        let mut e = Engine::new(scenario, None);
        let c = e.create_client();
        let topic = |e: &mut Engine| {
            e.send(c, r#"{"@type":"getForumTopic","chat_id":-100,"forum_topic_id":3,"@extra":1}"#);
            let topic = drain(e).pop().unwrap();
            (topic["last_read_inbox_message_id"].as_i64().unwrap(), topic["unread_count"].as_i64().unwrap())
        };
        let view = |e: &mut Engine, source: &str| {
            e.send(
                c,
                &format!(r#"{{"@type":"viewMessages","chat_id":-100,"message_ids":[3,4],"source":{source},"@extra":2}}"#),
            );
            drain(e)
        };
        assert_eq!(topic(&mut e), (2, 2));

        // Without the topic as the source, the topic stays unread.
        assert_eq!(types(&view(&mut e, "null")), ["ok"]);
        assert_eq!(topic(&mut e), (2, 2));

        let out = view(&mut e, r#"{"@type":"messageSourceForumTopicHistory"}"#);
        let read = out.iter().find(|v| v["@type"] == "updateForumTopic").unwrap();
        assert_eq!(read["forum_topic_id"], 3);
        assert_eq!(read["last_read_inbox_message_id"], 4);
        serde_json::from_value::<enums::Update>(read.clone()).unwrap();
        assert_eq!(topic(&mut e), (4, 0));
    }

    /// A search plays the new messages that follow it, once, with the unread
    /// count of the chat; viewing the message reads it.
    #[test]
    fn searches_play_incoming_messages() {
        let scenario: Scenario = serde_json::from_str(
            r#"{"me": {"id": 137, "name": "Me"}, "chats": [{"with": {"id": 1001, "name": "Alice"},
                "messages": [{"id": 1, "text": "read"}]}],
                "remote": [{"after_search": "Ping", "chat": 1001, "incoming": [{"id": 2, "text": "new"}]}]}"#,
        )
        .unwrap();
        let mut e = Engine::new(scenario, None);
        let c = e.create_client();
        let search = |e: &mut Engine| {
            e.send(c, r#"{"@type":"searchChats","query":"ping","limit":10,"@extra":1}"#);
            drain(e)
        };
        let out = search(&mut e);
        let new = out.iter().find(|v| v["@type"] == "updateNewMessage").unwrap();
        assert_eq!(new["message"]["id"], 2);
        assert_eq!(new["message"]["is_outgoing"], false);
        let read = out.iter().find(|v| v["@type"] == "updateChatReadInbox").unwrap();
        assert_eq!(read["unread_count"], 2);
        for update in out.iter().filter(|v| v.get("@extra").is_none()) {
            serde_json::from_value::<enums::Update>(update.clone()).unwrap();
        }
        assert!(!types(&search(&mut e)).contains(&"updateNewMessage".to_owned()));
        assert_eq!(e.history(1001, 0, 0, 10).iter().map(|m| m.id).collect::<Vec<_>>(), [2, 1]);
    }

    /// A sent text plays the edits and deletions that follow it, as updates
    /// that parse as TDLib types, and the history changes accordingly.
    #[test]
    fn sent_texts_play_remote_events() {
        let mut scenario: Scenario = serde_json::from_str(scenario::DEFAULT_SCENARIO).unwrap();
        scenario.remote = serde_json::from_str(
            r#"[{"after_sent": "go", "chat": 1001, "edit": {"message": 1, "text": "edited"}, "delete": [2]}]"#,
        )
        .unwrap();
        let mut e = Engine::new(scenario, None);
        let c = e.create_client();
        let send = |e: &mut Engine, text: &str| {
            e.send(
                c,
                &format!(
                    r#"{{"@type":"sendMessage","chat_id":1001,"input_message_content":{{"@type":"inputMessageText","text":{{"@type":"formattedText","text":"{text}","entities":[]}}}},"@extra":1}}"#
                ),
            );
            drain(e)
        };

        let out = send(&mut e, "other");
        assert!(!types(&out).contains(&"updateDeleteMessages".to_owned()));

        let out = send(&mut e, "go");
        let types = types(&out);
        let tail: Vec<&str> = types.iter().rev().take(3).rev().map(String::as_str).collect();
        assert_eq!(tail, ["updateMessageContent", "updateMessageEdited", "updateDeleteMessages"]);
        for value in out.iter().filter(|v| v.get("@extra").is_none()) {
            let update: Result<enums::Update, _> = serde_json::from_value(value.clone());
            assert!(update.is_ok(), "{value}: {update:?}");
        }
        let history: Vec<(i64, String)> = e
            .history(1001, 0, 0, 10)
            .into_iter()
            .map(|m| match m.content {
                enums::MessageContent::MessageText(data) => (m.id, data.text.text),
                _ => (m.id, String::new()),
            })
            .collect();
        assert!(history.contains(&(1, "edited".to_owned())), "{history:?}");
        assert!(!history.iter().any(|(id, _)| *id == 2), "{history:?}");
    }

    #[test]
    fn unknown_requests_fail() {
        let mut e = engine();
        let c = e.create_client();
        e.send(c, r#"{"@type":"getStarRevenueStatistics","@extra":7}"#);
        let out = drain(&mut e);
        assert_eq!(out.last().unwrap()["@type"], "error");
        assert_eq!(out.last().unwrap()["@extra"], 7);
    }

    #[test]
    fn animated_emoji_with_a_skin_tone() {
        // As TDLib: the sticker of the emoji without the modifier and the
        // Fitzpatrick type of the modifier.
        assert_eq!(scenario::fitzpatrick_type("👋"), 0);
        assert_eq!(scenario::fitzpatrick_type("👋🏻"), 2);
        assert_eq!(scenario::fitzpatrick_type("👋🏿"), 6);
        assert_eq!(scenario::fitzpatrick_type("👍🏽\u{FE0F}"), 4);
        let enums::MessageContent::MessageAnimatedEmoji(data) =
            scenario::animated_emoji_content(5, 10, "👋🏿")
        else {
            panic!("not an animated emoji");
        };
        assert_eq!(data.emoji, "👋🏿");
        assert_eq!(data.animated_emoji.fitzpatrick_type, 6);
        assert_eq!(data.animated_emoji.sticker.unwrap().emoji, "👋");
    }
}

/// The user id of a member of a group, 0 for a chat.
fn member_user_id(member: &types::ChatMember) -> i64 {
    match &member.member_id {
        enums::MessageSender::User(user) => user.user_id,
        enums::MessageSender::Chat(_) => 0,
    }
}
