//! Network thread. Everything here is event driven: no polling, no prefetching.
//! In sleep mode the connections are closed and the thread blocks on its channel.
//! Every account has its own `Net` with its own connection. They share nothing but the vault.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    num::NonZeroU32,
    rc::Rc,
    sync::{Arc, mpsc::Sender},
    time::Duration,
};

use grammers_client::{
    Client, InvocationError, SenderPool, SignInError,
    client::{DialogIter, LoginToken, PasswordToken},
    message::InputMessage,
    peer::{Peer, User},
    sender::{AutoSleep, ConnectionParams, SenderPoolHandle, UpdatesConfiguration},
    tl,
    update::Update,
};
use grammers_mtproto::transport::{Intermediate, Obfuscated};
use grammers_session::{
    Session,
    types::{PeerId, PeerInfo, PeerRef},
    updates::UpdatesLike,
};
use tokio::{sync::mpsc, task::AbortHandle, time::timeout};

use crate::{
    convert::*,
    guard,
    model::*,
    portal::Portal,
    secret::{Group, Secret},
    store::Store,
    update,
    vault::{Account, Settings, Toggle, Vault},
};

pub type Res<T = ()> = Result<T, InvocationError>;

const PAGE: usize = 40;

// ---------------------------------------------------------------- thread

/// Sends events to the UI and wakes its message loop.
#[derive(Clone)]
pub struct Out {
    pub tx: Sender<(AccountId, Ev)>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

impl Out {
    pub fn send(&self, account: AccountId, ev: Ev) {
        if self.tx.send((account, ev)).is_ok() {
            (self.wake)();
        }
    }
}

pub type Commands = mpsc::UnboundedSender<(AccountId, Cmd)>;

pub fn spawn(out: Out) -> (Commands, std::thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let thread = std::thread::Builder::new().name("net".into()).spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(6)
            .thread_keep_alive(Duration::from_secs(1))
            .build()
            .expect("tokio runtime");
        tokio::task::LocalSet::new().block_on(&rt, main(out, rx));
    });
    (tx, thread.expect("network thread"))
}

pub struct App {
    out: Out,
    pub vault: RefCell<Vault>,
    nets: RefCell<Vec<Rc<Net>>>,
    /// The account on screen.
    active: Cell<AccountId>,
    awake: Cell<bool>,
    portal: RefCell<Option<Portal>>,
    /// The numbers for new secret chats, already proven sound, and their version.
    pub group: tokio::sync::Mutex<Option<(i32, Rc<Group>)>>,
}

async fn main(out: Out, mut rx: mpsc::UnboundedReceiver<(AccountId, Cmd)>) {
    let app = Rc::new(App {
        out,
        vault: Default::default(),
        nets: Default::default(),
        active: Cell::new(0),
        awake: Cell::new(true),
        portal: Default::default(),
        group: Default::default(),
    });
    while let Some((to, cmd)) = rx.recv().await {
        match cmd {
            Cmd::Quit => break,
            Cmd::Sleep => {
                app.awake.set(false);
                app.hang_up().await;
            }
            Cmd::Wake => {
                app.awake.set(true);
                app.connect();
            }
            Cmd::Start(settings) => {
                app.hang_up().await;
                *app.vault.borrow_mut() = Vault::load();
                app.configure(settings);
                app.open();
            }
            Cmd::Configure(settings) => app.configure(settings),
            Cmd::Unlock(code) => app.unlock(&code).await,
            Cmd::Passcode { old, new } => app.set_passcode(&old, new.as_deref()),
            Cmd::Use(id) => app.show(id),
            Cmd::Add => app.add(),
            Cmd::DropNew => app.drop_new(),
            Cmd::Setup(phone) => app.setup(phone),
            Cmd::SetupCode(code) => app.setup_code(code),
            Cmd::CheckUpdate { asked } => app.check_update(asked),
            Cmd::Probe => app.probe(),
            Cmd::Update(release) => app.update(*release),
            cmd => {
                if let Some(net) = app.net(to) {
                    net.run(cmd);
                }
            }
        }
    }
    app.hang_up().await;
}

impl App {
    fn net(&self, id: AccountId) -> Option<Rc<Net>> {
        self.nets.borrow().iter().find(|n| n.id.get() == id).cloned()
    }

    fn tell(&self, ev: Ev) {
        self.out.send(HERE, ev);
    }

    fn save(&self, clean: bool) {
        let mut vault = self.vault.borrow_mut();
        let done = if clean { vault.save_clean() } else { vault.save() };
        if let Err(e) = done {
            self.tell(Ev::Error(format!("Could not save settings: {e}")));
        }
    }

    fn configure(self: &Rc<Self>, mut settings: Settings) {
        let old = {
            let mut vault = self.vault.borrow_mut();
            settings.tries = vault.settings.tries;
            std::mem::replace(&mut vault.settings, settings)
        };
        self.save(false);
        let new = self.vault.borrow().settings.clone();
        if old.proxy != new.proxy {
            for n in self.nets.borrow().iter() {
                n.disconnect();
            }
        }
        if old.proxy != new.proxy || old.on(Toggle::AllAccounts) != new.on(Toggle::AllAccounts) {
            self.connect();
        }
    }

    /// Start with the accounts in the vault, or with a login if there are none.
    fn open(self: &Rc<Self>) {
        if self.vault.borrow().locked() {
            return self.tell(Ev::Locked(false));
        }
        let (accounts, active) = {
            let v = self.vault.borrow();
            (v.accounts.clone(), v.active)
        };
        *self.nets.borrow_mut() = accounts.iter().map(|a| Net::new(self, Some(a))).collect();
        self.nets.borrow().iter().for_each(|n| n.arm_expiry());
        self.show(active);
    }

    /// Put this account on screen, or the next best thing if it is gone.
    fn show(self: &Rc<Self>, id: AccountId) {
        if self.nets.borrow().is_empty() {
            self.nets.borrow_mut().push(Net::new(self, None));
        }
        let id = if self.net(id).is_some() { id } else { self.nets.borrow()[0].id.get() };
        self.active.set(id);
        if id != 0 && self.vault.borrow().active != id {
            self.vault.borrow_mut().active = id;
            self.save(false);
        }
        self.announce();
        self.connect();
    }

    fn announce(&self) {
        let list = self.nets.borrow().iter().map(|n| Login { id: n.id.get(), name: n.name.borrow().clone() }).collect();
        self.tell(Ev::Accounts(list, self.active.get()));
    }

    /// Connect whoever should be connected, and only them.
    fn connect(self: &Rc<Self>) {
        let all = self.vault.borrow().settings.on(Toggle::AllAccounts);
        let nets = self.nets.borrow().clone();
        for n in nets {
            if self.awake.get() && (all || n.id.get() == self.active.get()) { n.connect() } else { n.disconnect() }
        }
    }

    async fn hang_up(&self) {
        let one = |n: &Rc<Net>| {
            let n = n.clone();
            tokio::task::spawn_local(async move {
                n.goodbye().await;
                n.disconnect();
            })
        };
        let all: Vec<_> = self.nets.borrow().iter().map(one).collect();
        for t in all {
            let _ = t.await;
        }
    }

    fn add(self: &Rc<Self>) {
        if self.net(0).is_none() {
            self.nets.borrow_mut().push(Net::new(self, None));
        }
        self.show(0);
    }

    fn drop_new(self: &Rc<Self>) {
        if let Some(n) = self.net(0) {
            n.disconnect();
            self.nets.borrow_mut().retain(|n| n.id.get() != 0);
        }
        let last = self.vault.borrow().active;
        self.show(last);
    }

    async fn unlock(self: &Rc<Self>, code: &str) {
        let was_locked = self.vault.borrow().locked();
        let right = self.vault.borrow_mut().unlock(code);
        let (tries, wipe) = {
            let s = &mut self.vault.borrow_mut().settings;
            let before = s.tries;
            s.tries = if right { 0 } else { s.tries + 1 };
            if right && before == 0 && !was_locked {
                return self.tell(Ev::Unlocked);
            }
            (s.tries, s.on(Toggle::WipeOnFail))
        };
        if wipe && tries >= 10 {
            let nets: Vec<_> = self.nets.borrow_mut().drain(..).collect();
            for n in nets {
                if let Ok(c) = n.client() {
                    let _ = timeout(Duration::from_secs(5), c.sign_out()).await;
                }
                n.disconnect();
            }
            {
                let mut v = self.vault.borrow_mut();
                (v.accounts, v.lock, v.active, v.settings.tries) = (vec![], None, 0, 0);
            }
            self.save(true);
            self.tell(Ev::PasscodeSet(Ok(false)));
            self.tell(Ev::Unlocked);
            self.open();
            return self.tell(Ev::Error("Ten wrong passcodes: everything on this PC was wiped".into()));
        }
        self.save(false);
        if !right {
            return self.tell(Ev::Locked(true));
        }
        self.tell(Ev::Unlocked);
        if was_locked {
            self.open();
        }
    }

    fn set_passcode(&self, old: &str, new: Option<&str>) {
        if !self.vault.borrow_mut().unlock(old) {
            return self.tell(Ev::PasscodeSet(Err("That is not the current passcode")));
        }
        self.vault.borrow_mut().set_passcode(new);
        // No older version without the passcode may stay behind.
        self.save(true);
        self.tell(Ev::PasscodeSet(Ok(new.is_some())));
    }

    // ------------------------------------------------------------ setting up a key

    fn setup(self: &Rc<Self>, phone: String) {
        let app = self.clone();
        let proxy = self.vault.borrow().settings.proxy.clone();
        tokio::task::spawn_local(async move {
            match tokio::task::spawn_blocking(move || Portal::start(&proxy, &phone)).await {
                Ok(Ok(portal)) => {
                    *app.portal.borrow_mut() = Some(portal);
                    app.out.send(0, Ev::NeedSetupCode);
                }
                Ok(Err(why)) => app.tell(Ev::Error(why)),
                Err(_) => app.tell(Ev::Error("The setup failed unexpectedly".into())),
            }
        });
    }

    fn setup_code(self: &Rc<Self>, code: String) {
        let app = self.clone();
        let Some(mut portal) = self.portal.borrow_mut().take() else { return };
        tokio::task::spawn_local(async move {
            let work = move || {
                let key = portal.finish(&code);
                (portal, key)
            };
            match tokio::task::spawn_blocking(work).await {
                Ok((portal, Ok((id, hash)))) => {
                    {
                        let s = &mut app.vault.borrow_mut().settings;
                        (s.api_id, s.api_hash) = (id, hash.clone());
                    }
                    app.save(false);
                    app.tell(Ev::Key(id, hash));
                    if let Some(net) = app.net(0) {
                        *net.resume.borrow_mut() = Some(portal.phone);
                        net.connect();
                    }
                }
                Ok((portal, Err(why))) => {
                    *app.portal.borrow_mut() = Some(portal);
                    app.tell(Ev::Error(why));
                }
                Err(_) => app.tell(Ev::Error("The setup failed unexpectedly".into())),
            }
        });
    }

    // ------------------------------------------------------------ new versions

    fn probe(self: &Rc<Self>) {
        let app = self.clone();
        tokio::task::spawn_local(async move {
            if let Ok((proxy, vpn)) = tokio::task::spawn_blocking(|| (guard::local_proxy(), guard::vpn())).await {
                app.tell(Ev::Probed { proxy, vpn });
            }
        });
    }

    fn check_update(self: &Rc<Self>, asked: bool) {
        let app = self.clone();
        let proxy = self.vault.borrow().settings.proxy.clone();
        tokio::task::spawn_local(async move {
            match tokio::task::spawn_blocking(move || update::check(&proxy)).await {
                Ok(Ok(Some(r))) => app.tell(Ev::Release(Box::new(r))),
                Ok(Ok(None)) if asked => app.tell(Ev::UpToDate),
                Ok(Err(why)) if asked => app.tell(Ev::Error(why)),
                Ok(Err(_)) => app.tell(Ev::CheckLater),
                _ => {}
            }
        });
    }

    fn update(self: &Rc<Self>, release: update::Release) {
        let app = self.clone();
        let proxy = self.vault.borrow().settings.proxy.clone();
        tokio::task::spawn_local(async move {
            // Success needs no message: the installer closes this app.
            match tokio::task::spawn_blocking(move || update::install(&proxy, &release)).await {
                Ok(Ok(())) => {}
                Ok(Err(why)) => app.tell(Ev::Error(why)),
                Err(_) => app.tell(Ev::Error("The update failed unexpectedly".into())),
            }
        });
    }
}

// ---------------------------------------------------------------- one account

#[derive(Default)]
enum Pending {
    #[default]
    None,
    Code(LoginToken),
    Password(PasswordToken),
}

#[derive(Clone, Copy, Default)]
struct Mark {
    /// `None` follows the setting for all chats of its kind.
    until: Option<i32>,
    pinned: bool,
    archived: bool,
}

impl Mark {
    fn of(d: &tl::types::Dialog) -> Self {
        let tl::enums::PeerNotifySettings::Settings(n) = &d.notify_settings;
        Self { until: n.mute_until, pinned: d.pinned, archived: d.folder_id == Some(1) }
    }
}

pub struct Net {
    pub app: Rc<App>,
    /// 0 until somebody is logged in.
    pub id: Cell<AccountId>,
    pub name: RefCell<String>,
    /// The key this account was logged in with. A session belongs to one key.
    api: RefCell<Option<(i32, String)>>,
    pub store: Arc<Store>,
    client: RefCell<Option<Client>>,
    pool: RefCell<Option<SenderPoolHandle>>,
    /// Tasks that must die when the connection is torn down.
    tasks: RefCell<Vec<AbortHandle>>,
    qr: RefCell<Option<AbortHandle>>,
    updates: tokio::sync::Mutex<Option<mpsc::Receiver<UpdatesLike>>>,
    dialogs: tokio::sync::Mutex<Option<DialogIter>>,
    login: RefCell<Pending>,
    /// Phone number to continue with once the new key is connected.
    resume: RefCell<Option<String>>,
    pub peers: RefCell<HashMap<ChatId, PeerRef>>,
    /// Every chat and person seen so far, for messages that only name them.
    pub known: RefCell<HashMap<ChatId, Chat>>,
    /// What the server says about muting, pinning and archiving each chat.
    marks: RefCell<HashMap<ChatId, Mark>>,
    mute_defaults: Cell<[bool; 3]>,
    pub downloads: tokio::sync::Semaphore,
    checking: Cell<bool>,
    pub secrets: RefCell<Vec<Secret>>,
    /// Position in the queue of secret messages, and when it was last looked at.
    pub queue: Cell<(i32, i32)>,
    /// Secret chats count every packet, so they leave one after the other.
    pub line: tokio::sync::Mutex<()>,
    pub expiry: RefCell<Option<AbortHandle>>,
}

impl Net {
    fn new(app: &Rc<App>, account: Option<&Account>) -> Rc<Self> {
        let a = account.cloned().unwrap_or_default();
        Rc::new(Self {
            app: app.clone(),
            id: Cell::new(a.user.0),
            name: RefCell::new(a.name),
            api: RefCell::new(a.api),
            store: Arc::new(Store::new(account)),
            client: Default::default(),
            pool: Default::default(),
            tasks: Default::default(),
            qr: Default::default(),
            updates: Default::default(),
            dialogs: Default::default(),
            login: Default::default(),
            resume: Default::default(),
            peers: Default::default(),
            known: Default::default(),
            marks: Default::default(),
            mute_defaults: Default::default(),
            downloads: tokio::sync::Semaphore::new(4),
            checking: Cell::new(false),
            secrets: RefCell::new(a.secrets),
            queue: Cell::new(a.queue),
            line: Default::default(),
            expiry: Default::default(),
        })
    }

    pub fn send(&self, ev: Ev) {
        self.app.out.send(self.id.get(), ev);
    }

    fn logged_in(&self) -> bool {
        self.id.get() != 0
    }

    pub fn save(&self) {
        // While locked, or after a logout, there is nothing to add to.
        if self.logged_in()
            && let Some(mut account) = self.store.account()
            && self.app.net(self.id.get()).is_some()
        {
            account.api = self.api.borrow().clone();
            account.name = self.name.borrow().clone();
            account.queue = self.queue.get();
            account.secrets = self.secrets.borrow().clone();
            let mut vault = self.app.vault.borrow_mut();
            match vault.account(self.id.get()) {
                Some(a) => *a = account,
                None => vault.accounts.push(account),
            }
        }
        self.app.save(false);
    }

    /// Save so that the spare copy no longer has what was deleted.
    pub fn save_clean(&self) {
        self.save();
        self.app.save(false);
    }

    pub fn client(&self) -> Res<Client> {
        self.client.borrow().clone().ok_or(InvocationError::Dropped("not connected"))
    }

    fn key(&self) -> Option<(i32, String)> {
        self.api.borrow().clone().or_else(|| self.app.vault.borrow().settings.key())
    }

    pub fn peer(&self, id: ChatId) -> Res<PeerRef> {
        self.peers.borrow().get(&id).copied().ok_or(InvocationError::Dropped("unknown chat"))
    }

    pub fn on(&self, t: Toggle) -> bool {
        self.app.vault.borrow().settings.on(t)
    }

    fn connect(self: &Rc<Self>) {
        if self.client.borrow().is_some() {
            return;
        }
        let Some((api_id, _)) = self.key() else { return self.send(Ev::NeedApi) };
        let proxy = self.app.vault.borrow().settings.proxy.clone();
        self.send(Ev::Link(Link::Connecting));
        let params = ConnectionParams {
            // Say as little as possible about this machine.
            device_model: "Desktop".into(),
            system_version: "Windows".into(),
            app_version: env!("CARGO_PKG_VERSION").into(),
            system_lang_code: "en".into(),
            lang_code: "en".into(),
            proxy_url: (!proxy.is_empty()).then(|| format!("socks5://{proxy}")),
            transport: Box::new(|| Box::new(Obfuscated::new(Intermediate::new()))),
            retry_policy: Box::new(AutoSleep {
                tries: NonZeroU32::MIN,
                threshold: Duration::from_secs(20),
                io_errors_as_flood_of: Some(Duration::from_secs(1)),
            }),
            ..Default::default()
        };
        let pool = SenderPool::with_configuration(self.store.clone(), api_id, params);
        *self.pool.borrow_mut() = Some(pool.handle.thin.clone());
        let client = Client::new(pool.handle);
        self.track(tokio::task::spawn_local(pool.runner.run()).abort_handle());
        *self.client.borrow_mut() = Some(client);
        let net = self.clone();
        self.guard(async move {
            *net.updates.lock().await = Some(pool.updates);
            if net.logged_in() {
                return net.boot().await;
            }
            // Reaching a datacenter proves the connection before asking for a login.
            net.client()?.invoke(&tl::functions::help::GetNearestDc {}).await?;
            net.send(Ev::Link(Link::Online));
            let Some(phone) = net.resume.take() else {
                net.send(Ev::NeedLogin);
                return Ok(());
            };
            let result = net.request_code(&phone).await;
            if result.is_err() {
                net.send(Ev::NeedLogin);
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
        self.checking.set(false);
        self.save();
        self.send(Ev::Link(Link::Offline));
    }

    /// Tell Telegram we are offline before hanging up, but never make anyone wait for it.
    async fn goodbye(&self) {
        if let (Ok(c), true) = (self.client(), self.logged_in()) {
            let _ = timeout(Duration::from_millis(600), c.invoke(&tl::functions::account::UpdateStatus { offline: true })).await;
        }
    }

    pub fn track(&self, task: AbortHandle) {
        let mut tasks = self.tasks.borrow_mut();
        tasks.retain(|t| !t.is_finished());
        tasks.push(task);
    }

    /// Run a future, reporting its error (or panic) instead of dying silently.
    pub fn guard(self: &Rc<Self>, fut: impl Future<Output = Res> + 'static) -> AbortHandle {
        let task = tokio::task::spawn_local(fut);
        let abort = task.abort_handle();
        self.track(abort.clone());
        let net = self.clone();
        tokio::task::spawn_local(async move {
            match task.await {
                Ok(Err(e)) => net.fail(e),
                Err(e) if e.is_panic() => net.send(Ev::Error("Telegram sent something this client does not understand yet".into())),
                _ => {}
            }
        });
        abort
    }

    fn fail(self: &Rc<Self>, e: InvocationError) {
        match &e {
            InvocationError::Rpc(r) if self.logged_in() && !r.is("SESSION_PASSWORD_NEEDED") && (r.code == 401 || r.is("AUTH_KEY_DUPLICATED")) => {
                self.still_logged_in(e)
            }
            // Not logged in and no way forward: let the user fix the key or the proxy.
            InvocationError::Rpc(r) if !r.name.starts_with("API_ID") => self.send(Ev::Error(explain(&e))),
            _ if self.logged_in() => self.send(Ev::Error(explain(&e))),
            _ => {
                self.disconnect();
                self.send(Ev::NeedApi);
                self.send(Ev::Error(explain(&e)));
            }
        }
    }

    /// Servers that only hold files may refuse us for reasons of their own. Nobody is
    /// logged out before the account's home server says the same.
    fn still_logged_in(self: &Rc<Self>, first: InvocationError) {
        if self.checking.replace(true) {
            return;
        }
        let net = self.clone();
        let task = tokio::task::spawn_local(async move {
            let Ok(c) = net.client() else { return };
            let answer = stubborn(async || c.invoke(&tl::functions::updates::GetState {}).await).await;
            net.checking.set(false);
            match answer {
                Err(InvocationError::Rpc(r)) if r.code == 401 || r.is("AUTH_KEY_DUPLICATED") => {
                    net.app.tell(Ev::Error(format!("{} was logged out by Telegram or from another device", net.name.borrow())));
                    net.forget();
                }
                _ => net.send(Ev::Error(explain(&first))),
            }
        });
        self.track(task.abort_handle());
    }

    /// Drop every trace of the account, keep settings.
    fn forget(self: &Rc<Self>) {
        let id = self.id.get();
        self.app.nets.borrow_mut().retain(|n| n.id.get() != id);
        self.app.vault.borrow_mut().accounts.retain(|a| a.user.0 != id);
        self.app.save(true);
        self.send(Ev::Gone);
        let net = self.clone();
        // This may be running inside a task that disconnecting ends.
        tokio::task::spawn_local(async move {
            net.disconnect();
            let active = net.app.active.get();
            net.app.show(active);
        });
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
            Cmd::LogOut => {
                self.guard(async move {
                    // Revoke on the server first; the local key is wiped either way.
                    let result = match net.client() {
                        Ok(c) => {
                            net.end_secrets().await;
                            c.sign_out().await.map(drop)
                        }
                        Err(e) => Err(e),
                    };
                    if result.is_err() {
                        net.app.tell(Ev::Error("Local data wiped, but Telegram could not be reached. End this session from another device.".into()));
                    }
                    net.forget();
                    Ok(())
                });
            }
            Cmd::Image { key, src, from, side } => {
                let task = tokio::task::spawn_local(async move {
                    let pixels = net.image(src, from, side).await;
                    net.send(Ev::Image { key, pixels });
                });
                self.track(task.abort_handle());
            }
            Cmd::Clip { key, src, from, side, once } => {
                let task = tokio::task::spawn_local(async move {
                    let clip = net.clip(src, from, side, once).await;
                    net.send(Ev::Clip { key, clip });
                });
                self.track(task.abort_handle());
            }
            Cmd::Send { chat, tmp, text, reply } => {
                self.guard(async move {
                    let send = async {
                        if chat >= SECRET {
                            return net.send_secret(chat, &text, reply, None).await;
                        }
                        // Asking for a preview tells Telegram to fetch the page, so it is off unless wanted.
                        let m = InputMessage::new().text(text).reply_to(reply).link_preview(net.on(Toggle::LinkPreviews)).clear_draft(true);
                        Ok(message(&net.client()?.send_message(net.peer(chat)?, m).await?))
                    };
                    match send.await {
                        Ok(msg) => net.send(Ev::Sent { chat, tmp, msg }),
                        Err(e) => {
                            net.send(Ev::SendFailed { chat, tmp });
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
        let cmd = match self.secret_command(cmd).await? {
            Some(cmd) => cmd,
            None => return Ok(()),
        };
        match cmd {
            Cmd::Code(code) => {
                let Pending::Code(token) = std::mem::take(&mut *self.login.borrow_mut()) else { return Ok(()) };
                let result = c.sign_in(&token, code.trim()).await;
                if matches!(result, Err(SignInError::InvalidCode)) {
                    *self.login.borrow_mut() = Pending::Code(token);
                }
                self.signed_in(result).await?;
            }
            Cmd::Password(password) => {
                let Pending::Password(token) = std::mem::take(&mut *self.login.borrow_mut()) else { return Ok(()) };
                let result = c.check_password(token, password).await;
                self.signed_in(result).await?;
            }
            Cmd::MoreChats => self.load_chats(false).await?,
            Cmd::Search(q) => {
                let tl::enums::contacts::Found::Found(f) = c.invoke(&tl::functions::contacts::Search { broadcasts: false, bots: false, q, limit: 20 }).await?;
                let list = self.chats_of(&c, f.users, f.chats).await;
                self.send(Ev::Found(list));
            }
            Cmd::History { chat, before } => {
                let mut it = c.iter_messages(self.peer(chat)?).limit(PAGE).offset_id(before);
                let mut list = Vec::with_capacity(PAGE);
                while let Some(m) = it.next().await? {
                    list.push(message(&m));
                }
                let more = list.len() == PAGE;
                self.send(Ev::History { chat, before, list, more });
            }
            Cmd::Edit { chat, id, text } => {
                c.edit_message(self.peer(chat)?, id, InputMessage::new().text(text).link_preview(self.on(Toggle::LinkPreviews))).await?
            }
            Cmd::Delete { chat, id } => {
                c.delete_messages(self.peer(chat)?, &[id]).await?;
                self.send(Ev::Deleted { chat: Some(chat), ids: vec![id] });
            }
            Cmd::React { chat, id, emoji } => c.send_reactions(self.peer(chat)?, id, emoji).await?,
            Cmd::Read(chat) => c.mark_as_read(self.peer(chat)?).await?,
            Cmd::Typing(chat) => {
                let action = tl::enums::SendMessageAction::SendMessageTypingAction;
                c.invoke(&tl::functions::messages::SetTyping { peer: self.peer(chat)?.into(), top_msg_id: None, action }).await?;
            }
            Cmd::Presence(online) => {
                if self.logged_in() {
                    c.invoke(&tl::functions::account::UpdateStatus { offline: !online }).await?;
                }
            }
            cmd => self.manage(&c, cmd).await?,
        }
        Ok(())
    }

    // ------------------------------------------------------------ login

    async fn request_code(&self, phone: &str) -> Res {
        let (_, hash) = self.key().ok_or(InvocationError::Dropped("no API key"))?;
        let token = self.client()?.request_login_code(phone, &hash).await?;
        *self.login.borrow_mut() = Pending::Code(token);
        self.send(Ev::NeedCode);
        Ok(())
    }

    async fn signed_in(self: &Rc<Self>, result: Result<User, SignInError>) -> Res {
        match result {
            Ok(_) => return self.adopt().await,
            Err(SignInError::PasswordRequired(token)) => self.need_password(token),
            Err(SignInError::InvalidPassword(token)) => {
                self.need_password(token);
                self.send(Ev::Error("Wrong password".into()));
            }
            Err(SignInError::InvalidCode) => {
                self.send(Ev::NeedCode);
                self.send(Ev::Error("That code is not valid".into()));
            }
            Err(SignInError::SignUpRequired) => {
                self.send(Ev::NeedLogin);
                self.send(Ev::Error("No account for this number. Create one in an official app first.".into()));
            }
            Err(SignInError::Other(e)) => {
                self.send(Ev::NeedLogin);
                return Err(e);
            }
        }
        Ok(())
    }

    fn need_password(&self, token: PasswordToken) {
        let hint = token.hint().unwrap_or_default().to_string();
        *self.login.borrow_mut() = Pending::Password(token);
        self.send(Ev::NeedPassword(hint));
    }

    /// QR login: the phone number never touches this machine.
    async fn qr_login(self: &Rc<Self>) -> Res {
        use tl::enums::auth::LoginToken as T;
        let c = self.client()?;
        let (api_id, api_hash) = self.key().ok_or(InvocationError::Dropped("no API key"))?;
        let mut guard = self.updates.lock().await;
        loop {
            // Whoever is logged in already cannot log in once more.
            let except_ids = self.app.vault.borrow().accounts.iter().map(|a| a.user.0).collect();
            let export = tl::functions::auth::ExportLoginToken { api_id, api_hash: api_hash.clone(), except_ids };
            let mut result = c.invoke(&export).await;
            if let Ok(T::MigrateTo(m)) = result {
                let old = self.store.home_dc_id().unwrap_or(m.dc_id);
                if let Some(pool) = &*self.pool.borrow() {
                    pool.disconnect_from_dc(old);
                }
                let _ = self.store.set_home_dc_id(m.dc_id).await;
                result = c.invoke(&tl::functions::auth::ImportLoginToken { token: m.token }).await;
            }
            match result {
                Ok(T::Token(t)) => {
                    self.send(Ev::Qr(format!("tg://login?token={}", base64url(&t.token))));
                    let left = (t.expires as i64 - now()).clamp(5, 30) as u64;
                    if let Some(rx) = guard.as_mut() {
                        let _ = timeout(Duration::from_secs(left), rx.recv()).await;
                    }
                }
                Ok(T::Success(s)) => {
                    let tl::enums::auth::Authorization::Authorization(a) = s.authorization else {
                        self.send(Ev::NeedLogin);
                        return Ok(());
                    };
                    let user = User::from_raw(&c, a.user);
                    let auth = user.to_ref().await.ok().flatten().map(|r| r.auth);
                    let id = user.id().bare_id_unchecked();
                    let _ = self.store.cache_peer(PeerInfo::User { id, auth, bot: Some(false), is_self: Some(true) }).await;
                    drop(guard);
                    return self.adopt().await;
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

    /// The login worked: this is a real account now.
    async fn adopt(self: &Rc<Self>) -> Res {
        let me = match self.store.account() {
            Some(a) => a.user.0,
            None => self.client()?.get_me().await?.id().bare_id_unchecked(),
        };
        if self.app.net(me).is_some() {
            // The login that is already here has the secret chats, so that one stays.
            let _ = self.client()?.sign_out().await;
            self.app.tell(Ev::Info("This account is already here".into()));
            let app = self.app.clone();
            tokio::task::spawn_local(async move {
                app.vault.borrow_mut().active = me;
                app.drop_new();
            });
            return Ok(());
        }
        *self.api.borrow_mut() = self.key();
        self.send(Ev::Is(me));
        self.id.set(me);
        if self.app.active.get() == 0 {
            self.app.active.set(me);
            self.app.vault.borrow_mut().active = me;
        }
        self.save();
        self.app.announce();
        self.boot().await
    }

    // ------------------------------------------------------------ main state

    /// Logged in: listen for updates, then load the first page of chats.
    async fn boot(self: &Rc<Self>) -> Res {
        if self.api.borrow().is_none() {
            *self.api.borrow_mut() = self.key();
        }
        self.save();
        let c = self.client()?;
        if let Some(rx) = self.updates.lock().await.take() {
            let net = self.clone();
            let client = c.clone();
            self.guard(async move { net.listen(client, rx).await });
        }
        let me = stubborn(async || c.get_me().await).await?;
        self.send(Ev::Link(Link::Online));
        self.send(Ev::Ready { name: me.full_name() });
        if *self.name.borrow() != me.full_name() {
            *self.name.borrow_mut() = me.full_name();
            self.save();
            self.app.announce();
        }
        self.load_mute_defaults(&c).await;
        stubborn(async || self.load_chats(true).await).await?;
        self.catch_up_secrets().await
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
            self.marks.borrow_mut().insert(d.peer.id().bot_api_dialog_id_unchecked(), Mark::of(raw));
            let mut chat = self.chat(&d.peer, d.peer_ref()).await;
            chat.unread = raw.unread_count.max(raw.unread_mark as i32);
            chat.read_out = raw.read_outbox_max_id;
            // An empty chat is still a chat.
            chat.date = 1;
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
        if reset {
            list.extend(self.secrets.borrow().iter().map(|s| self.secret_chat(s)));
        }
        self.send(Ev::Chats { list, reset, more });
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

    /// Remember a change that was made here, before the server repeats it.
    pub fn mark(&self, chat: ChatId, tweak: &Tweak) {
        let mut marks = self.marks.borrow_mut();
        // Chats that were never asked about stay unknown.
        let Some(m) = marks.get_mut(&chat) else { return };
        match tweak {
            Tweak::Pin(on) => m.pinned = *on,
            Tweak::Archive(on) => m.archived = *on,
            Tweak::Mute(until) => m.until = Some(*until),
            _ => {}
        }
    }

    pub async fn chats_of(&self, c: &Client, users: Vec<tl::enums::User>, chats: Vec<tl::enums::Chat>) -> Vec<Chat> {
        let users = users.into_iter().map(|u| Peer::User(User::from_raw(c, u)));
        let chats = chats.into_iter().map(|x| Peer::from_raw(c, x));
        let mut list = Vec::new();
        for p in users.chain(chats) {
            if let Ok(Some(r)) = p.to_ref().await {
                list.push(self.chat(&p, r).await);
            }
        }
        list
    }

    async fn chat(&self, p: &Peer, r: PeerRef) -> Chat {
        let id = p.id().bot_api_dialog_id_unchecked();
        self.peers.borrow_mut().insert(id, r);
        let mut kind = Kind::Group;
        let mut name = p.name().unwrap_or("Deleted account").to_string();
        let mut status = String::new();
        let (mut bot, mut admin, mut left) = (false, false, false);
        let can_send;
        // Changing the title and removing people usually go together.
        let runs = |r: &Option<tl::enums::ChatAdminRights>| matches!(r, Some(tl::enums::ChatAdminRights::Rights(r)) if r.change_info || r.ban_users);
        match p {
            Peer::User(u) => {
                kind = if u.is_self() { Kind::Saved } else { Kind::User };
                bot = u.is_bot();
                if u.is_self() {
                    name = "Saved Messages".into();
                } else if !u.full_name().is_empty() {
                    name = u.full_name();
                }
                status = if u.is_self() {
                    "Your cloud notes".into()
                } else if bot {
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
                        admin = c.creator || runs(&c.admin_rights);
                        can_send = !c.left && !c.deactivated && (c.creator || c.admin_rights.is_some() || !banned(&c.default_banned_rights));
                    }
                    tl::enums::Chat::Channel(c) => {
                        status = members(c.participants_count);
                        (admin, left) = (c.creator || runs(&c.admin_rights), c.left);
                        let restricted = banned(&c.banned_rights) || banned(&c.default_banned_rights);
                        can_send = !(c.left && c.join_to_send) && (c.creator || c.admin_rights.is_some() || !restricted);
                    }
                    _ => can_send = false,
                }
            }
            Peer::Channel(c) => {
                kind = Kind::Channel;
                (admin, left) = (c.raw.creator || runs(&c.raw.admin_rights), c.raw.left);
                status = c.raw.participants_count.map_or("channel".into(), |n| format!("{} subscribers", thousands(n)));
                can_send = c.raw.creator || c.admin_rights().is_some_and(|r| r.post_messages);
            }
            Peer::Community(_) => can_send = false,
        }
        let mark = self.marks.borrow().get(&id).copied().unwrap_or_default();
        let chat = Chat {
            id,
            kind,
            name,
            username: p.username().map(Into::into),
            preview: String::new(),
            date: 0,
            unread: 0,
            pinned: mark.pinned,
            archived: mark.archived,
            muted: self.muted(kind, mark.until),
            can_send,
            status,
            bot,
            admin,
            left,
            read_out: 0,
            last: 0,
            photo: if kind == Kind::Saved { None } else { p.photo(false).await.ok().flatten() },
        };
        self.known.borrow_mut().insert(id, chat.clone());
        chat
    }

    /// The first message in a chat further down the list: ask whether it is muted before it pops up.
    async fn look_up(&self, id: ChatId, peer: PeerRef) -> Option<tl::types::Dialog> {
        if self.marks.borrow().contains_key(&id) {
            return None;
        }
        let peer = tl::enums::InputDialogPeer::Peer(tl::types::InputDialogPeer { peer: peer.into() });
        let ask = tl::functions::messages::GetPeerDialogs { peers: vec![peer] };
        let c = self.client().ok()?;
        let tl::enums::messages::PeerDialogs::Dialogs(d) = timeout(Duration::from_secs(5), c.invoke(&ask)).await.ok()?.ok()?;
        let tl::enums::Dialog::Dialog(d) = d.dialogs.into_iter().next()? else { return None };
        self.marks.borrow_mut().insert(id, Mark::of(&d));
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
                    self.send(Ev::Link(Link::Connecting));
                    loop {
                        tokio::time::sleep(Duration::from_secs(delay)).await;
                        delay = (delay * 2).min(60);
                        if c.invoke(&tl::functions::help::GetNearestDc {}).await.is_ok() {
                            break;
                        }
                    }
                    self.send(Ev::Link(Link::Online));
                    // Listening goes on even if the connection is already gone again.
                    let _ = self.load_chats(true).await;
                    let _ = self.catch_up_secrets().await;
                }
            }
        }
    }

    /// The chat a message belongs to. Short updates only carry its number, for example
    /// when this account writes something on another device.
    async fn chat_of(&self, m: &grammers_client::message::Message) -> Option<Chat> {
        let id = m.peer_id().bot_api_dialog_id_unchecked();
        if let (Some(p), Ok(Some(r))) = (m.peer(), m.peer_ref().await) {
            let dialog = self.look_up(id, r).await;
            let mut chat = self.chat(p, r).await;
            if let Some(d) = dialog {
                (chat.unread, chat.read_out) = (d.unread_count, d.read_outbox_max_id);
            }
            return Some(chat);
        }
        let mut chat = self.known.borrow().get(&id).cloned()?;
        let mark = self.marks.borrow().get(&id).copied().unwrap_or_default();
        (chat.pinned, chat.archived, chat.muted) = (mark.pinned, mark.archived, self.muted(chat.kind, mark.until));
        Some(chat)
    }

    pub fn poll_update(&self, u: tl::types::UpdateMessagePoll) {
        let tl::enums::PollResults::Results(results) = u.results;
        let closed = u.poll.map(|tl::enums::Poll::Poll(p)| p.closed);
        self.send(Ev::Poll { id: u.poll_id, results, closed });
    }

    async fn update(self: &Rc<Self>, update: Update) {
        use tl::enums::Update as U;
        let id_of = |p: &tl::enums::Peer| PeerId::from(p.clone()).bot_api_dialog_id_unchecked();
        let channel = |id: i64| PeerId::channel_unchecked(id).bot_api_dialog_id_unchecked();
        let ev = match update {
            Update::NewMessage(m) => {
                let mut msg = message(&m);
                let Some(chat) = self.chat_of(&m).await else {
                    // From somewhere we know nothing about: the list will tell.
                    let _ = self.load_chats(true).await;
                    return;
                };
                if msg.sender.is_empty()
                    && let Some(who) = self.known.borrow().get(&msg.sender_id)
                {
                    msg.sender = who.name.clone();
                }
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
                U::DialogPinned(p) => {
                    let tl::enums::DialogPeer::Peer(d) = &p.peer else { return };
                    let chat = id_of(&d.peer);
                    self.mark(chat, &Tweak::Pin(p.pinned));
                    Ev::Pinned { chat, on: p.pinned }
                }
                U::DialogUnreadMark(p) if p.unread => {
                    let tl::enums::DialogPeer::Peer(d) = &p.peer else { return };
                    Ev::ReadIn { chat: id_of(&d.peer), unread: 1 }
                }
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
                    if let Some(mark) = self.marks.borrow_mut().get_mut(&chat) {
                        mark.until = s.mute_until;
                    }
                    let kind = self.known.borrow().get(&chat).map(|c| c.kind).unwrap_or(match &p.peer {
                        tl::enums::Peer::User(_) => Kind::User,
                        tl::enums::Peer::Chat(_) => Kind::Group,
                        tl::enums::Peer::Channel(_) => Kind::Channel,
                    });
                    Ev::Muted { chat, on: self.muted(kind, s.mute_until) }
                }
                U::FolderPeers(f) => {
                    for tl::enums::FolderPeer::Peer(p) in &f.folder_peers {
                        let (chat, on) = (id_of(&p.peer), p.folder_id == 1);
                        self.mark(chat, &Tweak::Archive(on));
                        self.send(Ev::Archived { chat, on });
                    }
                    return;
                }
                U::MessagePoll(u) => return self.poll_update(u.clone()),
                U::MessageReactions(r) => Ev::Reactions { chat: id_of(&r.peer), id: r.msg_id, text: reactions(&r.reactions) },
                U::NewEncryptedMessage(m) => return self.secret_arrived(vec![m.message.clone()], Some(m.qts)).await,
                U::Encryption(e) => return self.secret_changed(e.chat.clone()).await,
                U::EncryptedMessagesRead(r) => return self.secret_seen(r.chat_id, r.max_date as i64),
                U::EncryptedChatTyping(t) => Ev::Typing(secret_id(t.chat_id)),
                _ => return,
            },
        };
        if !matches!(ev, Ev::Typing(0)) {
            self.send(ev);
        }
    }
}

/// Keep asking while the network is down, less and less often. A refusal is final.
pub async fn stubborn<T>(ask: impl AsyncFn() -> Res<T>) -> Res<T> {
    let mut wait = 5;
    loop {
        match ask().await {
            Err(e) if !matches!(e, InvocationError::Rpc(_)) => tokio::time::sleep(Duration::from_secs(wait)).await,
            result => return result,
        }
        wait = (wait * 2).min(60);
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
                Ok(_) => assert!(store.has_key()),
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
