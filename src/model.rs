//! Plain data passed between the network thread and the UI.

use std::{path::PathBuf, sync::Arc};

use grammers_client::media::{ChatPhoto, Media, PhotoSize};

use crate::{image::Pixels, vault::Settings};

/// Bot-API style dialog id: unique across users, groups and channels.
pub type ChatId = i64;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Saved,
    User,
    Group,
    Channel,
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

#[derive(Clone, Debug)]
pub struct Entity {
    /// UTF-16 offsets, as used by both Telegram and DirectWrite.
    pub start: u32,
    pub len: u32,
    pub style: Style,
}

#[derive(Clone, Debug)]
pub enum ImageSrc {
    Avatar(ChatPhoto),
    Size(PhotoSize),
    Full(Arc<Media>),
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
    pub media: Arc<Media>,
}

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

pub enum Cmd {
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
    React {
        chat: ChatId,
        id: i32,
        emoji: String,
    },
    Read(ChatId),
    Typing(ChatId),
    Presence(bool),
    Image {
        key: u64,
        src: ImageSrc,
        side: u32,
    },
    Save {
        media: Arc<Media>,
        name: String,
    },
    Sponsored(ChatId),
    SponsoredSeen(Vec<u8>),
    SponsoredClicked(Vec<u8>),
    LockDown,
    Devices,
    EndDevice(i64),
}

pub enum Ev {
    Link(Link),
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
