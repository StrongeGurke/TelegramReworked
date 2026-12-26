//! Network thread. Everything here is event driven: no polling, no prefetching.
//! In sleep mode the connection is closed and the thread blocks on its channel.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    io,
    num::NonZeroU32,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, mpsc::Sender},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use grammers_client::{
    Client, InvocationError, SenderPool, SignInError,
    client::{DialogIter, LoginToken, PasswordToken},
    media::{Downloadable, Media, PhotoSize, Uploaded},
    message::{InputMessage, Message},
    peer::{Peer, User},
    sender::{AutoSleep, ConnectionParams, SenderPoolHandle, UpdatesConfiguration},
    tl,
    update::Update,
};
use grammers_mtproto::transport::{Intermediate, Obfuscated};
use grammers_session::{
    BoxFuture, Session, SessionData,
    types::{ChannelState, DcOption, PeerAuth, PeerId, PeerInfo, PeerRef, UpdateState, UpdatesState},
    updates::UpdatesLike,
};
use tokio::{sync::mpsc, task::AbortHandle, time::timeout};

use crate::{
    files, image,
    model::*,
    portal::Portal,
    vault::{Account, DcKey, Vault},
};

type Res<T = ()> = Result<T, InvocationError>;

const PAGE: usize = 40;
const MAX_IMAGE: usize = 12 << 20;

// ---------------------------------------------------------------- session

/// In-memory session. Only the bare minimum is exported to the vault.
#[derive(Default)]
struct Store(Mutex<(SessionData, Option<i64>)>);

impl Store {
    fn new(account: Option<&Account>) -> Self {
        let mut data = SessionData::default();
        let Some(a) = account else { return Self(Mutex::new((data, None))) };
        data.home_dc = a.home_dc;
        for k in &a.keys {
            if let (std::net::SocketAddr::V4(ipv4), std::net::SocketAddr::V6(ipv6)) = (k.v4, k.v6) {
                data.dc_options.insert(k.id, DcOption { id: k.id, ipv4, ipv6, auth_key: Some(k.key) });
            }
        }
        let me = PeerInfo::User { id: a.user.0, auth: Some(PeerAuth::from_hash(a.user.1)), bot: Some(false), is_self: Some(true) };
        data.peer_infos.insert(me.id(), me);
        Self(Mutex::new((data, Some(a.user.0))))
    }

    fn account(&self) -> Option<Account> {
        let g = self.0.lock().unwrap();
        let me = g.1?;
        let hash = g.0.peer_infos.get(&PeerId::user(me)?)?.auth()?.hash();
        let keys = g.0.dc_options.values();
        let keys = keys.filter_map(|d| Some(DcKey { id: d.id, v4: d.ipv4.into(), v6: d.ipv6.into(), key: d.auth_key? }));
        Some(Account { home_dc: g.0.home_dc, user: (me, hash), keys: keys.collect() })
    }
}

type Never = std::convert::Infallible;

impl Session for Store {
    type Error = Never;

    fn home_dc_id(&self) -> Result<i32, Never> {
        Ok(self.0.lock().unwrap().0.home_dc)
    }

    fn set_home_dc_id(&self, id: i32) -> BoxFuture<'_, Result<(), Never>> {
        self.0.lock().unwrap().0.home_dc = id;
        Box::pin(async { Ok(()) })
    }

    fn dc_option(&self, id: i32) -> Result<Option<DcOption>, Never> {
        Ok(self.0.lock().unwrap().0.dc_options.get(&id).cloned())
    }

    fn set_dc_option(&self, dc: &DcOption) -> BoxFuture<'_, Result<(), Never>> {
        self.0.lock().unwrap().0.dc_options.insert(dc.id, dc.clone());
        Box::pin(async { Ok(()) })
    }

    fn peer(&self, id: PeerId) -> BoxFuture<'_, Result<Option<PeerInfo>, Never>> {
        let g = self.0.lock().unwrap();
        let id = if id == PeerId::self_user() { g.1.and_then(PeerId::user) } else { Some(id) };
        let info = id.and_then(|id| g.0.peer_infos.get(&id).cloned());
        Box::pin(async { Ok(info) })
    }

    fn cache_peer(&self, peer: PeerInfo) -> BoxFuture<'_, Result<(), Never>> {
        let mut g = self.0.lock().unwrap();
        if let PeerInfo::User { id, is_self: Some(true), .. } = peer {
            g.1 = Some(id);
        }
        g.0.peer_infos.entry(peer.id()).or_insert_with(|| peer.clone()).extend_info(&peer);
        Box::pin(async { Ok(()) })
    }

    fn updates_state(&self) -> BoxFuture<'_, Result<UpdatesState, Never>> {
        let state = self.0.lock().unwrap().0.updates_state.clone();
        Box::pin(async { Ok(state) })
    }

    fn set_update_state(&self, update: UpdateState) -> BoxFuture<'_, Result<(), Never>> {
        let s = &mut self.0.lock().unwrap().0.updates_state;
        match update {
            UpdateState::All(all) => *s = all,
            UpdateState::Primary { pts, date, seq } => (s.pts, s.date, s.seq) = (pts, date, seq),
            UpdateState::Secondary { qts } => s.qts = qts,
            UpdateState::Channel { id, pts } => {
                s.channels.retain(|c| c.id != id);
                s.channels.push(ChannelState { id, pts });
            }
        }
        Box::pin(async { Ok(()) })
    }
}

// ---------------------------------------------------------------- thread

/// Sends events to the UI and wakes its message loop.
#[derive(Clone)]
pub struct Out {
    pub tx: Sender<Ev>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

impl Out {
    pub fn send(&self, ev: Ev) {
        if self.tx.send(ev).is_ok() {
            (self.wake)();
        }
    }
}

pub fn spawn(out: Out) -> (mpsc::UnboundedSender<Cmd>, std::thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let thread = std::thread::Builder::new().name("net".into()).spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(4)
            .thread_keep_alive(Duration::from_secs(1))
            .build()
            .expect("tokio runtime");
        tokio::task::LocalSet::new().block_on(&rt, main(out, rx));
    });
    (tx, thread.expect("network thread"))
}

#[derive(Default)]
enum Login {
    #[default]
    None,
    Code(LoginToken),
    Password(PasswordToken),
}

#[derive(Clone, Copy, Default)]
struct Note {
    /// `None` follows the setting for all chats of its kind.
    until: Option<i32>,
    pinned: bool,
    archived: bool,
}

impl Note {
    fn of(d: &tl::types::Dialog) -> Self {
        let tl::enums::PeerNotifySettings::Settings(n) = &d.notify_settings;
        Self { until: n.mute_until, pinned: d.pinned, archived: d.folder_id == Some(1) }
    }
}

struct Net {
    out: Out,
    vault: RefCell<Vault>,
    store: RefCell<Arc<Store>>,
    client: RefCell<Option<Client>>,
    pool: RefCell<Option<SenderPoolHandle>>,
    /// Tasks that must die when the connection is torn down.
    tasks: RefCell<Vec<AbortHandle>>,
    qr: RefCell<Option<AbortHandle>>,
    updates: tokio::sync::Mutex<Option<mpsc::Receiver<UpdatesLike>>>,
    dialogs: tokio::sync::Mutex<Option<DialogIter>>,
    login: RefCell<Login>,
    portal: RefCell<Option<Portal>>,
    /// Phone number to continue with once the new key is connected.
    resume: RefCell<Option<String>>,
    peers: RefCell<HashMap<ChatId, PeerRef>>,
    /// What the server says about muting, pinning and archiving each chat.
    notes: RefCell<HashMap<ChatId, Note>>,
    mute_defaults: Cell<[bool; 3]>,
    downloads: tokio::sync::Semaphore,
}

async fn main(out: Out, mut rx: mpsc::UnboundedReceiver<Cmd>) {
    let net = Rc::new(Net {
        out,
        vault: Default::default(),
        store: Default::default(),
        client: Default::default(),
        pool: Default::default(),
        tasks: Default::default(),
        qr: Default::default(),
        updates: Default::default(),
        dialogs: Default::default(),
        login: Default::default(),
        portal: Default::default(),
        resume: Default::default(),
        peers: Default::default(),
        notes: Default::default(),
        mute_defaults: Default::default(),
        downloads: tokio::sync::Semaphore::new(4),
    });
    while let Some(cmd) = rx.recv().await {
        match cmd {
            Cmd::Quit => break,
            Cmd::Sleep => {
                net.goodbye().await;
                net.disconnect();
            }
            Cmd::Wake => net.connect(),
            Cmd::Start(settings) => {
                net.disconnect();
                let mut vault = Vault::load();
                vault.settings = settings;
                *net.store.borrow_mut() = Arc::new(Store::new(vault.account.as_ref()));
                *net.vault.borrow_mut() = vault;
                net.save();
                net.connect();
            }
            Cmd::Configure(settings) => {
                let old = std::mem::replace(&mut net.vault.borrow_mut().settings, settings);
                net.save();
                if old.proxy != net.vault.borrow().settings.proxy && net.client.borrow().is_some() {
                    net.disconnect();
                    net.connect();
                }
            }
            cmd => net.run(cmd),
        }
    }
    net.goodbye().await;
    net.disconnect();
}

impl Net {
    fn save(&self) {
        let mut vault = self.vault.borrow_mut();
        if let Some(account) = self.store.borrow().account() {
            vault.account = Some(account);
        }
        if let Err(e) = vault.save() {
            self.out.send(Ev::Error(format!("Could not save settings: {e}")));
        }
    }

    fn client(&self) -> Res<Client> {
        self.client.borrow().clone().ok_or(InvocationError::Dropped("not connected"))
    }

    fn key(&self) -> Res<(i32, String)> {
        self.vault.borrow().settings.key().ok_or(InvocationError::Dropped("no API key"))
    }

    fn peer(&self, id: ChatId) -> Res<PeerRef> {
        self.peers.borrow().get(&id).copied().ok_or(InvocationError::Dropped("unknown chat"))
    }

    fn connect(self: &Rc<Self>) {
        if self.client.borrow().is_some() {
            return;
        }
        let settings = self.vault.borrow().settings.clone();
        let Some((api_id, _)) = settings.key() else { return self.out.send(Ev::NeedApi) };
        self.out.send(Ev::Link(Link::Connecting));
        let params = ConnectionParams {
            // Say as little as possible about this machine.
            device_model: "Desktop".into(),
            system_version: "Windows".into(),
            app_version: env!("CARGO_PKG_VERSION").into(),
            system_lang_code: "en".into(),
            lang_code: "en".into(),
            proxy_url: (!settings.proxy.is_empty()).then(|| format!("socks5://{}", settings.proxy)),
            transport: Box::new(|| Box::new(Obfuscated::new(Intermediate::new()))),
            retry_policy: Box::new(AutoSleep {
                tries: NonZeroU32::MIN,
                threshold: Duration::from_secs(20),
                io_errors_as_flood_of: Some(Duration::from_secs(1)),
            }),
            ..Default::default()
        };
        let pool = SenderPool::with_configuration(self.store.borrow().clone(), api_id, params);
        *self.pool.borrow_mut() = Some(pool.handle.thin.clone());
        let client = Client::new(pool.handle);
        self.track(tokio::task::spawn_local(pool.runner.run()).abort_handle());
        *self.client.borrow_mut() = Some(client);
        let net = self.clone();
        self.guard(async move {
            *net.updates.lock().await = Some(pool.updates);
            if net.store.borrow().account().is_some() {
                return net.boot().await;
            }
            // Reaching a datacenter proves the connection before asking for a login.
            net.client()?.invoke(&tl::functions::help::GetNearestDc {}).await?;
            net.out.send(Ev::Link(Link::Online));
            let Some(phone) = net.resume.take() else {
                net.out.send(Ev::NeedLogin);
                return Ok(());
            };
            let result = net.request_code(&phone).await;
            if result.is_err() {
                net.out.send(Ev::NeedLogin);
            }
            result
        });
    }

    fn disconnect(&self) {
        let Some(client) = self.client.borrow_mut().take() else { return };
        client.disconnect();
        if let Some(qr) = self.qr.borrow_mut().take() {
            qr.abort();
        }
        for t in self.tasks.borrow_mut().drain(..) {
            t.abort();
        }
        if let Ok(mut d) = self.dialogs.try_lock() {
            *d = None;
        }
        if self.store.borrow().account().is_some() {
            self.save();
        }
        self.out.send(Ev::Link(Link::Offline));
    }

    /// Tell Telegram we are offline before hanging up, but never make anyone wait for it.
    async fn goodbye(&self) {
        let logged_in = self.store.borrow().account().is_some();
        if let (Ok(c), true) = (self.client(), logged_in) {
            let _ = timeout(Duration::from_millis(600), c.invoke(&tl::functions::account::UpdateStatus { offline: true })).await;
        }
    }

    fn track(&self, task: AbortHandle) {
        let mut tasks = self.tasks.borrow_mut();
        tasks.retain(|t| !t.is_finished());
        tasks.push(task);
    }

    /// Run a future, reporting its error (or panic) instead of dying silently.
    fn guard(self: &Rc<Self>, fut: impl Future<Output = Res> + 'static) -> AbortHandle {
        let task = tokio::task::spawn_local(fut);
        let abort = task.abort_handle();
        self.track(abort.clone());
        let net = self.clone();
        tokio::task::spawn_local(async move {
            match task.await {
                Ok(Err(e)) => net.fail(e),
                Err(e) if e.is_panic() => net.out.send(Ev::Error("Telegram sent something this client does not understand yet".into())),
                _ => {}
            }
        });
        abort
    }

    fn fail(&self, e: InvocationError) {
        match &e {
            InvocationError::Rpc(r) if r.code == 401 && !r.is("SESSION_PASSWORD_NEEDED") && self.store.borrow().account().is_some() => {
                self.forget();
                self.out.send(Ev::Error("This device was logged out".into()));
                self.out.send(Ev::NeedLogin);
            }
            // Not logged in and no way forward: let the user fix the key or the proxy.
            InvocationError::Rpc(r) if !r.name.starts_with("API_ID") => self.out.send(Ev::Error(explain(&e))),
            _ if self.store.borrow().account().is_some() => self.out.send(Ev::Error(explain(&e))),
            _ => {
                self.disconnect();
                self.out.send(Ev::NeedApi);
                self.out.send(Ev::Error(explain(&e)));
            }
        }
    }

    /// Drop every trace of the account, keep settings.
    fn forget(&self) {
        self.vault.borrow_mut().account = None;
        self.peers.borrow_mut().clear();
        self.notes.borrow_mut().clear();
        *self.store.borrow_mut() = Arc::new(Store::new(None));
        self.save();
    }

    fn run(self: &Rc<Self>, cmd: Cmd) {
        let net = self.clone();
        match cmd {
            Cmd::Qr => {
                let task = self.guard(async move { net.qr_login().await });
                if let Some(old) = self.qr.borrow_mut().replace(task) {
                    old.abort();
                }
            }
            Cmd::Phone(phone) => {
                if let Some(qr) = self.qr.borrow_mut().take() {
                    qr.abort();
                }
                self.guard(async move { net.request_code(&phone).await });
            }
            Cmd::Setup(phone) => {
                let proxy = self.vault.borrow().settings.proxy.clone();
                tokio::task::spawn_local(async move {
                    match tokio::task::spawn_blocking(move || Portal::start(&proxy, &phone)).await {
                        Ok(Ok(portal)) => {
                            *net.portal.borrow_mut() = Some(portal);
                            net.out.send(Ev::NeedSetupCode);
                        }
                        Ok(Err(why)) => net.out.send(Ev::Error(why)),
                        Err(_) => net.out.send(Ev::Error("The setup failed unexpectedly".into())),
                    }
                });
            }
            Cmd::SetupCode(code) => {
                let Some(mut portal) = self.portal.borrow_mut().take() else { return };
                tokio::task::spawn_local(async move {
                    let work = move || {
                        let key = portal.finish(&code);
                        (portal, key)
                    };
                    match tokio::task::spawn_blocking(work).await {
                        Ok((portal, Ok((id, hash)))) => {
                            {
                                let s = &mut net.vault.borrow_mut().settings;
                                (s.api_id, s.api_hash) = (id, hash.clone());
                            }
                            net.save();
                            net.out.send(Ev::Key(id, hash));
                            *net.resume.borrow_mut() = Some(portal.phone);
                            net.connect();
                        }
                        Ok((portal, Err(why))) => {
                            *net.portal.borrow_mut() = Some(portal);
                            net.out.send(Ev::Error(why));
                        }
                        Err(_) => net.out.send(Ev::Error("The setup failed unexpectedly".into())),
                    }
                });
            }
            Cmd::LogOut => {
                self.guard(async move {
                    // Revoke on the server first; the local key is wiped either way.
                    let result = match net.client() {
                        Ok(c) => c.sign_out().await.map(drop),
                        Err(e) => Err(e),
                    };
                    net.forget();
                    if result.is_err() {
                        net.out.send(Ev::Error("Local data wiped, but Telegram could not be reached. End this session from another device.".into()));
                    }
                    let again = net.clone();
                    tokio::task::spawn_local(async move {
                        again.disconnect();
                        again.connect();
                    });
                    Ok(())
                });
            }
            Cmd::Image { key, src, side } => {
                self.track(
                    tokio::task::spawn_local(async move {
                        let bytes = net.fetch_image(src).await;
                        let pixels = match bytes {
                            Ok(b) => tokio::task::spawn_blocking(move || image::decode(&b, side)).await.ok().flatten(),
                            Err(_) => None,
                        };
                        net.out.send(Ev::Image { key, pixels });
                    })
                    .abort_handle(),
                );
            }
            Cmd::Send { chat, tmp, text, reply } => {
                self.guard(async move {
                    let send = async {
                        // No link previews: asking for one tells Telegram to fetch the page.
                        let m = InputMessage::new().text(text).reply_to(reply).link_preview(false).clear_draft(true);
                        net.client()?.send_message(net.peer(chat)?, m).await
                    };
                    match send.await {
                        Ok(m) => net.out.send(Ev::Sent { chat, tmp, msg: message(&m) }),
                        Err(e) => {
                            net.out.send(Ev::SendFailed { chat, tmp });
                            return Err(e);
                        }
                    }
                    Ok(())
                });
            }
            cmd => {
                self.guard(async move { net.simple(cmd).await });
            }
        }
    }

    async fn simple(self: Rc<Self>, cmd: Cmd) -> Res {
        let c = self.client()?;
        match cmd {
            Cmd::Code(code) => {
                let Login::Code(token) = std::mem::take(&mut *self.login.borrow_mut()) else { return Ok(()) };
                let result = c.sign_in(&token, code.trim()).await;
                if matches!(result, Err(SignInError::InvalidCode)) {
                    *self.login.borrow_mut() = Login::Code(token);
                }
                self.signed_in(result).await?;
            }
            Cmd::Password(password) => {
                let Login::Password(token) = std::mem::take(&mut *self.login.borrow_mut()) else { return Ok(()) };
                let result = c.check_password(token, password).await;
                self.signed_in(result).await?;
            }
            Cmd::MoreChats => self.load_chats(false).await?,
            Cmd::Search(q) => {
                let tl::enums::contacts::Found::Found(f) = c.invoke(&tl::functions::contacts::Search { broadcasts: false, bots: false, q, limit: 20 }).await?;
                let users = f.users.into_iter().map(|u| Peer::User(User::from_raw(&c, u)));
                let chats = f.chats.into_iter().map(|x| Peer::from_raw(&c, x));
                let mut list = Vec::new();
                for p in users.chain(chats) {
                    if let Ok(Some(r)) = p.to_ref().await {
                        list.push(self.chat(&p, r).await);
                    }
                }
                self.out.send(Ev::Found(list));
            }
            Cmd::History { chat, before } => {
                let mut it = c.iter_messages(self.peer(chat)?).limit(PAGE).offset_id(before);
                let mut list = Vec::with_capacity(PAGE);
                while let Some(m) = it.next().await? {
                    list.push(message(&m));
                }
                let more = list.len() == PAGE;
                self.out.send(Ev::History { chat, before, list, more });
            }
            Cmd::SendFile { chat, path } => self.send_file(&c, chat, path).await?,
            Cmd::Edit { chat, id, text } => c.edit_message(self.peer(chat)?, id, InputMessage::new().text(text).link_preview(false)).await?,
            Cmd::Delete { chat, id } => {
                c.delete_messages(self.peer(chat)?, &[id]).await?;
                self.out.send(Ev::Deleted { chat: Some(chat), ids: vec![id] });
            }
            Cmd::React { chat, id, emoji } => c.send_reactions(self.peer(chat)?, id, emoji).await?,
            Cmd::Read(chat) => c.mark_as_read(self.peer(chat)?).await?,
            Cmd::Typing(chat) => {
                let action = tl::enums::SendMessageAction::SendMessageTypingAction;
                c.invoke(&tl::functions::messages::SetTyping { peer: self.peer(chat)?.into(), top_msg_id: None, action }).await?;
            }
            Cmd::Presence(online) => {
                if self.store.borrow().account().is_some() {
                    c.invoke(&tl::functions::account::UpdateStatus { offline: !online }).await?;
                }
            }
            Cmd::Save { media, name } => self.save_media(&c, &media, &name).await?,
            Cmd::Sponsored(chat) => {
                let r = c.invoke(&tl::functions::messages::GetSponsoredMessages { peer: self.peer(chat)?.into(), msg_id: None }).await?;
                let ad = match r {
                    tl::enums::messages::SponsoredMessages::Messages(m) => m.messages.into_iter().next().map(|m| {
                        let tl::enums::SponsoredMessage::Message(m) = m;
                        Sponsored { id: m.random_id, title: m.title, text: m.message, button: m.button_text, url: m.url }
                    }),
                    _ => None,
                };
                self.out.send(Ev::Sponsored { chat, ad });
            }
            Cmd::SponsoredSeen(random_id) => drop(c.invoke(&tl::functions::messages::ViewSponsoredMessage { random_id }).await?),
            Cmd::SponsoredClicked(random_id) => {
                c.invoke(&tl::functions::messages::ClickSponsoredMessage { media: false, fullscreen: false, random_id }).await?;
            }
            Cmd::LockDown => self.lock_down(&c).await?,
            Cmd::Devices => self.devices(&c).await?,
            Cmd::EndDevice(hash) => {
                c.invoke(&tl::functions::account::ResetAuthorization { hash }).await?;
                self.devices(&c).await?;
            }
            _ => {}
        }
        Ok(())
    }

    // ------------------------------------------------------------ login

    async fn request_code(&self, phone: &str) -> Res {
        let (_, hash) = self.key()?;
        let token = self.client()?.request_login_code(phone, &hash).await?;
        *self.login.borrow_mut() = Login::Code(token);
        self.out.send(Ev::NeedCode);
        Ok(())
    }

    async fn signed_in(self: &Rc<Self>, result: Result<User, SignInError>) -> Res {
        match result {
            Ok(_) => return self.boot().await,
            Err(SignInError::PasswordRequired(token)) => self.need_password(token),
            Err(SignInError::InvalidPassword(token)) => {
                self.need_password(token);
                self.out.send(Ev::Error("Wrong password".into()));
            }
            Err(SignInError::InvalidCode) => {
                self.out.send(Ev::NeedCode);
                self.out.send(Ev::Error("That code is not valid".into()));
            }
            Err(SignInError::SignUpRequired) => {
                self.out.send(Ev::NeedLogin);
                self.out.send(Ev::Error("No account for this number. Create one in an official app first.".into()));
            }
            Err(SignInError::Other(e)) => {
                self.out.send(Ev::NeedLogin);
                return Err(e);
            }
        }
        Ok(())
    }

    fn need_password(&self, token: PasswordToken) {
        let hint = token.hint().unwrap_or_default().to_string();
        *self.login.borrow_mut() = Login::Password(token);
        self.out.send(Ev::NeedPassword(hint));
    }

    /// QR login: the phone number never touches this machine.
    async fn qr_login(self: &Rc<Self>) -> Res {
        use tl::enums::auth::LoginToken as T;
        let c = self.client()?;
        let (api_id, api_hash) = self.key()?;
        let mut guard = self.updates.lock().await;
        loop {
            let export = tl::functions::auth::ExportLoginToken { api_id, api_hash: api_hash.clone(), except_ids: vec![] };
            let mut result = c.invoke(&export).await;
            if let Ok(T::MigrateTo(m)) = result {
                let old = self.store.borrow().home_dc_id().unwrap_or(m.dc_id);
                if let Some(pool) = &*self.pool.borrow() {
                    pool.disconnect_from_dc(old);
                }
                let store = self.store.borrow().clone();
                let _ = store.set_home_dc_id(m.dc_id).await;
                result = c.invoke(&tl::functions::auth::ImportLoginToken { token: m.token }).await;
            }
            match result {
                Ok(T::Token(t)) => {
                    self.out.send(Ev::Qr(format!("tg://login?token={}", base64url(&t.token))));
                    let left = (t.expires as i64 - now()).clamp(5, 30) as u64;
                    if let Some(rx) = guard.as_mut() {
                        let _ = timeout(Duration::from_secs(left), rx.recv()).await;
                    }
                }
                Ok(T::Success(s)) => {
                    let tl::enums::auth::Authorization::Authorization(a) = s.authorization else {
                        self.out.send(Ev::NeedLogin);
                        return Ok(());
                    };
                    let user = User::from_raw(&c, a.user);
                    let auth = user.to_ref().await.ok().flatten().map(|r| r.auth);
                    let id = user.id().bare_id_unchecked();
                    let store = self.store.borrow().clone();
                    let _ = store.cache_peer(PeerInfo::User { id, auth, bot: Some(false), is_self: Some(true) }).await;
                    drop(guard);
                    return self.boot().await;
                }
                Ok(T::MigrateTo(_)) => {}
                Err(e) if e.is("SESSION_PASSWORD_NEEDED") => {
                    let p = c.invoke(&tl::functions::account::GetPassword {}).await?;
                    self.need_password(PasswordToken::new(p.into()));
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
    }

    // ------------------------------------------------------------ main state

    /// Logged in: listen for updates, then load the first page of chats.
    async fn boot(self: &Rc<Self>) -> Res {
        self.save();
        let c = self.client()?;
        if let Some(rx) = self.updates.lock().await.take() {
            let net = self.clone();
            let client = c.clone();
            self.guard(async move { net.listen(client, rx).await });
        }
        let me = stubborn(async || c.get_me().await).await?;
        self.out.send(Ev::Link(Link::Online));
        self.out.send(Ev::Ready { name: me.full_name() });
        self.load_mute_defaults(&c).await;
        stubborn(async || self.load_chats(true).await).await
    }

    async fn load_mute_defaults(&self, c: &Client) {
        use tl::enums::InputNotifyPeer as P;
        let mut muted = [false; 3];
        for (m, peer) in muted.iter_mut().zip([P::InputNotifyUsers, P::InputNotifyChats, P::InputNotifyBroadcasts]) {
            if let Ok(tl::enums::PeerNotifySettings::Settings(s)) = c.invoke(&tl::functions::account::GetNotifySettings { peer }).await {
                *m = s.mute_until.is_some_and(|t| t as i64 > now());
            }
        }
        self.mute_defaults.set(muted);
    }

    async fn load_chats(&self, reset: bool) -> Res {
        let c = self.client()?;
        let mut guard = self.dialogs.lock().await;
        if reset {
            *guard = Some(c.iter_dialogs());
        }
        let Some(it) = guard.as_mut() else { return Ok(()) };
        let mut list = Vec::new();
        let mut more = true;
        while list.len() < 100 {
            let Some(d) = it.next().await? else {
                more = false;
                break;
            };
            let tl::enums::Dialog::Dialog(raw) = &d.raw else { continue };
            self.notes.borrow_mut().insert(d.peer.id().bot_api_dialog_id_unchecked(), Note::of(raw));
            let mut chat = self.chat(&d.peer, d.peer_ref()).await;
            chat.unread = raw.unread_count.max(raw.unread_mark as i32);
            chat.read_out = raw.read_outbox_max_id;
            if let Some(m) = &d.last_message {
                let m = message(m);
                (chat.date, chat.last) = (m.date, m.id);
                chat.preview = preview(&m, chat.kind);
            }
            list.push(chat);
        }
        if !more {
            *guard = None;
        }
        self.out.send(Ev::Chats { list, reset, more });
        Ok(())
    }

    fn muted(&self, kind: Kind, until: Option<i32>) -> bool {
        let [users, groups, channels] = self.mute_defaults.get();
        match (until, kind) {
            (Some(t), _) => t as i64 > now(),
            (None, Kind::Group) => groups,
            (None, Kind::Channel) => channels,
            (None, _) => users,
        }
    }

    async fn chat(&self, p: &Peer, r: PeerRef) -> Chat {
        let id = p.id().bot_api_dialog_id_unchecked();
        self.peers.borrow_mut().insert(id, r);
        let mut kind = Kind::Group;
        let mut name = p.name().unwrap_or("Deleted account").to_string();
        let mut status = String::new();
        let can_send;
        match p {
            Peer::User(u) => {
                kind = if u.is_self() { Kind::Saved } else { Kind::User };
                if u.is_self() {
                    name = "Saved Messages".into();
                } else if !u.full_name().is_empty() {
                    name = u.full_name();
                }
                status = if u.is_self() {
                    "Your cloud notes".into()
                } else if u.is_bot() {
                    "bot".into()
                } else {
                    last_seen(u.status())
                };
                can_send = !u.deleted();
            }
            Peer::Group(g) => {
                let banned = |b: &Option<tl::enums::ChatBannedRights>| matches!(b, Some(tl::enums::ChatBannedRights::Rights(r)) if r.send_messages);
                match &g.raw {
                    tl::enums::Chat::Chat(c) => {
                        status = members(Some(c.participants_count));
                        can_send = !c.left && !c.deactivated && (c.creator || c.admin_rights.is_some() || !banned(&c.default_banned_rights));
                    }
                    tl::enums::Chat::Channel(c) => {
                        status = members(c.participants_count);
                        let restricted = banned(&c.banned_rights) || banned(&c.default_banned_rights);
                        can_send = !(c.left && c.join_to_send) && (c.creator || c.admin_rights.is_some() || !restricted);
                    }
                    _ => can_send = false,
                }
            }
            Peer::Channel(c) => {
                kind = Kind::Channel;
                status = c.raw.participants_count.map_or("channel".into(), |n| format!("{} subscribers", thousands(n)));
                can_send = c.raw.creator || c.admin_rights().is_some_and(|r| r.post_messages);
            }
            Peer::Community(_) => can_send = false,
        }
        let note = self.notes.borrow().get(&id).copied().unwrap_or_default();
        Chat {
            id,
            kind,
            name,
            username: p.username().map(Into::into),
            preview: String::new(),
            date: 0,
            unread: 0,
            pinned: note.pinned,
            archived: note.archived,
            muted: self.muted(kind, note.until),
            can_send,
            status,
            read_out: 0,
            last: 0,
            photo: if kind == Kind::Saved { None } else { p.photo(false).await.ok().flatten() },
        }
    }

    /// The first message in a chat further down the list: ask whether it is muted before it pops up.
    async fn look_up(&self, id: ChatId, peer: PeerRef) -> Option<tl::types::Dialog> {
        if self.notes.borrow().contains_key(&id) {
            return None;
        }
        let peer = tl::enums::InputDialogPeer::Peer(tl::types::InputDialogPeer { peer: peer.into() });
        let ask = tl::functions::messages::GetPeerDialogs { peers: vec![peer] };
        let c = self.client().ok()?;
        let tl::enums::messages::PeerDialogs::Dialogs(d) = timeout(Duration::from_secs(5), c.invoke(&ask)).await.ok()?.ok()?;
        let tl::enums::Dialog::Dialog(d) = d.dialogs.into_iter().next()? else { return None };
        self.notes.borrow_mut().insert(id, Note::of(&d));
        Some(d)
    }

    async fn listen(self: Rc<Self>, c: Client, rx: mpsc::Receiver<UpdatesLike>) -> Res {
        let mut stream = c.stream_updates(rx, UpdatesConfiguration { catch_up: false }).await.map_err(InvocationError::Session)?;
        let mut delay = 1;
        loop {
            match stream.next().await {
                Ok(update) => {
                    delay = 1;
                    self.update(update).await;
                }
                Err(e @ InvocationError::Rpc(_)) if matches!(&e, InvocationError::Rpc(r) if r.code == 401) => return Err(e),
                Err(InvocationError::Dropped(_)) => return Ok(()),
                Err(_) => {
                    self.out.send(Ev::Link(Link::Connecting));
                    loop {
                        tokio::time::sleep(Duration::from_secs(delay)).await;
                        delay = (delay * 2).min(60);
                        if c.invoke(&tl::functions::help::GetNearestDc {}).await.is_ok() {
                            break;
                        }
                    }
                    self.out.send(Ev::Link(Link::Online));
                    // Listening goes on even if the connection is already gone again.
                    let _ = self.load_chats(true).await;
                }
            }
        }
    }

    async fn update(self: &Rc<Self>, update: Update) {
        use tl::enums::Update as U;
        let id_of = |p: &tl::enums::Peer| PeerId::from(p.clone()).bot_api_dialog_id_unchecked();
        let channel = |id: i64| PeerId::channel_unchecked(id).bot_api_dialog_id_unchecked();
        let ev = match update {
            Update::NewMessage(m) => {
                let msg = message(&m);
                let id = m.peer_id().bot_api_dialog_id_unchecked();
                let chat = match (m.peer(), m.peer_ref().await) {
                    (Some(p), Ok(Some(r))) => {
                        let dialog = self.look_up(id, r).await;
                        let mut chat = self.chat(p, r).await;
                        if let Some(d) = dialog {
                            (chat.unread, chat.read_out) = (d.unread_count, d.read_outbox_max_id);
                        }
                        chat
                    }
                    // The server referenced a chat we know nothing about yet.
                    _ if !self.peers.borrow().contains_key(&id) => return,
                    _ => return self.out.send(Ev::Info(format!("New message in {}", m.peer().and_then(|p| p.name()).unwrap_or("a chat")))),
                };
                Ev::New { chat: Chat { date: msg.date, last: msg.id, preview: preview(&msg, chat.kind), ..chat }, msg }
            }
            Update::MessageEdited(m) => Ev::Edited { chat: m.peer_id().bot_api_dialog_id_unchecked(), msg: message(&m) },
            Update::MessageDeleted(d) => Ev::Deleted { chat: d.channel_id().map(channel), ids: d.into_messages() },
            other => match other.raw() {
                U::UserTyping(t) => typing(t.user_id, &t.action),
                U::ChatUserTyping(t) => typing(-t.chat_id, &t.action),
                U::ChannelUserTyping(t) => typing(channel(t.channel_id), &t.action),
                U::ReadHistoryInbox(r) => Ev::ReadIn { chat: id_of(&r.peer), unread: r.still_unread_count },
                U::ReadChannelInbox(r) => Ev::ReadIn { chat: channel(r.channel_id), unread: r.still_unread_count },
                U::ReadHistoryOutbox(r) => Ev::ReadOut { chat: id_of(&r.peer), max: r.max_id },
                U::ReadChannelOutbox(r) => Ev::ReadOut { chat: channel(r.channel_id), max: r.max_id },
                U::UserStatus(s) => Ev::Status { chat: s.user_id, text: last_seen(&s.status) },
                U::NotifySettings(n) => {
                    let tl::enums::PeerNotifySettings::Settings(s) = &n.notify_settings;
                    let tl::enums::NotifyPeer::Peer(p) = &n.peer else {
                        // The setting for all chats of a kind changed, on another device.
                        if let Ok(c) = self.client() {
                            self.load_mute_defaults(&c).await;
                        }
                        return;
                    };
                    let chat = id_of(&p.peer);
                    if let Some(note) = self.notes.borrow_mut().get_mut(&chat) {
                        note.until = s.mute_until;
                    }
                    let kind = match &p.peer {
                        tl::enums::Peer::User(_) => Kind::User,
                        tl::enums::Peer::Chat(_) => Kind::Group,
                        // Large groups count as channels here; the next message in one corrects it.
                        tl::enums::Peer::Channel(_) => Kind::Channel,
                    };
                    Ev::Muted { chat, on: self.muted(kind, s.mute_until) }
                }
                U::FolderPeers(f) => {
                    let mut notes = self.notes.borrow_mut();
                    for tl::enums::FolderPeer::Peer(p) in &f.folder_peers {
                        if let Some(note) = notes.get_mut(&id_of(&p.peer)) {
                            note.archived = p.folder_id == 1;
                        }
                    }
                    return;
                }
                U::MessageReactions(r) => Ev::Reactions { chat: id_of(&r.peer), id: r.msg_id, text: reactions(&r.reactions) },
                _ => return,
            },
        };
        if !matches!(ev, Ev::Typing(0)) {
            self.out.send(ev);
        }
    }

    // ------------------------------------------------------------ files

    async fn fetch_image(&self, src: ImageSrc) -> Res<Vec<u8>> {
        let _permit = self.downloads.acquire().await;
        let c = self.client()?;
        let mut it = match &src {
            ImageSrc::Avatar(p) => c.iter_download(p),
            ImageSrc::Size(s) => c.iter_download(s),
            ImageSrc::Full(m) => c.iter_download(&**m),
        };
        let mut bytes = Vec::new();
        while let Some(chunk) = it.next().await? {
            bytes.extend(chunk);
            if bytes.len() > MAX_IMAGE {
                return Err(InvocationError::Dropped("image too large"));
            }
        }
        Ok(bytes)
    }

    async fn save_media(&self, c: &Client, media: &Media, name: &str) -> Res {
        let dir = downloads_dir().ok_or(InvocationError::Dropped("no Downloads folder"))?;
        let path = files::free_path(&dir, name);
        let part = path.with_added_extension("part");
        let result = self.write_media(c, media, name, &part).await;
        if result.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        result?;
        std::fs::rename(&part, &path)?;
        // FAT drives have no alternate streams; that must not fail the download.
        let _ = files::mark_of_the_web(&path);
        self.out.send(Ev::Saved(path));
        Ok(())
    }

    async fn write_media(&self, c: &Client, media: &Media, name: &str, part: &Path) -> Res {
        use tokio::io::AsyncWriteExt;
        let total = Downloadable::size(media).unwrap_or(0).max(1);
        let mut file = tokio::fs::File::create_new(part).await?;
        let mut it = c.iter_download(media).chunk_size(512 * 1024);
        let (mut done, mut shown) = (0, 0);
        self.out.send(Ev::Progress { name: name.into(), percent: 0 });
        while let Some(chunk) = it.next().await? {
            file.write_all(&chunk).await?;
            done += chunk.len();
            let percent = (done * 100 / total).min(100) as u8;
            if percent > shown {
                shown = percent;
                self.out.send(Ev::Progress { name: name.into(), percent });
            }
        }
        file.flush().await?;
        Ok(())
    }

    async fn send_file(&self, c: &Client, chat: ChatId, path: PathBuf) -> Res {
        let peer = self.peer(chat)?;
        let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
        self.out.send(Ev::Info(format!("Sending {name}")));
        let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        let msg = if matches!(&ext[..], "jpg" | "jpeg" | "png") {
            // Never send a photo that may still carry location data.
            let small = tokio::fs::metadata(&path).await?.len() < 200 << 20;
            let clean = if small { files::strip_metadata(&tokio::fs::read(&path).await?) } else { None };
            let Some(bytes) = clean else {
                self.out.send(Ev::Error("Photo not sent: its hidden data could not be removed".into()));
                return Ok(());
            };
            // Camera file names carry dates and counters, so they are dropped too.
            let up = c.upload_stream(&mut &bytes[..], bytes.len(), format!("photo.{ext}")).await?;
            // Telegram accepts photos up to 10 MB; larger ones go as a file.
            if bytes.len() < 10 << 20 { InputMessage::new().photo(up) } else { InputMessage::new().document(up) }
        } else {
            let up: Uploaded = c.upload_file(&path).await?;
            InputMessage::new().document(up)
        };
        let sent = c.send_message(peer, msg).await?;
        self.out.send(Ev::Sent { chat, tmp: 0, msg: message(&sent) });
        Ok(())
    }

    // ------------------------------------------------------------ privacy

    /// Apply Telegram's own strictest sensible privacy settings to the account.
    async fn lock_down(&self, c: &Client) -> Res {
        use tl::enums::{InputPrivacyKey as K, InputPrivacyRule as R};
        let nobody = || vec![R::InputPrivacyValueDisallowAll];
        let contacts = || vec![R::InputPrivacyValueAllowContacts, R::InputPrivacyValueDisallowAll];
        for (key, rules) in [
            (K::PhoneNumber, nobody()),
            (K::AddedByPhone, contacts()),
            (K::StatusTimestamp, nobody()),
            (K::Forwards, nobody()),
            (K::PhoneP2P, nobody()),
            (K::ProfilePhoto, contacts()),
            (K::About, contacts()),
            (K::Birthday, nobody()),
            (K::ChatInvite, contacts()),
            (K::PhoneCall, contacts()),
        ] {
            c.invoke(&tl::functions::account::SetPrivacy { key, rules }).await?;
        }
        self.out.send(Ev::Info("Account locked down".into()));
        Ok(())
    }

    async fn devices(&self, c: &Client) -> Res {
        let tl::enums::account::Authorizations::Authorizations(a) = c.invoke(&tl::functions::account::GetAuthorizations {}).await?;
        let list = a.authorizations.into_iter().map(|tl::enums::Authorization::Authorization(a)| Device {
            hash: a.hash,
            current: a.current,
            name: format!("{} · {}", a.app_name, a.device_model),
            place: format!("{} · {}", a.country, a.ip),
        });
        self.out.send(Ev::Devices(list.collect()));
        Ok(())
    }
}

// ---------------------------------------------------------------- conversions

/// Keep asking while the network is down, less and less often. A refusal is final.
async fn stubborn<T>(ask: impl AsyncFn() -> Res<T>) -> Res<T> {
    let mut wait = 5;
    loop {
        match ask().await {
            Err(e) if !matches!(e, InvocationError::Rpc(_)) => tokio::time::sleep(Duration::from_secs(wait)).await,
            result => return result,
        }
        wait = (wait * 2).min(60);
    }
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn downloads_dir() -> Option<PathBuf> {
    use windows::Win32::{System::Com::CoTaskMemFree, UI::Shell::*};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let path = p.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(p.0 as _));
        path
    }
}

/// Turn an API error into something a person can act on.
fn explain(e: &InvocationError) -> String {
    match e {
        InvocationError::Rpc(r) => match (&r.name[..], r.value) {
            ("FLOOD_WAIT" | "SLOWMODE_WAIT" | "FLOOD_PREMIUM_WAIT", Some(s)) => format!("Too fast. Telegram asks to wait {}.", wait(s)),
            ("API_ID_INVALID", _) => "Telegram rejected the API ID or hash".into(),
            ("API_ID_PUBLISHED_FLOOD", _) => "Telegram has blocked this public API ID".into(),
            ("PHONE_NUMBER_INVALID", _) => "That phone number is not valid".into(),
            ("PHONE_NUMBER_BANNED", _) => "Telegram has banned this phone number".into(),
            ("PEER_FLOOD", _) => "Telegram limited this account from messaging strangers".into(),
            ("CHAT_WRITE_FORBIDDEN" | "USER_BANNED_IN_CHANNEL", _) => "You cannot write here".into(),
            ("MESSAGE_DELETE_FORBIDDEN", _) => "You cannot delete this message".into(),
            ("FRESH_RESET_AUTHORISATION_FORBIDDEN", _) => "New logins must wait 24 hours before ending other sessions".into(),
            (name, _) => format!("Telegram said: {}", name.replace('_', " ").to_lowercase()),
        },
        InvocationError::Io(e) if e.kind() == io::ErrorKind::NotFound => "File not found".into(),
        InvocationError::Io(_) => "No connection to Telegram".into(),
        InvocationError::Dropped(why) => format!("Request cancelled: {why}"),
        _ => "Telegram sent an unexpected reply".into(),
    }
}

fn wait(secs: u32) -> String {
    match secs {
        0..120 => format!("{secs} seconds"),
        120..7200 => format!("{} minutes", secs.div_ceil(60)),
        _ => format!("{} hours", secs.div_ceil(3600)),
    }
}

fn typing(chat: ChatId, action: &tl::enums::SendMessageAction) -> Ev {
    Ev::Typing(if matches!(action, tl::enums::SendMessageAction::SendMessageCancelAction) { 0 } else { chat })
}

fn members(n: Option<i32>) -> String {
    n.map_or("group".into(), |n| format!("{} members", thousands(n)))
}

fn thousands(n: i32) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

fn last_seen(s: &tl::enums::UserStatus) -> String {
    use tl::enums::UserStatus as S;
    match s {
        S::Online(o) if o.expires as i64 > now() => "online".into(),
        S::Offline(tl::types::UserStatusOffline { was_online: t }) | S::Online(tl::types::UserStatusOnline { expires: t }) => {
            match (now() - *t as i64).max(0) / 60 {
                0 => "last seen just now".into(),
                m @ 1..60 => format!("last seen {m} min ago"),
                m @ 60..1440 => format!("last seen {} h ago", m / 60),
                m => format!("last seen {} d ago", m / 1440),
            }
        }
        S::Recently(_) => "last seen recently".into(),
        S::LastWeek(_) => "last seen within a week".into(),
        S::LastMonth(_) => "last seen within a month".into(),
        S::Empty => "last seen a long time ago".into(),
    }
}

fn reactions(r: &tl::enums::MessageReactions) -> String {
    let tl::enums::MessageReactions::Reactions(r) = r;
    let parts = r.results.iter().map(|tl::enums::ReactionCount::Count(c)| {
        let emoji = match &c.reaction {
            tl::enums::Reaction::Emoji(e) => &e.emoticon[..],
            _ => "⭐",
        };
        format!("{emoji} {}", c.count)
    });
    parts.collect::<Vec<_>>().join("   ")
}

pub fn preview(m: &Msg, kind: Kind) -> String {
    let what = match &m.media {
        Some(a) if m.text.is_empty() => match a.kind {
            MediaKind::Sticker => format!("{} Sticker", a.title),
            MediaKind::Photo => "Photo".into(),
            _ => a.title.clone(),
        },
        _ => m.text.chars().take(160).map(|c| if c == '\n' { ' ' } else { c }).collect(),
    };
    match kind {
        _ if m.service => what,
        Kind::Saved | Kind::Channel => what,
        _ if m.out => format!("You: {what}"),
        Kind::Group if !m.sender.is_empty() => format!("{}: {what}", m.sender),
        _ => what,
    }
}

fn message(m: &Message) -> Msg {
    let mut out = Msg {
        id: m.id(),
        out: m.outgoing(),
        silent: m.silent(),
        sender: m.sender().and_then(|p| p.name()).unwrap_or_default().to_string(),
        sender_id: m.sender_id().and_then(|p| p.bot_api_dialog_id()).unwrap_or(0),
        text: m.text().to_string(),
        date: m.date().as_second(),
        edited: m.edit_date().is_some() && !m.edit_hide(),
        reply_to: m.reply_to_message_id(),
        views: m.view_count(),
        ..Default::default()
    };
    if let Some(action) = m.action() {
        out.service = true;
        out.text = service_text(action, &out.sender);
        return out;
    }
    if let Some(tl::enums::MessageFwdHeader::Header(f)) = m.forward_header() {
        out.forwarded = Some(f.from_name.or(f.post_author).unwrap_or_default());
    }
    if let tl::enums::Message::Message(raw) = &m.raw {
        out.protected = raw.noforwards;
        out.reactions = raw.reactions.as_ref().map(reactions).unwrap_or_default();
    }
    out.entities = m.fmt_entities().into_iter().flatten().filter_map(entity).collect();
    match m.media() {
        Some(Media::WebPage(w)) => {
            if let tl::enums::WebPage::Page(p) = &w.raw.webpage {
                let parts = [p.site_name.as_deref(), p.title.as_deref(), p.description.as_deref()];
                let text = parts.into_iter().flatten().collect::<Vec<_>>().join("\n");
                out.web = (!text.is_empty()).then(|| text.chars().take(240).collect());
            }
        }
        Some(media) => match attachment(media) {
            Ok(a) => out.media = Some(a),
            Err(label) => out.text = if out.text.is_empty() { label } else { format!("{label}\n{}", out.text) },
        },
        None => {}
    }
    if out.text.is_empty() && out.media.is_none() {
        out.text = "This message type is not supported here yet. Open it in an official app.".into();
    } else if out.media.is_none() && m.media().is_some() && !out.entities.is_empty() && out.web.is_none() {
        // A label was prepended, so entity offsets no longer line up.
        out.entities.clear();
    }
    out
}

fn service_text(action: &tl::enums::MessageAction, who: &str) -> String {
    use tl::enums::MessageAction as A;
    let who = if who.is_empty() { "Someone" } else { who };
    match action {
        A::ChatCreate(a) => format!("{who} created “{}”", a.title),
        A::ChannelCreate(_) => "Channel created".into(),
        A::ChatEditTitle(a) => format!("{who} renamed the chat to “{}”", a.title),
        A::ChatEditPhoto(_) => format!("{who} changed the photo"),
        A::ChatAddUser(_) | A::ChatJoinedByLink(_) | A::ChatJoinedByRequest => format!("{who} joined"),
        A::ChatDeleteUser(_) => format!("{who} left or was removed"),
        A::PinMessage => format!("{who} pinned a message"),
        A::PhoneCall(c) => match c.duration {
            Some(s) => format!("Call · {}:{:02}", s / 60, s % 60),
            None => "Missed call".into(),
        },
        A::ContactSignUp => format!("{who} joined Telegram"),
        A::SetMessagesTtl(t) if t.period == 0 => "Auto-delete is off".into(),
        A::SetMessagesTtl(t) => format!("Messages auto-delete after {} h", t.period / 3600),
        _ => format!("{who} updated the chat"),
    }
}

fn entity(e: &tl::enums::MessageEntity) -> Option<Entity> {
    use tl::enums::MessageEntity as E;
    let (start, len, style) = match e {
        E::Bold(e) => (e.offset, e.length, Style::Bold),
        E::Italic(e) => (e.offset, e.length, Style::Italic),
        E::Underline(e) => (e.offset, e.length, Style::Underline),
        E::Strike(e) => (e.offset, e.length, Style::Strike),
        E::Code(e) => (e.offset, e.length, Style::Code),
        E::Pre(e) => (e.offset, e.length, Style::Code),
        E::Spoiler(e) => (e.offset, e.length, Style::Spoiler),
        E::Url(e) => (e.offset, e.length, Style::Link(None)),
        E::TextUrl(e) => (e.offset, e.length, Style::Link(Some(e.url.clone()))),
        _ => return None,
    };
    Some(Entity { start: start.try_into().ok()?, len: len.try_into().ok()?, style })
}

/// Media we can show, or a label for the kinds we cannot.
fn attachment(media: Media) -> Result<Attachment, String> {
    const ONCE: &str = "🔥 View-once media. Open it on your phone.";
    let pick = |thumbs: Vec<PhotoSize>, want: i32| {
        let side = |s: &PhotoSize| match s {
            PhotoSize::Size(s) => Some((s.width, s.height)),
            PhotoSize::Progressive(s) => Some((s.width, s.height)),
            PhotoSize::Cached(s) => Some((s.width, s.height)),
            _ => None,
        };
        // Smallest size that is big enough, otherwise the largest one.
        let mut sizes: Vec<_> = thumbs.into_iter().filter_map(|s| side(&s).map(|d| (d, s))).collect();
        sizes.sort_by_key(|((w, h), _)| w.max(h).to_owned());
        let i = sizes.iter().position(|((w, h), _)| *w.max(h) >= want).unwrap_or(sizes.len().saturating_sub(1));
        (i < sizes.len()).then(|| sizes.swap_remove(i))
    };
    let (kind, id, w, h, title, detail, image) = match &media {
        Media::Photo(p) => {
            if p.ttl_seconds().is_some() {
                return Err(ONCE.into());
            }
            let ((w, h), size) = pick(p.thumbs(), 700).ok_or("Photo expired")?;
            (MediaKind::Photo, p.id(), w, h, "Photo".into(), String::new(), Some(ImageSrc::Size(size)))
        }
        Media::Sticker(s) => {
            let d = &s.document;
            let (w, h) = d.resolution().unwrap_or((512, 512));
            // Animated formats fall back to their still thumbnail.
            let image = if d.mime_type() == Some("image/webp") {
                Some(ImageSrc::Full(Arc::new(media.clone())))
            } else {
                pick(d.thumbs(), 256).map(|(_, s)| ImageSrc::Size(s))
            };
            (MediaKind::Sticker, d.id(), w, h, s.emoji().to_string(), String::new(), image)
        }
        Media::Document(d) => {
            if d.raw.ttl_seconds.is_some() {
                return Err(ONCE.into());
            }
            if !matches!(d.raw.document, Some(tl::enums::Document::Document(_))) {
                return Err("File expired".into());
            }
            let length = d.duration().map(|s| format!("{}:{:02} · ", s as i64 / 60, s as i64 % 60)).unwrap_or_default();
            let detail = format!("{length}{}", size_text(d.size().unwrap_or(0)));
            let mime = d.mime_type().unwrap_or_default();
            let named = |fallback: &str| d.name().filter(|n| !n.is_empty()).unwrap_or(fallback).to_string();
            if mime.starts_with("video/") {
                let (w, h) = d.resolution().unwrap_or((320, 180));
                let title = if d.is_animated() { "GIF" } else { "Video" };
                (MediaKind::Video, d.id(), w, h, title.into(), detail, pick(d.thumbs(), 320).map(|(_, s)| ImageSrc::Size(s)))
            } else {
                let title = if d.raw.voice { "Voice message".into() } else { named("File") };
                (MediaKind::File, d.id(), 0, 0, title, detail, None)
            }
        }
        Media::Poll(p) => {
            let tl::enums::TextWithEntities::Entities(q) = &p.raw.question;
            return Err(format!("📊 Poll: {}", q.text));
        }
        Media::Contact(c) => return Err(format!("👤 {} {}", c.raw.first_name, c.raw.last_name)),
        Media::Geo(_) | Media::GeoLive(_) | Media::Venue(_) => return Err("📍 Location".into()),
        Media::Dice(d) => return Err(format!("{} {}", d.raw.emoticon, d.raw.value)),
        _ => return Err("Unsupported attachment".into()),
    };
    Ok(Attachment { kind, id, w: w.max(1), h: h.max(1), title, detail, image, media: Arc::new(media) })
}

/// Name to save an attachment under.
pub fn file_name(a: &Attachment) -> String {
    if let Media::Document(d) = &*a.media
        && let Some(n) = d.name().filter(|n| !n.is_empty())
    {
        return n.into();
    }
    match (a.kind, &*a.media) {
        (MediaKind::Photo, _) => "photo.jpg".into(),
        (MediaKind::Video, _) => "video.mp4".into(),
        (_, Media::Document(d)) if d.raw.voice => "voice.ogg".into(),
        _ => "file".into(),
    }
}

pub fn size_text(n: usize) -> String {
    match n {
        0..1024 => format!("{n} B"),
        1024..1_048_576 => format!("{} KB", n / 1024),
        _ => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

fn base64url(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

/// Accept only `ip:port` or `localhost:port`, so a proxy never causes a DNS lookup.
pub fn parse_proxy(s: &str) -> Option<String> {
    let s = s.trim().trim_start_matches("socks5://").replace("localhost", "127.0.0.1");
    if s.is_empty() { Some(s) } else { s.parse::<std::net::SocketAddr>().ok().filter(|a| a.port() != 0).map(|a| a.to_string()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_matches_rfc4648() {
        for (i, o) in [("", ""), ("f", "Zg"), ("fo", "Zm8"), ("foo", "Zm9v"), ("foob", "Zm9vYg")] {
            assert_eq!(base64url(i.as_bytes()), o);
        }
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }

    #[test]
    fn proxy_never_needs_dns() {
        assert_eq!(parse_proxy("localhost:9050").as_deref(), Some("127.0.0.1:9050"));
        assert_eq!(parse_proxy("socks5://10.0.0.1:1080").as_deref(), Some("10.0.0.1:1080"));
        assert_eq!(parse_proxy("[::1]:9050").as_deref(), Some("[::1]:9050"));
        assert_eq!(parse_proxy("").as_deref(), Some(""));
        assert_eq!(parse_proxy("proxy.example.com:1080"), None);
        assert_eq!(parse_proxy("1.2.3.4"), None);
    }

    #[test]
    fn numbers_read_well() {
        assert_eq!(thousands(1234567), "1 234 567");
        assert_eq!(thousands(12), "12");
        assert_eq!(size_text(1536), "1 KB");
    }

    #[test]
    fn store_exports_only_the_account() {
        let key = DcKey { id: 2, v4: "1.1.1.1:443".parse().unwrap(), v6: "[::1]:443".parse().unwrap(), key: [7; 256] };
        let account = Account { home_dc: 2, user: (5, 6), keys: vec![key] };
        let store = Store::new(Some(&account));
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(async {
            store.cache_peer(PeerInfo::User { id: 99, auth: None, bot: None, is_self: None }).await.unwrap();
            assert!(store.peer(PeerId::self_user()).await.unwrap().is_some());
        });
        assert_eq!(store.account(), Some(account));
        assert_eq!(Store::new(None).account(), None);
    }

    /// Talks to the real servers with a deliberately invalid API id: proves key
    /// exchange, encryption and RPC work without needing anyone's account.
    #[test]
    #[ignore = "needs network"]
    fn live_handshake() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let store = Arc::new(Store::new(None));
            let params = ConnectionParams { transport: Box::new(|| Box::new(Obfuscated::new(Intermediate::new()))), ..Default::default() };
            let pool = SenderPool::with_configuration(store.clone(), 1, params);
            let client = Client::new(pool.handle);
            tokio::spawn(pool.runner.run());
            let result = timeout(Duration::from_secs(20), client.invoke(&tl::functions::help::GetNearestDc {})).await.expect("timeout");
            println!("reply: {result:?}");
            match result {
                Ok(_) => assert!(store.0.lock().unwrap().0.dc_options.values().any(|d| d.auth_key.is_some())),
                Err(e) => assert!(e.is("CONNECTION_API_ID_INVALID") || e.is("API_ID_INVALID"), "{e}"),
            }
        });
    }

    /// Asks for a QR login token with the key in TEST_API_ID / TEST_API_HASH.
    /// Nobody is logged in: the token expires unused.
    #[test]
    #[ignore = "needs network and an API key"]
    fn live_login_token() {
        let api_id = std::env::var("TEST_API_ID").unwrap().parse().unwrap();
        let api_hash = std::env::var("TEST_API_HASH").unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let params = ConnectionParams { transport: Box::new(|| Box::new(Obfuscated::new(Intermediate::new()))), ..Default::default() };
            let pool = SenderPool::with_configuration(Arc::new(Store::new(None)), api_id, params);
            let client = Client::new(pool.handle);
            tokio::spawn(pool.runner.run());
            let export = tl::functions::auth::ExportLoginToken { api_id, api_hash, except_ids: vec![] };
            let result = timeout(Duration::from_secs(20), client.invoke(&export)).await.expect("timeout");
            assert!(matches!(result, Ok(tl::enums::auth::LoginToken::Token(_))), "{:?}", result.err());
        });
    }
}
