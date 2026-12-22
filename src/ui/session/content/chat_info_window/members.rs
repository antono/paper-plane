//! The members of a group in its profile: their roles, what the user may do
//! with each of them, and their rows.

use std::rc::Rc;

use adw::prelude::*;
use gettextrs::gettext;
use glib::closure;
use gtk::gio;
use gtk::glib;
use tdlib::enums::ChatMemberStatus;
use tdlib::enums::CheckChatUsernameResult;
use tdlib::enums::MessageSender;
use tdlib::types::ChatAdministratorRights;
use tdlib::types::ChatPermissions;

use crate::expressions;
use crate::model;
use crate::strings;
use crate::ui;

/// The number of members asked for at once in a supergroup.
pub(super) const PAGE_SIZE: i32 = 50;

/// The role of a member, as shown next to their name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Role {
    Owner,
    Admin,
    Member,
    Restricted,
}

impl Role {
    /// The role of a member of the chat, `None` for those who left it or were
    /// banned from it.
    pub(crate) fn of(status: &ChatMemberStatus) -> Option<Self> {
        match status {
            ChatMemberStatus::Creator(creator) if creator.is_member => Some(Self::Owner),
            ChatMemberStatus::Creator(_) => None,
            ChatMemberStatus::Administrator(_) => Some(Self::Admin),
            ChatMemberStatus::Member(_) => Some(Self::Member),
            ChatMemberStatus::Restricted(restricted) if restricted.is_member => {
                Some(Self::Restricted)
            }
            ChatMemberStatus::Restricted(_)
            | ChatMemberStatus::Left
            | ChatMemberStatus::Banned(_) => None,
        }
    }

    /// The label shown next to the name; an ordinary member has none.
    pub(crate) fn label(self) -> Option<String> {
        match self {
            Self::Owner => Some(gettext("Owner")),
            Self::Admin => Some(gettext("Admin")),
            Self::Restricted => Some(gettext("Restricted")),
            Self::Member => None,
        }
    }
}

/// What the user may do in the group, from their own status in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MyRights {
    /// Can make members administrators and dismiss those they promoted.
    pub(crate) promote: bool,
    /// Can remove members.
    pub(crate) restrict: bool,
    /// Can add members and manage the invite links.
    pub(crate) invite: bool,
    /// Can manage the invite links, which needs an administrator, while
    /// adding members is allowed to everybody in many groups.
    pub(crate) manage_links: bool,
    /// Owns the group, and so may make it public or private.
    pub(crate) owner: bool,
}

impl MyRights {
    /// The rights of the user whose status in the chat is `status`;
    /// `permissions` are those of every member of the chat.
    pub(crate) fn new(status: &ChatMemberStatus, permissions: &ChatPermissions) -> Self {
        match status {
            ChatMemberStatus::Creator(creator) if creator.is_member => Self {
                promote: true,
                restrict: true,
                invite: true,
                manage_links: true,
                owner: true,
            },
            ChatMemberStatus::Administrator(admin) => Self {
                promote: admin.rights.can_promote_members,
                restrict: admin.rights.can_restrict_members,
                invite: admin.rights.can_invite_users,
                manage_links: admin.rights.can_invite_users,
                owner: false,
            },
            ChatMemberStatus::Member(_) => Self {
                invite: permissions.can_invite_users,
                ..Self::default()
            },
            ChatMemberStatus::Restricted(restricted) if restricted.is_member => Self {
                invite: restricted.permissions.can_invite_users,
                ..Self::default()
            },
            _ => Self::default(),
        }
    }

    /// Whether the user administers the group in any way, so that its
    /// management is shown.
    pub(crate) fn is_admin(self) -> bool {
        self.promote || self.restrict || self.manage_links
    }
}

/// The username typed for the public link of a group, without what may be
/// typed or pasted around it: an at sign or the address of the link.
pub(crate) fn parse_username(text: &str) -> String {
    let mut username = text.trim();
    for prefix in ["https://", "http://", "www.", "t.me/", "telegram.me/", "@"] {
        username = username.strip_prefix(prefix).unwrap_or(username);
    }
    username.trim_end_matches('/').to_owned()
}

/// Why a username cannot be the public link of a group, if it cannot.
pub(crate) fn username_problem(result: &CheckChatUsernameResult) -> Option<String> {
    match result {
        CheckChatUsernameResult::Ok => None,
        CheckChatUsernameResult::UsernameInvalid => Some(gettext(
            "A link has 5 to 32 letters, digits and underscores, and starts with a letter",
        )),
        CheckChatUsernameResult::UsernameOccupied => Some(gettext("This link is already taken")),
        CheckChatUsernameResult::UsernamePurchasable => {
            Some(gettext("This link is for sale on Fragment"))
        }
        CheckChatUsernameResult::PublicChatsTooMany => Some(gettext(
            "You have too many public groups and channels; make one of them private first",
        )),
        CheckChatUsernameResult::PublicGroupsUnavailable => {
            Some(gettext("This group can't be made public"))
        }
    }
}

/// What the user can do with a member, offered in the menu of their row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MemberAction {
    Promote,
    Dismiss,
    Remove,
}

impl MemberAction {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Promote => "promote",
            Self::Dismiss => "dismiss",
            Self::Remove => "remove",
        }
    }

    fn label(self) -> String {
        match self {
            Self::Promote => gettext("Make Admin"),
            Self::Dismiss => gettext("Dismiss Admin"),
            Self::Remove => gettext("Remove from Group"),
        }
    }
}

/// The actions the user, with `rights`, can do with a member whose status is
/// `status`. Nobody can do anything with the owner, nor with themselves
/// (`is_me`), and an administrator can be dismissed or removed only by those
/// who may edit them, i.e. the owner and who promoted them.
pub(crate) fn member_actions(
    rights: MyRights,
    status: &ChatMemberStatus,
    is_me: bool,
) -> Vec<MemberAction> {
    if is_me {
        return Vec::new();
    }

    let mut actions = Vec::new();
    match Role::of(status) {
        Some(Role::Admin) => {
            let can_be_edited = matches!(
                status,
                ChatMemberStatus::Administrator(admin) if admin.can_be_edited
            );
            if can_be_edited && rights.promote {
                actions.push(MemberAction::Dismiss);
            }
            if can_be_edited && rights.restrict {
                actions.push(MemberAction::Remove);
            }
        }
        Some(Role::Member | Role::Restricted) => {
            if rights.promote {
                actions.push(MemberAction::Promote);
            }
            if rights.restrict {
                actions.push(MemberAction::Remove);
            }
        }
        Some(Role::Owner) | None => {}
    }
    actions
}

/// The rights given to a new administrator of a group: everything an
/// administrator does in a group, except adding other administrators, which
/// stays with the owner, and what concerns only channels.
pub(crate) fn new_admin_rights(is_forum: bool) -> ChatAdministratorRights {
    ChatAdministratorRights {
        can_manage_chat: true,
        can_change_info: true,
        can_delete_messages: true,
        can_invite_users: true,
        can_restrict_members: true,
        can_pin_messages: true,
        can_manage_topics: is_forum,
        can_manage_video_chats: true,
        ..Default::default()
    }
}

/// The status that makes a member an administrator with `rights`.
pub(crate) fn admin_status(rights: ChatAdministratorRights) -> ChatMemberStatus {
    ChatMemberStatus::Administrator(tdlib::types::ChatMemberStatusAdministrator {
        // TDLib 1.8.65 moved the title of an administrator to the tag of
        // the member.
        #[cfg(not(tdlib_1_8_65))]
        custom_title: String::new(),
        can_be_edited: true,
        rights,
    })
}

/// The status of an ordinary member, given to a dismissed administrator.
pub(crate) fn member_status() -> ChatMemberStatus {
    ChatMemberStatus::Member(Default::default())
}

/// The id of a member: of a user, or of a chat, e.g. a channel that writes
/// in the group.
pub(crate) fn sender_id(sender: &MessageSender) -> i64 {
    match sender {
        MessageSender::User(user) => user.user_id,
        MessageSender::Chat(chat) => chat.chat_id,
    }
}

/// Sorts the members of a basic group, which come all at once in no order,
/// as Telegram shows them: the owner, the administrators, and the others.
pub(crate) fn sort_members(members: &mut [tdlib::types::ChatMember]) {
    members.sort_by_key(|member| Role::of(&member.status).unwrap_or(Role::Restricted));
}

/// A row of a member of the group: their avatar, name, online status and
/// role, and a menu of the `actions` the user can do with them, which calls
/// `on_action` with the one chosen.
pub(super) fn member_row(
    session: &model::ClientStateSession,
    member: &tdlib::types::ChatMember,
    actions: &[MemberAction],
    on_action: Rc<dyn Fn(MemberAction)>,
) -> Option<adw::ActionRow> {
    let role = Role::of(&member.status)?;

    let row = adw::ActionRow::builder()
        .activatable(true)
        .title_lines(1)
        .subtitle_lines(1)
        .use_markup(false)
        .build();
    row.add_css_class("member");

    let avatar: ui::Avatar = glib::Object::builder().property("size", 40).build();
    row.add_prefix(&avatar);

    match &member.member_id {
        MessageSender::User(sender) => {
            let user = session.user_or_fetch(sender.user_id);
            avatar.set_property("item", &user);
            expressions::user_display_name(&gtk::ObjectExpression::new(&user).upcast()).bind(
                &row,
                "title",
                None::<&glib::Object>,
            );
            if let tdlib::enums::UserType::Bot(_) = user.user_type().0 {
                row.set_subtitle(&gettext("bot"));
            } else {
                model::User::this_expression("status")
                    .chain_closure::<String>(closure!(
                        |_: model::User, status: model::BoxedUserStatus| {
                            strings::user_status(&status.0)
                        }
                    ))
                    .bind(&row, "subtitle", Some(&user));
            }
        }
        MessageSender::Chat(sender) => {
            let chat = session.try_chat(sender.chat_id)?;
            avatar.set_property("item", &chat);
            row.set_title(&chat.title());
        }
    }

    if let Some(label) = role.label() {
        let label = gtk::Label::builder()
            .label(label)
            .valign(gtk::Align::Center)
            .css_classes(["dim-label", "caption", "member-role"])
            .build();
        row.add_suffix(&label);
    }

    if !actions.is_empty() {
        let group = gio::SimpleActionGroup::new();
        let menu = gio::Menu::new();
        for action in actions.iter().copied() {
            let simple = gio::SimpleAction::new(action.name(), None);
            let on_action = on_action.clone();
            simple.connect_activate(move |_, _| on_action(action));
            group.add_action(&simple);
            menu.append(
                Some(&action.label()),
                Some(&format!("member.{}", action.name())),
            );
        }
        row.insert_action_group("member", Some(&group));

        let button = gtk::MenuButton::builder()
            .icon_name("view-more-symbolic")
            .menu_model(&menu)
            .valign(gtk::Align::Center)
            .tooltip_text(gettext("Manage Member"))
            .css_classes(["flat"])
            .build();
        row.add_suffix(&button);
    }

    Some(row)
}

/// Whether the row of a member matches `query`, in lower case, in their name.
pub(super) fn row_matches(row: &gtk::ListBoxRow, query: &str) -> bool {
    query.is_empty()
        || row
            .downcast_ref::<adw::PreferencesRow>()
            .is_some_and(|row| row.title().to_lowercase().contains(query))
}

#[cfg(test)]
mod tests {
    use tdlib::types::ChatMemberStatusAdministrator;
    use tdlib::types::ChatMemberStatusCreator;
    use tdlib::types::ChatMemberStatusRestricted;

    use super::*;

    fn creator() -> ChatMemberStatus {
        ChatMemberStatus::Creator(ChatMemberStatusCreator {
            is_member: true,
            ..Default::default()
        })
    }

    fn admin(can_be_edited: bool, rights: ChatAdministratorRights) -> ChatMemberStatus {
        ChatMemberStatus::Administrator(ChatMemberStatusAdministrator {
            #[cfg(not(tdlib_1_8_65))]
            custom_title: String::new(),
            can_be_edited,
            rights,
        })
    }

    fn restricted(is_member: bool) -> ChatMemberStatus {
        ChatMemberStatus::Restricted(ChatMemberStatusRestricted {
            is_member,
            ..Default::default()
        })
    }

    fn all_rights() -> MyRights {
        MyRights {
            promote: true,
            restrict: true,
            invite: true,
            manage_links: true,
            owner: true,
        }
    }

    #[test]
    fn roles() {
        assert_eq!(Role::of(&creator()), Some(Role::Owner));
        assert_eq!(
            Role::of(&admin(false, Default::default())),
            Some(Role::Admin)
        );
        assert_eq!(Role::of(&member_status()), Some(Role::Member));
        assert_eq!(Role::of(&restricted(true)), Some(Role::Restricted));
        // Who is not in the group is not listed.
        assert_eq!(Role::of(&restricted(false)), None);
        assert_eq!(Role::of(&ChatMemberStatus::Left), None);
        assert_eq!(
            Role::of(&ChatMemberStatus::Creator(Default::default())),
            None
        );
        assert_eq!(Role::Member.label(), None);
    }

    #[test]
    fn rights_of_the_owner_and_of_admins() {
        let permissions = ChatPermissions::default();
        assert_eq!(MyRights::new(&creator(), &permissions), all_rights());

        let rights = ChatAdministratorRights {
            can_restrict_members: true,
            ..Default::default()
        };
        let mine = MyRights::new(&admin(false, rights), &permissions);
        assert_eq!(
            mine,
            MyRights {
                restrict: true,
                ..Default::default()
            }
        );
        assert!(mine.is_admin());
        // Only the owner makes the group public or private.
        let mine = MyRights::new(&admin(true, new_admin_rights(false)), &permissions);
        assert!(!mine.owner);
    }

    #[test]
    fn usernames_are_taken_from_links() {
        for text in [
            "paper_plane",
            " @paper_plane ",
            "t.me/paper_plane",
            "https://t.me/paper_plane/",
            "https://telegram.me/paper_plane",
        ] {
            assert_eq!(parse_username(text), "paper_plane", "{text:?}");
        }
        // An empty link makes the group private.
        assert_eq!(parse_username("  "), "");
        assert_eq!(parse_username("@"), "");
    }

    #[test]
    fn only_a_free_username_is_accepted() {
        assert_eq!(username_problem(&CheckChatUsernameResult::Ok), None);
        for result in [
            CheckChatUsernameResult::UsernameInvalid,
            CheckChatUsernameResult::UsernameOccupied,
            CheckChatUsernameResult::UsernamePurchasable,
            CheckChatUsernameResult::PublicChatsTooMany,
            CheckChatUsernameResult::PublicGroupsUnavailable,
        ] {
            assert!(username_problem(&result).is_some(), "{result:?}");
        }
    }

    #[test]
    fn members_may_only_invite_if_the_group_allows_it() {
        let mut permissions = ChatPermissions::default();
        let mine = MyRights::new(&member_status(), &permissions);
        assert_eq!(mine, MyRights::default());
        assert!(!mine.is_admin());

        permissions.can_invite_users = true;
        let mine = MyRights::new(&member_status(), &permissions);
        assert!(mine.invite);
        assert!(!mine.manage_links);
        assert!(!mine.is_admin());

        assert_eq!(
            MyRights::new(&ChatMemberStatus::Left, &permissions),
            MyRights::default()
        );
    }

    #[test]
    fn actions_on_members() {
        use MemberAction::*;

        let owner = all_rights();
        assert_eq!(
            member_actions(owner, &member_status(), false),
            [Promote, Remove]
        );
        assert_eq!(
            member_actions(owner, &restricted(true), false),
            [Promote, Remove]
        );
        assert_eq!(
            member_actions(owner, &admin(true, Default::default()), false),
            [Dismiss, Remove]
        );
        // An admin promoted by somebody else.
        assert!(member_actions(owner, &admin(false, Default::default()), false).is_empty());
        // Nobody touches the owner, nor themselves.
        assert!(member_actions(owner, &creator(), false).is_empty());
        assert!(member_actions(owner, &member_status(), true).is_empty());
        assert!(member_actions(owner, &ChatMemberStatus::Left, false).is_empty());

        let moderator = MyRights {
            restrict: true,
            ..Default::default()
        };
        assert_eq!(member_actions(moderator, &member_status(), false), [Remove]);
        assert!(member_actions(MyRights::default(), &member_status(), false).is_empty());
    }

    #[test]
    fn new_admins_cannot_promote() {
        let rights = new_admin_rights(false);
        assert!(rights.can_restrict_members && rights.can_invite_users);
        assert!(!rights.can_promote_members);
        assert!(!rights.can_manage_topics);
        assert!(!rights.is_anonymous);
        assert!(new_admin_rights(true).can_manage_topics);
        assert!(matches!(
            admin_status(rights),
            ChatMemberStatus::Administrator(admin) if admin.rights.can_delete_messages
        ));
    }

    #[test]
    fn the_owner_comes_first() {
        let member = |id, status| tdlib::types::ChatMember {
            member_id: MessageSender::User(tdlib::types::MessageSenderUser { user_id: id }),
            #[cfg(tdlib_1_8_71)]
            tag: String::new(),
            inviter_user_id: 0,
            joined_chat_date: 0,
            status,
        };
        let mut members = vec![
            member(1, member_status()),
            member(2, admin(true, Default::default())),
            member(3, creator()),
        ];
        sort_members(&mut members);
        let ids: Vec<_> = members.iter().map(|m| sender_id(&m.member_id)).collect();
        assert_eq!(ids, [3, 2, 1]);
    }
}
