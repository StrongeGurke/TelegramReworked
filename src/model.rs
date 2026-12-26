//! Plain data passed between the network thread and the UI.

use std::{path::PathBuf, sync::Arc};

use grammers_client::media::{ChatPhoto, Media, PhotoSize};

use crate::{audio::Voice, image::Pixels, player::Clip, secret, vault::Settings};

/// Bot-API style dialog id: unique across users, groups and channels.
pub type ChatId = i64;

/// Secret chats are not part of that numbering: theirs start here.
pub const SECRET: ChatId = 1 << 50;

pub fn secret_id(id: i32) -> ChatId {
    SECRET + id as u32 as i64
}

/// The user id an account belongs to. 0 while somebody is still logging in.
pub type AccountId = i64;

/// For whatever is not about one account in particular.
pub const HERE: AccountId = -1;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Saved,
    User,
    Group,
    Channel,
    /// End-to-end encrypted, only on this PC.
    Secret,
}

#[derive(Clone, Debug)]
pub struct Chat {
    pub id: ChatId,
    pub kind: Kind,
    pub name: String,
    pub username: Option<String>,
    pub preview: String,
    pub date: i64,
    pub unread: i32,
    pub pinned: bool,
    pub archived: bool,
    pub muted: bool,
    pub can_send: bool,
    pub status: String,
    pub bot: bool,
    /// We may change its name and remove people.
    pub admin: bool,
    /// Readable, but we are not in it.
    pub left: bool,
    /// Newest outgoing message the other side has read.
    pub read_out: i32,
    /// Newest message, so that nothing is counted twice after a reconnect.
    pub last: i32,
    pub photo: Option<ChatPhoto>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Style {
    Bold,
    Italic,
    Underline,
    Strike,
    Code,
    Spoiler,
    /// `Some(url)` when the target differs from the visible text.
    Link(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entity {
    /// UTF-16 offsets, as used by both Telegram and DirectWrite.
    pub start: u32,
    pub len: u32,
    pub style: Style,
}

/// Where a file comes from.
#[derive(Clone, Debug)]
pub enum Source {
    Cloud(Arc<Media>),
    Secret(Arc<secret::File>),
}

#[derive(Clone, Debug)]
pub enum ImageSrc {
    Avatar(ChatPhoto),
    Size(PhotoSize),
    Full(Source),
    /// Came with the message.
    Here(Arc<Vec<u8>>),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum MediaKind {
    Photo,
    Sticker,
    Video,
    File,
}

#[derive(Clone, Debug)]
pub struct Attachment {
    pub kind: MediaKind,
    pub id: i64,
    pub w: i32,
    pub h: i32,
    pub title: String,
    pub detail: String,
    pub image: Option<ImageSrc>,
    pub media: Source,
    /// GIFs and animated stickers.
    pub moves: bool,
    /// Length in seconds of what can be played, 0 for everything else.
    pub secs: i32,
    pub size: usize,
    /// How loud a voice message is along the way, from 0 to 31.
    pub wave: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct Answer {
    pub text: String,
    pub option: Vec<u8>,
    pub voters: i32,
    pub chosen: bool,
    /// Quizzes only, and only after an answer.
    pub correct: bool,
    /// Ticked but not sent yet, where several answers are allowed.
    pub picked: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Poll {
    pub id: i64,
    pub answers: Vec<Answer>,
    pub total: i32,
    pub closed: bool,
    pub multiple: bool,
    pub quiz: bool,
    pub anonymous: bool,
    pub solution: String,
}

impl Poll {
    pub fn voted(&self) -> bool {
        self.answers.iter().any(|a| a.chosen)
    }
}

/// What a button under a message does.
#[derive(Clone, Debug, PartialEq)]
pub enum Press {
    Url(String),
    Data(Vec<u8>),
    Copy(String),
    /// Needs something only official apps have.
    Unsupported,
}

pub type Buttons = Vec<Vec<(String, Press)>>;

#[derive(Clone, Debug, Default)]
pub struct Msg {
    pub id: i32,
    pub out: bool,
    /// Sent "without sound".
    pub silent: bool,
    pub service: bool,
    pub sender: String,
    pub sender_id: ChatId,
    pub text: String,
    pub entities: Vec<Entity>,
    pub date: i64,
    pub edited: bool,
    pub reply_to: Option<i32>,
    pub forwarded: Option<String>,
    pub media: Option<Attachment>,
    /// Title and description of a link preview Telegram attached.
    pub web: Option<String>,
    pub views: Option<i32>,
    pub reactions: String,
    /// The chat forbids copying and saving.
    pub protected: bool,
    pub buttons: Buttons,
    /// Its question is the text of the message.
    pub poll: Option<Box<Poll>>,
    /// Answers a bot offers. `Some(empty)` takes them away again.
    pub keyboard: Option<Vec<Vec<String>>>,
    /// Seconds until a secret message disappears after it was read.
    pub ttl: i32,
}

#[derive(Clone, Debug)]
pub struct Device {
    pub hash: i64,
    pub current: bool,
    pub name: String,
    pub place: String,
}

#[derive(Clone, Debug)]
pub struct Sponsored {
    pub id: Vec<u8>,
    pub title: String,
    pub text: String,
    pub button: String,
    pub url: String,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Link {
    Offline,
    Connecting,
    Online,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub id: ChatId,
    pub name: String,
    /// Owner, admin or empty.
    pub role: &'static str,
    pub bot: bool,
}

/// Everything worth knowing about a chat.
#[derive(Clone, Debug, Default)]
pub struct About {
    pub chat: ChatId,
    pub text: String,
    pub phone: String,
    pub link: String,
    pub people: Vec<Person>,
    pub count: i32,
    pub blocked: bool,
    pub contact: bool,
    /// Seconds after which new messages delete themselves.
    pub ttl: i32,
    pub commands: Vec<(String, String)>,
    /// Secret chats: what both people compare.
    pub key: Option<[u8; 36]>,
}

/// The logged-in person.
#[derive(Clone, Debug, Default)]
pub struct Profile {
    pub first: String,
    pub last: String,
    pub username: String,
    pub bio: String,
    pub phone: String,
    pub photo: Option<ChatPhoto>,
    /// Whether two-step verification is on.
    pub password: bool,
    /// Months without a login until Telegram deletes the account.
    pub months: i32,
}

/// One of the accounts on this PC.
#[derive(Clone, Debug, PartialEq)]
pub struct Login {
    pub id: AccountId,
    pub name: String,
}

/// Who may see something: `RULES` lists the things.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Who {
    Everybody,
    Contacts,
    Nobody,
}

/// What Telegram lets an account decide about itself.
pub const RULES: [&str; 11] = [
    "Phone number",
    "Found by phone number",
    "Last seen and online",
    "Profile photo",
    "Bio",
    "Birthday",
    "Link in forwarded messages",
    "Calls",
    "Peer-to-peer calls",
    "Adding to groups",
    "Messages from strangers",
];

/// Privacy settings of the account itself, as Telegram enforces them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rules {
    /// One for each of `RULES`.
    pub who: Vec<Option<Who>>,
    /// Strangers land muted in the archive.
    pub archive_strangers: bool,
    pub hide_read_time: bool,
    /// Suggest the people written to most.
    pub top_people: bool,
    /// Seconds after which messages in new chats delete themselves.
    pub ttl: i32,
}

/// One thing to change about a chat.
#[derive(Clone, Debug, PartialEq)]
pub enum Tweak {
    Pin(bool),
    Archive(bool),
    /// Until when, 0 for not at all.
    Mute(i32),
    Unread(bool),
    Block(bool),
    Contact(bool),
    Ttl(i32),
    Title(String),
    Text(String),
    /// Remove the messages: only here, or for the other person too.
    Clear {
        both: bool,
    },
    Leave {
        delete: bool,
    },
    Kick(ChatId),
    Invite,
    Join,
}

/// One thing to change about the account.
#[derive(Clone, Debug, PartialEq)]
pub enum Own {
    Name(String, String),
    Bio(String),
    Username(String),
    Photo(PathBuf),
    NoPhoto,
    Months(i32),
}

pub enum Cmd {
    /// Look for a proxy on this PC and for a VPN.
    Probe,
    Stories,
    StorySeen {
        peer: ChatId,
        id: i32,
    },
    // For the whole app
    /// Connect this account and show it.
    Use(AccountId),
    /// Log in to one more account.
    Add,
    /// Changed our mind about that.
    DropNew,
    Unlock(String),
    /// Current passcode, then the new one.
    Passcode {
        old: String,
        new: Option<String>,
    },
    CheckUpdate {
        asked: bool,
    },
    Update(Box<crate::update::Release>),
    /// Connect using these settings (also used after settings change).
    Start(Settings),
    Configure(Settings),
    /// Set up an API key for this phone number, then log in with it.
    Setup(String),
    SetupCode(String),
    Qr,
    Phone(String),
    Code(String),
    Password(String),
    LogOut,
    Sleep,
    Wake,
    Quit,
    MoreChats,
    Search(String),
    History {
        chat: ChatId,
        before: i32,
    },
    Send {
        chat: ChatId,
        tmp: i32,
        text: String,
        reply: Option<i32>,
    },
    SendVoice {
        chat: ChatId,
        voice: Voice,
        reply: Option<i32>,
    },
    SendFile {
        chat: ChatId,
        path: PathBuf,
    },
    Edit {
        chat: ChatId,
        id: i32,
        text: String,
    },
    Delete {
        chat: ChatId,
        id: i32,
    },
    Vote {
        chat: ChatId,
        id: i32,
        options: Vec<Vec<u8>>,
    },
    NewPoll {
        chat: ChatId,
        question: String,
        answers: Vec<String>,
        multiple: bool,
    },
    React {
        chat: ChatId,
        id: i32,
        emoji: String,
    },
    Read(ChatId),
    Typing(ChatId),
    Tweak(ChatId, Tweak),
    About(ChatId),
    /// Open the chat with somebody seen before.
    Show(ChatId),
    /// A new group or channel.
    Create {
        title: String,
        channel: bool,
    },
    /// An invite link or a public name.
    Join(String),
    Press {
        chat: ChatId,
        id: i32,
        data: Vec<u8>,
    },
    Forward {
        from: ChatId,
        ids: Vec<i32>,
        to: ChatId,
    },
    PinMsg {
        chat: ChatId,
        id: i32,
    },
    Find {
        chat: ChatId,
        text: String,
    },
    Profile,
    Own(Own),
    Rules,
    Rule(usize, Who),
    /// Archive strangers, hide read time, suggest people, auto-delete.
    Global(Rules),
    Blocked,
    Webs,
    EndWeb(i64),
    EndDevices,
    /// Start an encrypted chat with this person.
    Secret(ChatId),
    Presence(bool),
    Image {
        key: u64,
        src: ImageSrc,
        /// The message it belongs to, to renew an expired reference.
        from: Option<(ChatId, i32)>,
        side: u32,
    },
    /// Something that moves or makes a sound.
    Clip {
        key: u64,
        src: Source,
        from: (ChatId, i32),
        side: u32,
        /// Play it once, with its sound, instead of for ever.
        once: bool,
    },
    Save {
        media: Source,
        name: String,
        from: (ChatId, i32),
    },
    Sponsored(ChatId),
    SponsoredSeen(Vec<u8>),
    SponsoredClicked(Vec<u8>),
    LockDown,
    Devices,
    EndDevice(i64),
}

pub enum Ev {
    Probed {
        proxy: Option<String>,
        vpn: Option<String>,
    },
    Stories(Vec<crate::stories::Story>),
    Link(Link),
    /// All accounts on this PC, and the one to show.
    Accounts(Vec<Login>, AccountId),
    /// The new login turned out to be this account.
    Is(AccountId),
    /// The account is gone from this PC.
    Gone,
    /// Waiting for the passcode. `true`: the last one was wrong.
    Locked(bool),
    Unlocked,
    /// The passcode was set or removed, or the current one was wrong.
    PasscodeSet(Result<bool, &'static str>),
    Release(Box<crate::update::Release>),
    /// Nothing newer.
    UpToDate,
    /// GitHub could not be reached, perhaps because the PC has only just started.
    CheckLater,
    // Login steps
    NeedApi,
    NeedSetupCode,
    /// The key that was just set up.
    Key(i32, String),
    NeedLogin,
    Qr(String),
    NeedCode,
    NeedPassword(String),
    Ready {
        name: String,
    },
    // Data
    Chats {
        list: Vec<Chat>,
        reset: bool,
        more: bool,
    },
    Found(Vec<Chat>),
    History {
        chat: ChatId,
        before: i32,
        list: Vec<Msg>,
        more: bool,
    },
    New {
        chat: Chat,
        msg: Msg,
    },
    Edited {
        chat: ChatId,
        msg: Msg,
    },
    /// A voice message that could not be sent.
    VoiceBack {
        chat: ChatId,
        voice: Voice,
    },
    Sent {
        chat: ChatId,
        tmp: i32,
        msg: Msg,
    },
    SendFailed {
        chat: ChatId,
        tmp: i32,
    },
    /// `chat` is `None` for private chats and basic groups, where ids are global.
    Deleted {
        chat: Option<ChatId>,
        ids: Vec<i32>,
    },
    /// New numbers for a poll, wherever it is shown.
    Poll {
        id: i64,
        results: Box<grammers_tl_types::types::PollResults>,
        closed: Option<bool>,
    },
    Reactions {
        chat: ChatId,
        id: i32,
        text: String,
    },
    ReadIn {
        chat: ChatId,
        unread: i32,
    },
    ReadOut {
        chat: ChatId,
        max: i32,
    },
    Muted {
        chat: ChatId,
        on: bool,
    },
    Pinned {
        chat: ChatId,
        on: bool,
    },
    Archived {
        chat: ChatId,
        on: bool,
    },
    /// Not in the list any more.
    ChatGone(ChatId),
    /// Its messages are gone.
    Cleared(ChatId),
    /// Open this chat now.
    Show(Box<Chat>),
    /// Something about a chat in the list changed.
    Changed(Box<Chat>),
    About(Box<About>),
    Results {
        chat: ChatId,
        list: Vec<Msg>,
    },
    Profile(Box<Profile>),
    Rules(Box<Rules>),
    Blocked(Vec<Person>),
    Webs(Vec<Device>),
    Url(String),
    Clip {
        key: u64,
        clip: Option<Box<Clip>>,
    },
    Typing(ChatId),
    Status {
        chat: ChatId,
        text: String,
    },
    Image {
        key: u64,
        pixels: Option<Pixels>,
    },
    Progress {
        name: String,
        percent: u8,
    },
    Saved(PathBuf),
    Sponsored {
        chat: ChatId,
        ad: Option<Sponsored>,
    },
    Devices(Vec<Device>),
    Info(String),
    Error(String),
    /// A file picked in the (off-thread) open dialog.
    Picked(PathBuf),
}
