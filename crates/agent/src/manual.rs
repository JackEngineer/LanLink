use crate::{
    network,
    state::{Observation, State},
};
use anyhow::{Context, Result, ensure};
use lanlink_protocol::{Peer, now_ms};
use lanlink_transport::{Connection, device_id};
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
};
use tokio::{
    net::TcpStream,
    time::{Duration, timeout},
};

pub const DEFAULT_PORT: u16 = 38762;
const MAX_ENDPOINTS: usize = 256;

pub fn fresh(observation: &Observation) -> bool {
    now_ms().saturating_sub(observation.seen) < 120_000
}

// The live UI refreshes on change events. Forget expired unpaired hints and
// retain the last endpoint of a paired device for authenticated reconnects.
pub async fn expire_unpaired(state: &State, trusts: &[lanlink_protocol::Trust]) {
    let mut hints = state.manual_peers.write().await;
    let count = hints.len();
    hints.retain(|id, hint| fresh(hint) || trusts.iter().any(|t| !t.revoked && t.device.id == *id));
    if hints.len() != count {
        state.changed();
    }
}

fn lan_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local()
}

pub fn interface_addresses() -> io::Result<Vec<Ipv4Addr>> {
    let mut addresses: Vec<_> = if_addrs::get_if_addrs()?
        .into_iter()
        .filter_map(|interface| match interface.ip() {
            std::net::IpAddr::V4(ip) if lan_ipv4(ip) => Some(ip),
            _ => None,
        })
        .collect();
    addresses.sort_unstable();
    addresses.dedup();
    Ok(addresses)
}

pub fn parse_endpoint(input: &str) -> Result<SocketAddrV4> {
    let input = input.trim();
    let address = input
        .parse::<SocketAddrV4>()
        .or_else(|_| {
            input
                .parse::<Ipv4Addr>()
                .map(|ip| SocketAddrV4::new(ip, DEFAULT_PORT))
        })
        .context("请输入另一台电脑显示的局域网 IPv4 地址和端口。")?;
    ensure!(
        lan_ipv4(*address.ip()) && address.port() != 0,
        "请输入另一台电脑显示的局域网 IPv4 地址和端口。"
    );
    Ok(address)
}

// Only identify this endpoint. Pairing, trust changes and application traffic
// use the regular, separately authorized session.
pub async fn find(state: &State, address: SocketAddrV4) -> Result<String> {
    let _permit = state
        .handshakes
        .try_acquire()
        .context("正在连接其他设备，请稍后重试。")?;
    let socket = timeout(Duration::from_secs(3), TcpStream::connect(address))
        .await
        .ok()
        .and_then(Result::ok)
        .context("无法连接此地址。请确认对方已打开 LANLink，并检查地址、端口和网络。")?;
    let mut conn = Connection::connect(socket, &state.private, true, false)
        .await
        .context("对方没有回应 LANLink 连接，请核对地址和端口。")?;
    let local = state.device.read().await.clone();
    ensure!(
        device_id(&conn.remote_key) != local.id,
        "这是本机地址，请输入另一台电脑的地址。"
    );
    let device = network::exchange_hello(&mut conn, &local)
        .await
        .context("无法确认对方的设备信息，请核对地址和端口。")?;
    let id = device.id.clone();
    let mut peers = state.manual_peers.write().await;
    if !peers.contains_key(&id)
        && peers.len() >= MAX_ENDPOINTS
        && let Some(oldest) = peers
            .iter()
            .min_by_key(|(_, obs)| obs.seen)
            .map(|(id, _)| id.clone())
    {
        peers.remove(&oldest);
    }
    peers.insert(
        id.clone(),
        Observation {
            peer: Peer {
                device,
                addresses: vec![address.ip().to_string()],
                port: address.port(),
                online: true,
                paired: false,
            },
            seen: now_ms(),
        },
    );
    drop(peers);
    state.changed();
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::state::test_state;
    use lanlink_transport::keypair;
    use std::sync::Arc;

    async fn agent(root: &std::path::Path) -> Result<Arc<State>> {
        let mut state = test_state(root).await?;
        let keys = keypair()?;
        state.private = keys.private;
        state.device.get_mut().id = device_id(&keys.public);
        Ok(Arc::new(state))
    }

    #[tokio::test]
    async fn manual_hint_is_not_trust_and_reconnect_requires_both_pins() -> Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let sender = agent(a.path()).await?;
        let receiver = agent(b.path()).await?;
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr()?.port());
        let server = tokio::spawn(network::listen(receiver.clone(), listener));
        let receiver_id = find(&sender, address).await?;
        let sender_id = sender.device.read().await.id.clone();
        assert_eq!(receiver.device.read().await.id, receiver_id);
        assert!(sender.store.trust(&receiver_id).await?.is_none());
        assert!(receiver.store.trust(&sender_id).await?.is_none());
        assert!(sender.pairings.lock().await.is_empty());
        assert!(receiver.pairings.lock().await.is_empty());
        assert!(
            network::dial(sender.clone(), receiver_id.clone(), false, None)
                .await
                .is_err()
        );

        // Both sources can refer to the same IP on different ports.
        let unused = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let closed_port = unused.local_addr()?.port();
        drop(unused);
        let reachable = sender
            .manual_peers
            .read()
            .await
            .get(&receiver_id)
            .unwrap()
            .clone();
        let mut unreachable = reachable.clone();
        unreachable.peer.port = closed_port;
        let mut discovered = reachable.clone();
        discovered.peer.addresses.push(address.ip().to_string());
        sender
            .observations
            .write()
            .await
            .insert(receiver_id.clone(), discovered);
        sender
            .manual_peers
            .write()
            .await
            .insert(receiver_id.clone(), unreachable.clone());
        let closed = SocketAddrV4::new(Ipv4Addr::LOCALHOST, closed_port);
        assert_eq!(
            sender.endpoints(&receiver_id, false).await,
            vec![std::net::SocketAddr::V4(closed), address.into()]
        );
        // The same pairing flow as a discovered peer, including one-sided approval.
        let local = sender.clone();
        let peer = receiver_id.clone();
        let task = tokio::spawn(async move { network::dial(local, peer, true, None).await });
        let wait_for_attempt = |state: Arc<State>| async move {
            timeout(Duration::from_secs(3), async {
                loop {
                    if let Some(attempt) = state.pairings.lock().await.values().next() {
                        break (attempt.value.code.clone(), attempt.decisions.clone());
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
        };
        let (local_code, local_approve) = wait_for_attempt(sender.clone()).await?;
        let (remote_code, remote_approve) = wait_for_attempt(receiver.clone()).await?;
        assert_eq!(local_code, remote_code);
        local_approve.send(true).await?;
        timeout(Duration::from_secs(3), async {
            while !receiver
                .pairings
                .lock()
                .await
                .values()
                .any(|p| p.value.remote_confirmed)
            {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(sender.store.trust(&receiver_id).await?.is_none());
        assert!(receiver.store.trust(&sender_id).await?.is_none());
        remote_approve.send(true).await?;
        let wait_until_ready = |state: Arc<State>, peer: String| async move {
            timeout(Duration::from_secs(3), async {
                loop {
                    if let Some(active) = state.active.lock().await.get(&peer) {
                        break active.stop.clone();
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
        };
        let stop = wait_until_ready(sender.clone(), receiver_id.clone()).await?;
        sender.observations.write().await.remove(&receiver_id);
        sender
            .manual_peers
            .write()
            .await
            .insert(receiver_id.clone(), reachable);
        stop.send(true)?;
        timeout(Duration::from_secs(3), task).await???;
        let offline = sender
            .peers()
            .await?
            .into_iter()
            .find(|p| p.device.id == receiver_id)
            .unwrap();
        assert!(offline.paired && !offline.online);

        sender
            .manual_peers
            .write()
            .await
            .get_mut(&receiver_id)
            .unwrap()
            .seen = 0;
        assert!(sender.endpoints(&receiver_id, false).await.is_empty());
        // Now mDNS is stale and the aged manual endpoint is still reachable.
        sender
            .observations
            .write()
            .await
            .insert(receiver_id.clone(), unreachable);
        assert_eq!(
            sender.endpoints(&receiver_id, true).await,
            vec![std::net::SocketAddr::V4(closed), address.into()]
        );
        let local = sender.clone();
        let peer = receiver_id.clone();
        let reconnect = tokio::spawn(async move { network::dial(local, peer, false, None).await });
        wait_until_ready(sender.clone(), receiver_id.clone()).await?;
        sender.observations.write().await.remove(&receiver_id);
        sender.revoke(&receiver_id).await?;
        let _ = timeout(Duration::from_secs(3), reconnect).await??;
        assert_eq!(find(&sender, address).await?, receiver_id);
        assert!(sender.store.trust(&receiver_id).await?.unwrap().revoked);
        assert!(
            network::dial(sender.clone(), receiver_id.clone(), false, None)
                .await
                .is_err()
        );
        assert!(!sender.active.lock().await.contains_key(&receiver_id));
        assert!(sender.pairings.lock().await.is_empty());
        let mut changed = sender.events.subscribe();
        sender
            .manual_peers
            .write()
            .await
            .get_mut(&receiver_id)
            .unwrap()
            .seen = 0;
        expire_unpaired(&sender, &sender.store.trusts().await?).await;
        changed.try_recv()?;
        assert!(sender.endpoints(&receiver_id, true).await.is_empty());
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn identity_change_at_manual_address_is_rejected_on_redial() -> Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        let c = tempfile::tempdir()?;
        let sender = agent(a.path()).await?;
        let receiver = agent(b.path()).await?;
        let other = agent(c.path()).await?;
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr()?.port());
        let next_device = other.clone();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await?;
            let mut conn = Connection::connect(socket, &receiver.private, false, false).await?;
            network::exchange_hello(&mut conn, &*receiver.device.read().await).await?;
            drop(conn);
            // A different device has now acquired the same address.
            let (socket, _) = listener.accept().await?;
            Connection::connect(socket, &next_device.private, false, false).await?;
            Ok::<_, anyhow::Error>(())
        });
        let id = find(&sender, address).await?;
        // The same endpoint in both sources is dialled only once.
        let hint = sender.manual_peers.read().await.get(&id).unwrap().clone();
        sender.observations.write().await.insert(id.clone(), hint);
        assert_eq!(
            sender.endpoints(&id, true).await,
            vec![std::net::SocketAddr::V4(address)]
        );
        let error = network::dial(sender.clone(), id.clone(), false, None)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("discovered identity does not match Noise key")
        );
        assert!(sender.active.lock().await.is_empty());
        assert!(other.active.lock().await.is_empty());
        server.await??;
        Ok(())
    }
    #[test]
    fn accepts_only_a_single_lan_ipv4_endpoint() {
        for (input, result) in [
            (" 192.168.0.4 ", "192.168.0.4:38762"),
            ("169.254.1.7:52133", "169.254.1.7:52133"),
            ("10.1.0.9:65535", "10.1.0.9:65535"),
        ] {
            assert_eq!(parse_endpoint(input).unwrap().to_string(), result);
        }
        for input in [
            "",
            "192.168.0.4:0",
            "192.168.0.4:65536",
            "127.0.0.1",
            "8.8.8.8",
            "localhost",
            "0.0.0.0",
            "224.0.0.1",
            "[::1]:38762",
            "http://10.0.0.8/",
            "10.0.0.0/24",
            "10.0.0.1,10.0.0.2",
        ] {
            assert!(parse_endpoint(input).is_err(), "{input}");
        }
    }
}
