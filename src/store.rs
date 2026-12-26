//! What the Telegram library needs to remember while the app runs.

use std::sync::Mutex;

use grammers_session::{
    BoxFuture, Session, SessionData,
    types::{ChannelState, DcOption, PeerAuth, PeerId, PeerInfo, UpdateState, UpdatesState},
};

use crate::vault::{Account, DcKey};

/// In-memory session. Only the bare minimum is exported to the vault.
#[derive(Default)]
pub struct Store(Mutex<(SessionData, Option<i64>)>);

impl Store {
    pub fn new(account: Option<&Account>) -> Self {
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

    pub fn account(&self) -> Option<Account> {
        let g = self.0.lock().unwrap();
        let me = g.1?;
        let hash = g.0.peer_infos.get(&PeerId::user(me)?)?.auth()?.hash();
        let keys = g.0.dc_options.values();
        let keys = keys.filter_map(|d| Some(DcKey { id: d.id, v4: d.ipv4.into(), v6: d.ipv6.into(), key: d.auth_key? }));
        Some(Account { home_dc: g.0.home_dc, user: (me, hash), keys: keys.collect(), ..Default::default() })
    }
}

#[cfg(test)]
impl Store {
    pub fn has_key(&self) -> bool {
        self.0.lock().unwrap().0.dc_options.values().any(|d| d.auth_key.is_some())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_exports_only_the_account() {
        let key = DcKey { id: 2, v4: "1.1.1.1:443".parse().unwrap(), v6: "[::1]:443".parse().unwrap(), key: [7; 256] };
        let account = Account { home_dc: 2, user: (5, 6), keys: vec![key], ..Default::default() };
        let store = Store::new(Some(&account));
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(async {
            store.cache_peer(PeerInfo::User { id: 99, auth: None, bot: None, is_self: None }).await.unwrap();
            assert!(store.peer(PeerId::self_user()).await.unwrap().is_some());
        });
        assert_eq!(store.account(), Some(account));
        assert_eq!(Store::new(None).account(), None);
    }
}
