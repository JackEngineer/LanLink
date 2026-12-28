use crate::state::{Observation, State};
use anyhow::{Context, Result, ensure};
use lanlink_protocol::*;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::{
    collections::{HashMap, HashSet},
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
};
use tokio::{
    net::UdpSocket,
    sync::Mutex,
    task::JoinHandle,
    time::{Duration, Instant, interval},
};
use tokio_util::sync::CancellationToken;

const SERVICE: &str = "_lanlink._tcp.local.";
const MAX_OBSERVATIONS: usize = 256;
const DISCOVERY_MAGIC: &str = "lanlink-discovery-v1";
const MAX_PACKET_BYTES: usize = 2048;
const MAX_PACKET_ADDRESSES: usize = 8;

/// UDP 局域网广播发现端口（紧邻默认 HTTP 38761 与 TCP 38762）。
pub const UDP_DISCOVERY_PORT: u16 = 38763;
/// UDP 心跳广播周期，确保新设备上线 3 秒内自动出现。
pub const UDP_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(2);
/// 节点心跳超时时间（12 秒，落在 10–15 秒区间内）。
pub const PEER_TIMEOUT_MS: i64 = 12_000;
/// 过期节点与网卡快照巡检间隔。
const CLEANUP_INTERVAL: Duration = Duration::from_secs(2);
/// 同一来源收到 Probe 后的最小回复间隔，防止广播风暴。
const PROBE_REPLY_COOLDOWN: Duration = Duration::from_millis(300);

/// 发现通道来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiscoverySource {
    Mdns,
    UdpBroadcast,
}

/// 单个本地 IPv4 网卡信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInterface {
    pub name: String,
    pub ip: Ipv4Addr,
    pub netmask: Option<Ipv4Addr>,
    pub broadcast: Option<Ipv4Addr>,
}

/// 经过筛选的本机物理局域网网卡快照。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InterfaceSnapshot {
    pub interfaces: Vec<NetworkInterface>,
    pub local_ips: Vec<Ipv4Addr>,
    pub vpn_or_virtual_detected: bool,
    pub multiple_subnets: bool,
}

/// UDP 局域网广播报文类型。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryPacketKind {
    Announce,
    Probe,
    Bye,
}

/// UDP 局域网发现广播报文。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveryPacket {
    pub magic: String,
    pub kind: DiscoveryPacketKind,
    pub id: String,
    pub name: String,
    pub platform: String,
    pub tcp_port: u16,
    #[serde(default)]
    pub addresses: Vec<String>,
    pub version: String,
}

impl DiscoveryPacket {
    /// 构造本机发现报文。
    pub fn new(
        kind: DiscoveryPacketKind,
        device: &Device,
        tcp_port: u16,
        local_ips: &[Ipv4Addr],
    ) -> Self {
        Self {
            magic: DISCOVERY_MAGIC.into(),
            kind,
            id: device.id.clone(),
            name: sanitize_name(&device.name),
            platform: sanitize_platform(&device.platform),
            tcp_port,
            addresses: local_ips
                .iter()
                .copied()
                .filter(|ip| is_lan_private_ipv4(*ip))
                .take(MAX_PACKET_ADDRESSES)
                .map(|ip| ip.to_string())
                .collect(),
            version: VERSION.into(),
        }
    }
}

/// 编码 UDP 发现报文并校验体积限制。
pub fn encode_packet(packet: &DiscoveryPacket) -> Result<Vec<u8>> {
    ensure!(
        packet.magic == DISCOVERY_MAGIC,
        "invalid discovery packet magic"
    );
    ensure!(valid_id(&packet.id), "invalid discovery device id");
    ensure!(
        packet.kind == DiscoveryPacketKind::Bye || packet.tcp_port != 0,
        "discovery packet requires non-zero tcp_port"
    );
    let bytes = serde_json::to_vec(packet)?;
    ensure!(
        bytes.len() <= MAX_PACKET_BYTES,
        "discovery packet exceeds size limit"
    );
    Ok(bytes)
}

/// 解码并清洗 UDP 发现报文。
pub fn decode_packet(bytes: &[u8]) -> Result<DiscoveryPacket> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_PACKET_BYTES,
        "invalid discovery packet length"
    );
    let mut packet: DiscoveryPacket =
        serde_json::from_slice(bytes).context("malformed discovery packet")?;
    ensure!(
        packet.magic == DISCOVERY_MAGIC,
        "unexpected discovery packet magic"
    );
    ensure!(valid_id(&packet.id), "invalid discovery device id");
    if packet.kind != DiscoveryPacketKind::Bye {
        ensure!(
            packet.tcp_port != 0,
            "discovery packet tcp_port must be non-zero"
        );
    }
    packet.name = sanitize_name(&packet.name);
    packet.platform = sanitize_platform(&packet.platform);
    packet.addresses = packet
        .addresses
        .into_iter()
        .filter_map(|raw| raw.parse::<Ipv4Addr>().ok())
        .filter(|ip| is_lan_private_ipv4(*ip))
        .take(MAX_PACKET_ADDRESSES)
        .map(|ip| ip.to_string())
        .collect();
    Ok(packet)
}

fn sanitize_name(raw: &str) -> String {
    let clean: String = raw.chars().filter(|c| !c.is_control()).take(80).collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        "LANLink device".into()
    } else {
        trimmed.into()
    }
}

fn sanitize_platform(raw: &str) -> String {
    let clean: String = raw.chars().filter(|c| !c.is_control()).take(32).collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        "unknown".into()
    } else {
        trimmed.into()
    }
}

/// 判断是否为真实私有局域网 IPv4（严格 RFC1918：192.168/16、10/8、172.16/12）。
/// 自动排除回环（127/8）、链路本地（169.254/16）、CGNAT（100.64/10）与公网地址。
pub fn is_lan_private_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_private()
}

fn is_loopback_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower == "lo"
        || lower.starts_with("lo") && lower[2..].bytes().all(|b| b.is_ascii_digit())
        || lower.contains("loopback")
}

/// 判断网卡名是否属于常见虚拟网卡或 VPN 隧道接口（跨 macOS / Windows / Linux）。
pub fn is_virtual_or_vpn_interface(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() || is_loopback_name(&lower) {
        return true;
    }

    // 常见前缀（注意带数字/分隔符边界，避免误杀物理网卡名）
    let prefix_with_digit = |prefix: &str| {
        lower.starts_with(prefix)
            && lower[prefix.len()..]
                .bytes()
                .next()
                .is_none_or(|b| b.is_ascii_digit() || b == b'-' || b == b'_' || b == b' ')
    };

    if [
        "utun", "awdl", "llw", "anpi", "ap", "bridge", "gif", "stf", "ipsec", "ppp", "feth",
        "vmenet", "pktap", "tun", "tap", "wg", "zt", "veth", "virbr", "vmnet", "vboxnet", "cni",
        "flannel", "cali", "cilium", "podman", "docker", "br-", "br",
    ]
    .into_iter()
    .any(prefix_with_digit)
    {
        return true;
    }

    // 常见 VPN / 虚拟网卡名称关键词（重点覆盖 Windows 适配器名与主流代理/虚拟化软件）
    [
        "tailscale",
        "wireguard",
        "wintun",
        "zerotier",
        "openvpn",
        "anyconnect",
        "nordlynx",
        "proton",
        "cloudflare",
        "warp",
        "clash",
        "mihomo",
        "sing-box",
        "singbox",
        "shadowsocks",
        "v2ray",
        "surge",
        "hamachi",
        "radmin",
        "vpn",
        "vethernet",
        "hyper-v",
        "wsl",
        "vmware",
        "virtualbox",
        "vbox",
        "docker",
        "npcap",
        "teredo",
        "isatap",
        "sangfor",
        "easyconnect",
        "fortinet",
        "virtual",
        "tunnel",
    ]
    .into_iter()
    .any(|keyword| lower.contains(keyword))
}

fn private_subnet_rank(ip: Ipv4Addr) -> u8 {
    let [a, b, ..] = ip.octets();
    if a == 192 && b == 168 {
        0
    } else if a == 10 {
        1
    } else if a == 172 && (16..=31).contains(&b) {
        2
    } else {
        3
    }
}

fn physical_name_rank(name: &str) -> u8 {
    let lower = name.trim().to_ascii_lowercase();
    if lower.starts_with("en")
        || lower.starts_with("eth")
        || lower.starts_with("wlan")
        || lower.starts_with("wl")
        || lower.contains("wi-fi")
        || lower.contains("wifi")
        || lower.contains("ethernet")
        || lower.contains("以太网")
        || lower.contains("无线")
    {
        0
    } else {
        1
    }
}

fn subnet_key(ip: Ipv4Addr, netmask: Option<Ipv4Addr>) -> u32 {
    let mask = netmask
        .map(u32::from)
        .filter(|&m| m != 0 && m != u32::MAX)
        .unwrap_or(0xffff_ff00);
    u32::from(ip) & mask
}

/// 筛选真实物理局域网 IPv4 接口，过滤回环、链路本地（169.254.x.x）及常见 VPN/虚拟网卡，并按优先级排序。
pub fn select_lan_interfaces(raw: Vec<NetworkInterface>) -> InterfaceSnapshot {
    let mut vpn_or_virtual_detected = false;
    let mut physical = Vec::new();

    for iface in raw {
        if iface.ip.is_loopback() || is_loopback_name(&iface.name) {
            continue;
        }
        if is_virtual_or_vpn_interface(&iface.name) {
            // 仅当虚拟/VPN 接口存在实际非回环 IP（含 CGNAT 100.64/10、私有 IP 等）时记为存在干扰
            if !iface.ip.is_unspecified() && !iface.ip.is_link_local() {
                vpn_or_virtual_detected = true;
            }
            continue;
        }
        if !is_lan_private_ipv4(iface.ip) {
            continue;
        }
        physical.push(iface);
    }

    physical.sort_by(|a, b| {
        private_subnet_rank(a.ip)
            .cmp(&private_subnet_rank(b.ip))
            .then_with(|| physical_name_rank(&a.name).cmp(&physical_name_rank(&b.name)))
            .then_with(|| a.ip.cmp(&b.ip))
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut seen_ips = HashSet::new();
    physical.retain(|iface| seen_ips.insert(iface.ip));

    let subnets: HashSet<u32> = physical
        .iter()
        .map(|iface| subnet_key(iface.ip, iface.netmask))
        .collect();
    let local_ips = physical.iter().map(|iface| iface.ip).collect();

    InterfaceSnapshot {
        interfaces: physical,
        local_ips,
        vpn_or_virtual_detected,
        multiple_subnets: subnets.len() > 1,
    }
}

/// 采集当前系统的 IPv4 网卡并筛选出可用物理局域网接口快照。
pub fn inspect_local_interfaces() -> InterfaceSnapshot {
    let raw = match if_addrs::get_if_addrs() {
        Ok(addrs) => addrs
            .into_iter()
            .filter_map(|iface| match iface.addr {
                if_addrs::IfAddr::V4(v4) => Some(NetworkInterface {
                    name: iface.name,
                    ip: v4.ip,
                    netmask: Some(v4.netmask),
                    broadcast: v4.broadcast,
                }),
                if_addrs::IfAddr::V6(_) => None,
            })
            .collect(),
        Err(error) => {
            tracing::warn!(%error, "failed to enumerate local network interfaces");
            Vec::new()
        }
    };
    select_lan_interfaces(raw)
}

/// 计算指定网卡的 IPv4 定向广播地址。
pub fn compute_broadcast_addr(
    ip: Ipv4Addr,
    netmask: Option<Ipv4Addr>,
    explicit: Option<Ipv4Addr>,
) -> Option<Ipv4Addr> {
    if let Some(bcast) = explicit
        && !bcast.is_unspecified()
        && !bcast.is_loopback()
        && bcast != ip
    {
        return Some(bcast);
    }
    let mask = netmask
        .map(u32::from)
        .filter(|&m| m != 0 && m != u32::MAX)
        .unwrap_or(0xffff_ff00);
    let calculated = Ipv4Addr::from(u32::from(ip) | !mask);
    if calculated != ip && !calculated.is_loopback() {
        Some(calculated)
    } else {
        None
    }
}

/// 收集 UDP 广播发送目标列表：每块物理网卡对应的定向广播地址与 255.255.255.255。
pub fn collect_broadcast_targets(
    snapshot: &InterfaceSnapshot,
) -> Vec<(Option<Ipv4Addr>, Ipv4Addr)> {
    let mut targets = Vec::new();
    let mut seen = HashSet::new();

    for iface in &snapshot.interfaces {
        if let Some(bcast) = compute_broadcast_addr(iface.ip, iface.netmask, iface.broadcast)
            && seen.insert((Some(iface.ip), bcast))
        {
            targets.push((Some(iface.ip), bcast));
        }
        if seen.insert((Some(iface.ip), Ipv4Addr::BROADCAST)) {
            targets.push((Some(iface.ip), Ipv4Addr::BROADCAST));
        }
    }

    // 兜底：通过主 socket 发往全网广播与各子网定向广播
    for iface in &snapshot.interfaces {
        if let Some(bcast) = compute_broadcast_addr(iface.ip, iface.netmask, iface.broadcast)
            && seen.insert((None, bcast))
        {
            targets.push((None, bcast));
        }
    }
    if seen.insert((None, Ipv4Addr::BROADCAST)) {
        targets.push((None, Ipv4Addr::BROADCAST));
    }

    targets
}

/// 对同一设备的多个候选 IPv4 地址按可达性优选排序并去重。
/// 优先级：与本机物理网卡同子网 > UDP 实测来源 IP > 192.168/16 > 10/8 > 172.16/12 > IP 字典序。
pub fn rank_peer_addresses(
    candidates: &[Ipv4Addr],
    direct_src: Option<Ipv4Addr>,
    local_ifaces: &[NetworkInterface],
) -> Vec<String> {
    let mut valid: Vec<Ipv4Addr> = candidates
        .iter()
        .copied()
        .chain(direct_src)
        .filter(|ip| is_lan_private_ipv4(*ip))
        .collect();

    valid.sort_by(|a, b| {
        let a_same = local_ifaces
            .iter()
            .any(|iface| subnet_key(*a, iface.netmask) == subnet_key(iface.ip, iface.netmask));
        let b_same = local_ifaces
            .iter()
            .any(|iface| subnet_key(*b, iface.netmask) == subnet_key(iface.ip, iface.netmask));
        let a_direct = direct_src == Some(*a);
        let b_direct = direct_src == Some(*b);

        b_same
            .cmp(&a_same)
            .then_with(|| b_direct.cmp(&a_direct))
            .then_with(|| private_subnet_rank(*a).cmp(&private_subnet_rank(*b)))
            .then_with(|| a.cmp(b))
    });
    valid.dedup();
    valid.into_iter().map(|ip| ip.to_string()).collect()
}

#[derive(Debug, Clone)]
struct ChannelRecord {
    name: String,
    platform: String,
    port: u16,
    addresses: Vec<Ipv4Addr>,
    direct_src: Option<Ipv4Addr>,
    seen_ms: i64,
    fullname: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct PeerEntry {
    channels: HashMap<DiscoverySource, ChannelRecord>,
    ever_seen_udp: bool,
}

/// 统一多通道发现注册表：按设备唯一 ID 强制去重、地址优选与心跳超时清理。
#[derive(Debug, Default)]
pub struct DiscoveryRegistry {
    entries: HashMap<String, PeerEntry>,
    mdns_names: HashMap<String, String>,
}

impl DiscoveryRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 记录 mDNS 发现的设备观测，与已有通道按设备 ID 合并。
    pub fn record_mdns(
        &mut self,
        fullname: &str,
        device: Device,
        addresses: Vec<Ipv4Addr>,
        port: u16,
        now: i64,
    ) -> bool {
        if !valid_id(&device.id) || port == 0 {
            return false;
        }
        let filtered: Vec<Ipv4Addr> = addresses
            .into_iter()
            .filter(|ip| is_lan_private_ipv4(*ip))
            .collect();
        if filtered.is_empty() {
            return false;
        }
        if (self.entries.len() >= MAX_OBSERVATIONS && !self.entries.contains_key(&device.id))
            || (self.mdns_names.len() >= MAX_OBSERVATIONS
                && !self
                    .mdns_names
                    .values()
                    .any(|existing| existing == &device.id))
            || self
                .mdns_names
                .get(fullname)
                .is_some_and(|existing| existing != &device.id)
        {
            return false;
        }

        self.mdns_names.retain(|_, existing| existing != &device.id);
        self.mdns_names
            .insert(fullname.to_owned(), device.id.clone());

        let entry = self.entries.entry(device.id).or_default();
        entry.channels.insert(
            DiscoverySource::Mdns,
            ChannelRecord {
                name: sanitize_name(&device.name),
                platform: sanitize_platform(&device.platform),
                port,
                addresses: filtered,
                direct_src: None,
                seen_ms: now,
                fullname: Some(fullname.to_owned()),
            },
        );
        true
    }

    /// 移除指定 mDNS 实例对应的通道观测；若该设备不再有其他存活通道则整条移出。
    pub fn remove_mdns(&mut self, fullname: &str) -> bool {
        let Some(id) = self.mdns_names.remove(fullname) else {
            return false;
        };
        let mut changed = false;
        let remove_entry = if let Some(entry) = self.entries.get_mut(&id) {
            changed = entry.channels.remove(&DiscoverySource::Mdns).is_some();
            entry.channels.is_empty()
        } else {
            false
        };
        if remove_entry {
            self.entries.remove(&id);
        }
        changed
    }

    /// 记录 UDP 广播发现的设备观测，与已有通道按设备 ID 合并。
    pub fn record_udp(&mut self, packet: &DiscoveryPacket, src_ip: Ipv4Addr, now: i64) -> bool {
        if !valid_id(&packet.id) || packet.tcp_port == 0 {
            return false;
        }
        if self.entries.len() >= MAX_OBSERVATIONS && !self.entries.contains_key(&packet.id) {
            return false;
        }

        let mut addresses: Vec<Ipv4Addr> = packet
            .addresses
            .iter()
            .filter_map(|raw| raw.parse::<Ipv4Addr>().ok())
            .filter(|ip| is_lan_private_ipv4(*ip))
            .collect();
        let direct_src = is_lan_private_ipv4(src_ip).then_some(src_ip);
        if let Some(ip) = direct_src
            && !addresses.contains(&ip)
        {
            addresses.push(ip);
        }
        if addresses.is_empty() {
            return false;
        }

        let entry = self.entries.entry(packet.id.clone()).or_default();
        entry.ever_seen_udp = true;
        entry.channels.insert(
            DiscoverySource::UdpBroadcast,
            ChannelRecord {
                name: sanitize_name(&packet.name),
                platform: sanitize_platform(&packet.platform),
                port: packet.tcp_port,
                addresses,
                direct_src,
                seen_ms: now,
                fullname: None,
            },
        );
        true
    }

    /// 收到对端优雅下线 Bye 报文时，立即清除其所有发现通道记录。
    pub fn handle_bye(&mut self, id: &str) -> bool {
        self.mdns_names.retain(|_, existing| existing != id);
        self.entries.remove(id).is_some()
    }

    /// 清理心跳超时的设备记录（10–15 秒内），避免留下僵尸在线态。
    /// 当曾经活跃过 UDP 心跳的设备心跳超时后，同时清理陈旧的 mDNS 缓存记录。
    pub fn prune_expired(&mut self, now: i64, ttl_ms: i64) -> Vec<String> {
        let mut changed_ids = Vec::new();
        let mut empty_ids = Vec::new();

        for (id, entry) in &mut self.entries {
            let udp_expired = entry
                .channels
                .get(&DiscoverySource::UdpBroadcast)
                .is_some_and(|record| now.saturating_sub(record.seen_ms) > ttl_ms);
            if udp_expired {
                entry.channels.remove(&DiscoverySource::UdpBroadcast);
                // 双通道设备 UDP 心跳超时说明对端已离线或断网，同步移除陈旧 mDNS 缓存
                if let Some(mdns) = entry.channels.get(&DiscoverySource::Mdns)
                    && now.saturating_sub(mdns.seen_ms) > ttl_ms
                {
                    if let Some(fullname) = &mdns.fullname {
                        self.mdns_names.remove(fullname);
                    }
                    entry.channels.remove(&DiscoverySource::Mdns);
                }
                changed_ids.push(id.clone());
            } else if entry.ever_seen_udp
                && !entry.channels.contains_key(&DiscoverySource::UdpBroadcast)
                && let Some(mdns) = entry.channels.get(&DiscoverySource::Mdns)
                && now.saturating_sub(mdns.seen_ms) > ttl_ms
            {
                if let Some(fullname) = &mdns.fullname {
                    self.mdns_names.remove(fullname);
                }
                entry.channels.remove(&DiscoverySource::Mdns);
                changed_ids.push(id.clone());
            }

            if entry.channels.is_empty() {
                empty_ids.push(id.clone());
            }
        }

        for id in empty_ids {
            self.mdns_names.retain(|_, existing| existing != &id);
            self.entries.remove(&id);
        }

        changed_ids
    }

    /// 生成按设备 ID 严格去重、地址优选排序后的观测映射。
    pub fn to_observations(
        &self,
        local_ifaces: &[NetworkInterface],
    ) -> HashMap<String, Observation> {
        let mut out = HashMap::with_capacity(self.entries.len());
        for (id, entry) in &self.entries {
            let Some(latest) = entry.channels.values().max_by_key(|record| record.seen_ms) else {
                continue;
            };
            let mut candidates = Vec::new();
            let mut direct_src = None;
            for (source, record) in &entry.channels {
                candidates.extend(record.addresses.iter().copied());
                if *source == DiscoverySource::UdpBroadcast && record.direct_src.is_some() {
                    direct_src = record.direct_src;
                }
            }
            let addresses = rank_peer_addresses(&candidates, direct_src, local_ifaces);
            if addresses.is_empty() {
                continue;
            }
            out.insert(
                id.clone(),
                Observation {
                    peer: Peer {
                        device: Device {
                            id: id.clone(),
                            name: latest.name.clone(),
                            platform: latest.platform.clone(),
                        },
                        addresses,
                        port: latest.port,
                        online: true,
                        paired: false,
                    },
                    seen: latest.seen_ms,
                },
            );
        }
        out
    }
}

/// 生成初始诊断状态（用于启动初始化与单测状态构造）。
pub fn initial_status(tcp_port: u16, enabled: bool) -> DiscoveryStatus {
    let now = now_ms();
    let state = if enabled {
        ChannelState::Active
    } else {
        ChannelState::Disabled
    };
    DiscoveryStatus {
        local_ip: None,
        local_ips: Vec::new(),
        tcp_port,
        udp_port: UDP_DISCOVERY_PORT,
        platform: std::env::consts::OS.into(),
        mdns: ChannelHealth {
            status: state,
            error: None,
        },
        udp: ChannelHealth {
            status: state,
            error: None,
        },
        vpn_or_virtual_detected: false,
        multiple_subnets: false,
        started_at: now,
        last_refresh_at: now,
        hints: Vec::new(),
    }
}

/// 判断系统 I/O 错误是否疑似 macOS 本地网络权限拦截。
pub fn looks_like_macos_permission_error(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    // macOS 上本地网络权限被拒时常见 EPERM(1)、EACCES(13)、EHOSTUNREACH(65)
    matches!(error.raw_os_error(), Some(1 | 13 | 65))
}

/// 根据当前平台、网卡快照及通道健康度生成诊断状态与排查提示。
#[allow(clippy::too_many_arguments)]
pub fn build_discovery_status(
    platform: &str,
    snapshot: &InterfaceSnapshot,
    tcp_port: u16,
    udp_port: u16,
    mdns: ChannelHealth,
    udp: ChannelHealth,
    macos_permission_suspected: bool,
    started_at: i64,
    last_refresh_at: i64,
) -> DiscoveryStatus {
    let local_ips: Vec<String> = snapshot.local_ips.iter().map(ToString::to_string).collect();
    let local_ip = local_ips.first().cloned();
    let mut hints = Vec::new();
    let os = platform.to_ascii_lowercase();

    if local_ips.is_empty() {
        hints.push(DiscoveryHint {
            kind: DiscoveryHintKind::NoLanInterface,
            title: "未检测到可用局域网 IP".into(),
            detail: "请确认本机已连接 Wi-Fi 或有线局域网（已自动排除回环、169.254 链路本地与虚拟网卡）。".into(),
        });
    }

    if os == "macos"
        && (macos_permission_suspected
            || udp.status == ChannelState::Error
            || mdns.status == ChannelState::Error)
    {
        hints.push(DiscoveryHint {
            kind: DiscoveryHintKind::MacosLocalNetworkPermission,
            title: "请检查 macOS 本地网络权限".into(),
            detail: "前往「系统设置 → 隐私与安全性 → 本地网络」，确认已允许 LANLink 访问本地网络。"
                .into(),
        });
    }

    if os == "windows" && (udp.status == ChannelState::Error || mdns.status == ChannelState::Error)
    {
        hints.push(DiscoveryHint {
            kind: DiscoveryHintKind::WindowsFirewall,
            title: "请检查 Windows 防火墙".into(),
            detail: format!(
                "请在 Windows Defender 防火墙中允许 LANLink 在专用网络通信（TCP {tcp_port}、UDP {udp_port} / 5353）。"
            ),
        });
    }

    if snapshot.vpn_or_virtual_detected || snapshot.multiple_subnets {
        hints.push(DiscoveryHint {
            kind: DiscoveryHintKind::MultiNicOrVpn,
            title: "检测到 VPN 或多网卡环境".into(),
            detail: "已自动过滤虚拟网卡并优先私有局域网 IP。若两台设备不在同一网段，请暂时关闭代理/VPN 隧道模式后刷新。".into(),
        });
    }

    if udp.status == ChannelState::Error {
        let reason = udp
            .error
            .as_deref()
            .unwrap_or("UDP 局域网广播端口绑定或发送失败");
        hints.push(DiscoveryHint {
            kind: DiscoveryHintKind::UdpBroadcastError,
            title: "UDP 局域网广播受阻".into(),
            detail: format!("UDP 发现通道异常：{reason}。"),
        });
    }

    if mdns.status == ChannelState::Error {
        let reason = mdns.error.as_deref().unwrap_or("mDNS 服务不可用");
        hints.push(DiscoveryHint {
            kind: DiscoveryHintKind::MdnsError,
            title: "mDNS 发现异常".into(),
            detail: format!("mDNS 通道异常：{reason}（已自动启用 UDP 广播兜底）。"),
        });
    }

    DiscoveryStatus {
        local_ip,
        local_ips,
        tcp_port,
        udp_port,
        platform: platform.into(),
        mdns,
        udp,
        vpn_or_virtual_detected: snapshot.vpn_or_virtual_detected,
        multiple_subnets: snapshot.multiple_subnets,
        started_at,
        last_refresh_at,
        hints,
    }
}

fn service(device: &Device, port: u16, incarnation: &str) -> Result<ServiceInfo> {
    let mut end = device.name.len().min(250);
    while !device.name.is_char_boundary(end) {
        end -= 1;
    }
    let properties = [
        ("id", device.id.as_str()),
        ("name", &device.name[..end]),
        ("os", device.platform.as_str()),
        ("version", VERSION),
    ];
    Ok(ServiceInfo::new(
        SERVICE,
        &format!("{}-{incarnation}", &device.id[..16]),
        &format!("lanlink-{}-{incarnation}.local.", &device.id[..16]),
        "",
        port,
        &properties[..],
    )?
    .enable_addr_auto())
}

fn bind_udp_socket(bind_addr: SocketAddrV4, reuse: bool) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    if reuse {
        socket.set_reuse_address(true)?;
        #[cfg(all(unix, not(target_os = "solaris"), not(target_os = "illumos")))]
        let _ = socket.set_reuse_port(true);
    }
    socket.set_broadcast(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&SockAddr::from(bind_addr))?;
    let std_udp: std::net::UdpSocket = socket.into();
    UdpSocket::from_std(std_udp)
}

async fn send_broadcast_packet(
    main_socket: &UdpSocket,
    snapshot: &InterfaceSnapshot,
    payload: &[u8],
    dest_port: u16,
) -> (usize, Option<io::Error>, bool) {
    let targets = collect_broadcast_targets(snapshot);
    let mut sent = 0usize;
    let mut last_error: Option<io::Error> = None;
    let mut macos_perm_suspected = false;

    for (iface_ip, target_ip) in targets {
        let dest = SocketAddr::V4(SocketAddrV4::new(target_ip, dest_port));
        let result = if let Some(local_ip) = iface_ip {
            match bind_udp_socket(SocketAddrV4::new(local_ip, 0), false) {
                Ok(sock) => sock.send_to(payload, dest).await,
                Err(error) => Err(error),
            }
        } else {
            main_socket.send_to(payload, dest).await
        };

        match result {
            Ok(_) => sent += 1,
            Err(error) => {
                if cfg!(target_os = "macos") && looks_like_macos_permission_error(&error) {
                    macos_perm_suspected = true;
                }
                last_error = Some(error);
            }
        }
    }

    (sent, last_error, macos_perm_suspected)
}

struct SharedDiscovery {
    registry: DiscoveryRegistry,
    managed_ids: HashSet<String>,
    snapshot: InterfaceSnapshot,
    mdns_health: ChannelHealth,
    udp_health: ChannelHealth,
    udp_bind_error: Option<String>,
    macos_permission_suspected: bool,
    started_at: i64,
    last_refresh_at: i64,
}

impl SharedDiscovery {
    async fn sync_state(&mut self, state: &State, notify_if_unchanged: bool) {
        let next_obs = self.registry.to_observations(&self.snapshot.interfaces);
        let mut obs_changed = false;
        {
            let mut observations = state.observations.write().await;
            let stale_ids: Vec<String> = self
                .managed_ids
                .iter()
                .filter(|id| !next_obs.contains_key(*id))
                .cloned()
                .collect();
            for id in stale_ids {
                if observations.remove(&id).is_some() {
                    obs_changed = true;
                }
                self.managed_ids.remove(&id);
            }
            for (id, obs) in next_obs {
                let changed = observations.get(&id).is_none_or(|existing| {
                    existing.peer.device != obs.peer.device
                        || existing.peer.addresses != obs.peer.addresses
                        || existing.peer.port != obs.peer.port
                        || existing.peer.online != obs.peer.online
                });
                if changed {
                    obs_changed = true;
                }
                observations.insert(id.clone(), obs);
                self.managed_ids.insert(id);
            }
        }

        let next_status = build_discovery_status(
            std::env::consts::OS,
            &self.snapshot,
            state.tcp_port,
            UDP_DISCOVERY_PORT,
            self.mdns_health.clone(),
            self.udp_health.clone(),
            self.macos_permission_suspected,
            self.started_at,
            self.last_refresh_at,
        );
        let mut status_guard = state.discovery.write().await;
        let status_changed = *status_guard != next_status;
        if status_changed {
            *status_guard = next_status;
        }
        drop(status_guard);

        if obs_changed || status_changed || notify_if_unchanged {
            state.changed();
        }
    }
}

/// 发现子系统句柄，负责优雅退出时发送 Bye 广播并关闭后台任务与 mDNS 守护进程。
pub struct DiscoveryHandle {
    mdns: Option<ServiceDaemon>,
    shutdown: CancellationToken,
    tasks: Vec<JoinHandle<()>>,
}

impl DiscoveryHandle {
    /// 优雅停止发现服务：发送 Bye 通知、结束后台任务并关闭 mDNS。
    pub async fn shutdown(self) {
        self.shutdown.cancel();
        for task in self.tasks {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
        if let Some(mdns) = self.mdns
            && let Ok(stopped) = mdns.shutdown()
            && !matches!(
                tokio::time::timeout(Duration::from_secs(3), stopped.recv_async()).await,
                Ok(Ok(_))
            )
        {
            tracing::warn!("mDNS shutdown did not complete within three seconds");
        }
    }
}

/// 主动刷新一次本机诊断信息并唤醒发现任务立即重探。
pub async fn trigger_refresh(state: &State) -> DiscoveryStatus {
    let snapshot = inspect_local_interfaces();
    let now = now_ms();
    {
        let mut status = state.discovery.write().await;
        let mdns = status.mdns.clone();
        let udp = status.udp.clone();
        let started_at = status.started_at;
        let macos_suspected = status
            .hints
            .iter()
            .any(|hint| hint.kind == DiscoveryHintKind::MacosLocalNetworkPermission);
        *status = build_discovery_status(
            std::env::consts::OS,
            &snapshot,
            state.tcp_port,
            UDP_DISCOVERY_PORT,
            mdns,
            udp,
            macos_suspected,
            started_at,
            now,
        );
    }
    state.discovery_refresh.notify_waiters();
    state.changed();
    state.discovery.read().await.clone()
}

/// 启动双通道自动发现（mDNS + UDP 局域网广播与心跳）。
/// 任何单一通道初始化失败只会记录诊断错误，不会拖垮另一通道或整个 Agent。
pub async fn start(state: Arc<State>, enabled: bool) -> DiscoveryHandle {
    let shutdown = CancellationToken::new();
    let started_at = now_ms();
    let snapshot = inspect_local_interfaces();

    if !enabled {
        let disabled = ChannelHealth {
            status: ChannelState::Disabled,
            error: None,
        };
        let status = build_discovery_status(
            std::env::consts::OS,
            &snapshot,
            state.tcp_port,
            UDP_DISCOVERY_PORT,
            disabled.clone(),
            disabled,
            false,
            started_at,
            started_at,
        );
        *state.discovery.write().await = status;
        return DiscoveryHandle {
            mdns: None,
            shutdown,
            tasks: Vec::new(),
        };
    }

    let incarnation = uuid::Uuid::new_v4().simple().to_string();
    let (mdns_daemon, mdns_receiver, mdns_health) = match ServiceDaemon::new() {
        Ok(daemon) => {
            let local_device = state.device.read().await.clone();
            let reg_res = service(&local_device, state.tcp_port, &incarnation)
                .and_then(|info| daemon.register(info).map_err(anyhow::Error::from));
            let browse_res = daemon.browse(SERVICE).map_err(anyhow::Error::from);
            match (reg_res, browse_res) {
                (Ok(()), Ok(receiver)) => (
                    Some(daemon),
                    Some(receiver),
                    ChannelHealth {
                        status: ChannelState::Active,
                        error: None,
                    },
                ),
                (Err(error), _) | (_, Err(error)) => {
                    tracing::warn!(%error, "mDNS registration or browse failed; falling back to UDP broadcast");
                    let _ = daemon.shutdown();
                    (
                        None,
                        None,
                        ChannelHealth {
                            status: ChannelState::Error,
                            error: Some(error.to_string()),
                        },
                    )
                }
            }
        }
        Err(error) => {
            tracing::warn!(%error, "mDNS daemon unavailable; falling back to UDP broadcast");
            (
                None,
                None,
                ChannelHealth {
                    status: ChannelState::Error,
                    error: Some(error.to_string()),
                },
            )
        }
    };

    let (udp_socket, udp_bind_error, udp_health, macos_perm_suspected) = match bind_udp_socket(
        SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, UDP_DISCOVERY_PORT),
        true,
    ) {
        Ok(socket) => (
            Some(Arc::new(socket)),
            None,
            ChannelHealth {
                status: ChannelState::Active,
                error: None,
            },
            false,
        ),
        Err(bind_err) => {
            let perm_suspected =
                cfg!(target_os = "macos") && looks_like_macos_permission_error(&bind_err);
            tracing::warn!(
                error = %bind_err,
                port = UDP_DISCOVERY_PORT,
                "failed to bind fixed UDP discovery port; trying ephemeral fallback socket"
            );
            let fallback = bind_udp_socket(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0), false)
                .ok()
                .map(Arc::new);
            let err_msg = format!("无法绑定 UDP 端口 {UDP_DISCOVERY_PORT}（{bind_err}）");
            (
                fallback,
                Some(err_msg.clone()),
                ChannelHealth {
                    status: ChannelState::Error,
                    error: Some(err_msg),
                },
                perm_suspected,
            )
        }
    };

    let shared = Arc::new(Mutex::new(SharedDiscovery {
        registry: DiscoveryRegistry::new(),
        managed_ids: HashSet::new(),
        snapshot,
        mdns_health,
        udp_health,
        udp_bind_error,
        macos_permission_suspected: macos_perm_suspected,
        started_at,
        last_refresh_at: started_at,
    }));

    {
        let mut guard = shared.lock().await;
        guard.sync_state(&state, false).await;
    }

    let mut tasks = Vec::new();

    // 1. mDNS 接收与改名同步任务
    if let (Some(daemon), Some(receiver)) = (mdns_daemon.clone(), mdns_receiver) {
        let mdns_state = state.clone();
        let mdns_shared = shared.clone();
        let mdns_stop = shutdown.clone();
        let mdns_incarnation = incarnation.clone();
        tasks.push(tokio::spawn(async move {
            let mut tick = interval(Duration::from_secs(10));
            let mut advertised = mdns_state.device.read().await.name.clone();
            let mut receiver = receiver;
            loop {
                tokio::select! {
                    () = mdns_stop.cancelled() => break,
                    () = mdns_state.discovery_refresh.notified() => {
                        let device = mdns_state.device.read().await.clone();
                        if let Ok(info) = service(&device, mdns_state.tcp_port, &mdns_incarnation) {
                            let _ = daemon.register(info);
                            advertised = device.name;
                        }
                        if let Ok(fresh_receiver) = daemon.browse(SERVICE) {
                            receiver = fresh_receiver;
                        }
                    }
                    _ = tick.tick() => {
                        let device = mdns_state.device.read().await.clone();
                        if device.name != advertised
                            && let Ok(info) = service(&device, mdns_state.tcp_port, &mdns_incarnation)
                            && daemon.register(info).is_ok()
                        {
                            advertised = device.name;
                        }
                    }
                    event = receiver.recv_async() => {
                        match event {
                            Ok(ServiceEvent::ServiceResolved(info)) => {
                                let Some(id) = info.get_property_val_str("id") else {
                                    continue;
                                };
                                if !valid_id(id) || id == mdns_state.device.read().await.id {
                                    continue;
                                }
                                let addresses: Vec<Ipv4Addr> = info
                                    .get_addresses_v4()
                                    .into_iter()
                                    .filter(|ip| is_lan_private_ipv4(*ip))
                                    .collect();
                                if addresses.is_empty() || info.get_port() == 0 {
                                    continue;
                                }
                                let device = Device {
                                    id: id.into(),
                                    name: info
                                        .get_property_val_str("name")
                                        .unwrap_or("LANLink device")
                                        .into(),
                                    platform: info
                                        .get_property_val_str("os")
                                        .unwrap_or("unknown")
                                        .into(),
                                };
                                let mut guard = mdns_shared.lock().await;
                                if guard.registry.record_mdns(
                                    info.get_fullname(),
                                    device,
                                    addresses,
                                    info.get_port(),
                                    now_ms(),
                                ) {
                                    guard.sync_state(&mdns_state, false).await;
                                }
                            }
                            Ok(ServiceEvent::ServiceRemoved(_, fullname)) => {
                                let mut guard = mdns_shared.lock().await;
                                if guard.registry.remove_mdns(&fullname) {
                                    guard.sync_state(&mdns_state, false).await;
                                }
                            }
                            Err(_) => {
                                let mut guard = mdns_shared.lock().await;
                                guard.mdns_health = ChannelHealth {
                                    status: ChannelState::Error,
                                    error: Some("mDNS 事件流已中断".into()),
                                };
                                guard.sync_state(&mdns_state, false).await;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }));
    }

    // 2. UDP 局域网广播接收任务
    if let Some(recv_socket) = udp_socket.clone() {
        let udp_state = state.clone();
        let udp_shared = shared.clone();
        let udp_stop = shutdown.clone();
        tasks.push(tokio::spawn(async move {
            let mut buf = vec![0u8; MAX_PACKET_BYTES + 64];
            let mut probe_replies: HashMap<IpAddr, Instant> = HashMap::new();
            loop {
                tokio::select! {
                    () = udp_stop.cancelled() => break,
                    recv = recv_socket.recv_from(&mut buf) => {
                        let Ok((len, src)) = recv else {
                            continue;
                        };
                        let IpAddr::V4(src_ip) = src.ip() else {
                            continue;
                        };
                        if src_ip.is_loopback() || !is_lan_private_ipv4(src_ip) {
                            continue;
                        }
                        let Ok(packet) = decode_packet(&buf[..len]) else {
                            continue;
                        };
                        let local_device = udp_state.device.read().await.clone();
                        if packet.id == local_device.id {
                            continue;
                        }
                        match packet.kind {
                            DiscoveryPacketKind::Bye => {
                                let mut guard = udp_shared.lock().await;
                                if guard.registry.handle_bye(&packet.id) {
                                    guard.sync_state(&udp_state, false).await;
                                }
                            }
                            DiscoveryPacketKind::Announce | DiscoveryPacketKind::Probe => {
                                let local_ips = {
                                    let mut guard = udp_shared.lock().await;
                                    let recorded = guard.registry.record_udp(&packet, src_ip, now_ms());
                                    let ips = guard.snapshot.local_ips.clone();
                                    if recorded {
                                        guard.sync_state(&udp_state, false).await;
                                    }
                                    ips
                                };
                                if packet.kind == DiscoveryPacketKind::Probe {
                                    let allow_reply = probe_replies
                                        .get(&src.ip())
                                        .is_none_or(|last| last.elapsed() >= PROBE_REPLY_COOLDOWN);
                                    if allow_reply {
                                        probe_replies.insert(src.ip(), Instant::now());
                                        if probe_replies.len() > 256 {
                                            probe_replies.retain(|_, t| t.elapsed() < Duration::from_secs(10));
                                        }
                                        let reply = DiscoveryPacket::new(
                                            DiscoveryPacketKind::Announce,
                                            &local_device,
                                            udp_state.tcp_port,
                                            &local_ips,
                                        );
                                        if let Ok(payload) = encode_packet(&reply) {
                                            let _ = recv_socket.send_to(&payload, src).await;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }));
    }

    // 3. UDP 周期心跳广播 + 启动/刷新突发探测 + 超时清理任务
    {
        let hb_state = state.clone();
        let hb_shared = shared.clone();
        let hb_stop = shutdown.clone();
        let hb_socket = udp_socket;
        tasks.push(tokio::spawn(async move {
            let mut heartbeat_tick = interval(UDP_HEARTBEAT_INTERVAL);
            heartbeat_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut cleanup_tick = interval(CLEANUP_INTERVAL);
            cleanup_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

            // 启动后立即突发 3 次探测/宣告（0ms / 400ms / 1000ms），保证 ≤ 3 秒自动上墙
            for delay_ms in [0u64, 400, 600] {
                if delay_ms > 0 {
                    tokio::select! {
                        () = hb_stop.cancelled() => return,
                        () = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                    }
                }
                broadcast_once(&hb_state, &hb_shared, hb_socket.as_deref(), DiscoveryPacketKind::Probe).await;
                broadcast_once(&hb_state, &hb_shared, hb_socket.as_deref(), DiscoveryPacketKind::Announce).await;
            }

            loop {
                tokio::select! {
                    () = hb_stop.cancelled() => {
                        // 优雅退出时广播 Bye，帮助同网设备立即下线该节点
                        broadcast_once(&hb_state, &hb_shared, hb_socket.as_deref(), DiscoveryPacketKind::Bye).await;
                        break;
                    }
                    () = hb_state.discovery_refresh.notified() => {
                        // 手动刷新时立即突发 2 轮探测/宣告
                        for delay_ms in [0u64, 350] {
                            if delay_ms > 0 {
                                tokio::select! {
                                    () = hb_stop.cancelled() => break,
                                    () = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                                }
                            }
                            broadcast_once(&hb_state, &hb_shared, hb_socket.as_deref(), DiscoveryPacketKind::Probe).await;
                            broadcast_once(&hb_state, &hb_shared, hb_socket.as_deref(), DiscoveryPacketKind::Announce).await;
                        }
                    }
                    _ = heartbeat_tick.tick() => {
                        broadcast_once(&hb_state, &hb_shared, hb_socket.as_deref(), DiscoveryPacketKind::Announce).await;
                    }
                    _ = cleanup_tick.tick() => {
                        let snapshot = inspect_local_interfaces();
                        let mut guard = hb_shared.lock().await;
                        let snapshot_changed = guard.snapshot != snapshot;
                        guard.snapshot = snapshot;
                        let expired = guard.registry.prune_expired(now_ms(), PEER_TIMEOUT_MS);
                        if snapshot_changed || !expired.is_empty() {
                            guard.sync_state(&hb_state, false).await;
                        }
                    }
                }
            }
        }));
    }

    DiscoveryHandle {
        mdns: mdns_daemon,
        shutdown,
        tasks,
    }
}

async fn broadcast_once(
    state: &State,
    shared: &Mutex<SharedDiscovery>,
    socket: Option<&UdpSocket>,
    kind: DiscoveryPacketKind,
) {
    let snapshot = inspect_local_interfaces();
    let device = state.device.read().await.clone();
    let packet = DiscoveryPacket::new(kind, &device, state.tcp_port, &snapshot.local_ips);
    let Ok(payload) = encode_packet(&packet) else {
        return;
    };

    let (sent, last_error, macos_perm_suspected) = if let Some(sock) = socket {
        send_broadcast_packet(sock, &snapshot, &payload, UDP_DISCOVERY_PORT).await
    } else {
        (0, None, false)
    };

    let mut guard = shared.lock().await;
    guard.snapshot = snapshot;
    if kind == DiscoveryPacketKind::Probe {
        guard.last_refresh_at = now_ms();
    }
    if sent > 0 {
        guard.macos_permission_suspected = false;
        if guard.udp_bind_error.is_none() {
            guard.udp_health = ChannelHealth {
                status: ChannelState::Active,
                error: None,
            };
        }
    } else if let Some(error) = last_error {
        guard.macos_permission_suspected = macos_perm_suspected;
        if guard.udp_bind_error.is_none() {
            guard.udp_health = ChannelHealth {
                status: ChannelState::Error,
                error: Some(format!("广播发送失败（{error}）")),
            };
        }
    }
    guard.sync_state(state, false).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id_num: usize, name: &str, platform: &str) -> Device {
        Device {
            id: format!("{id_num:064x}"),
            name: name.into(),
            platform: platform.into(),
        }
    }

    fn iface(name: &str, ip: &str, mask: &str, broadcast: Option<&str>) -> NetworkInterface {
        NetworkInterface {
            name: name.into(),
            ip: ip.parse().unwrap(),
            netmask: Some(mask.parse().unwrap()),
            broadcast: broadcast.map(|b| b.parse().unwrap()),
        }
    }

    #[test]
    fn removed_devices_release_discovery_capacity_and_names_stay_bounded() {
        let mut registry = DiscoveryRegistry::new();
        let now = now_ms();
        for id in 0..MAX_OBSERVATIONS {
            assert!(registry.record_mdns(
                &format!("device-{id}"),
                device(id, "test", "macos"),
                vec![Ipv4Addr::new(192, 168, 1, 2)],
                38762,
                now,
            ));
        }
        for id in MAX_OBSERVATIONS..MAX_OBSERVATIONS * 2 {
            assert!(!registry.record_mdns(
                &format!("device-{id}"),
                device(id, "test", "macos"),
                vec![Ipv4Addr::new(192, 168, 1, 2)],
                38762,
                now,
            ));
        }
        assert_eq!(registry.mdns_names.len(), MAX_OBSERVATIONS);
        assert_eq!(registry.len(), MAX_OBSERVATIONS);
        assert!(registry.remove_mdns("device-0"));
        assert!(registry.record_mdns(
            "new-device",
            device(999, "new", "linux"),
            vec![Ipv4Addr::new(192, 168, 1, 9)],
            38762,
            now,
        ));
        let obs = registry.to_observations(&[]);
        assert!(!obs.contains_key(&format!("{:064x}", 0)));
        for alias in 0..1000 {
            assert!(registry.record_mdns(
                &format!("alias-{alias}"),
                device(999, "new", "linux"),
                vec![Ipv4Addr::new(192, 168, 1, 9)],
                38762,
                now,
            ));
        }
        assert_eq!(registry.mdns_names.len(), MAX_OBSERVATIONS);
        assert!(!registry.remove_mdns("new-device"));
        assert!(
            registry
                .to_observations(&[])
                .contains_key(&format!("{:064x}", 999))
        );
    }

    #[test]
    fn unicode_device_name_fits_mdns_without_changing_full_name() -> Result<()> {
        let name = "🌊".repeat(80);
        let dev = Device {
            id: "a".repeat(64),
            name: name.clone(),
            platform: "macos".into(),
        };
        let info = service(&dev, 38762, &"b".repeat(32))?;
        let advertised = info.get_property_val_str("name").unwrap();
        assert!(advertised.len() <= 250);
        assert_eq!(advertised, "🌊".repeat(62));
        assert_eq!(dev.name, name);
        let restarted = service(&dev, 38762, &"c".repeat(32))?;
        assert_ne!(info.get_fullname(), restarted.get_fullname());
        assert_ne!(info.get_hostname(), restarted.get_hostname());
        assert_eq!(
            info.get_property_val_str("id"),
            restarted.get_property_val_str("id")
        );
        Ok(())
    }

    #[test]
    fn filters_loopback_link_local_and_vpn_interfaces_and_prefers_private_lan() {
        let raw = vec![
            iface("lo0", "127.0.0.1", "255.0.0.0", None),
            iface("en0", "169.254.12.34", "255.255.0.0", None),
            iface("utun3", "100.64.0.12", "255.192.0.0", None),
            iface("wg0", "10.99.0.2", "255.255.255.0", None),
            iface("docker0", "172.17.0.1", "255.255.0.0", None),
            iface("vEthernet (WSL)", "172.28.144.1", "255.255.240.0", None),
            iface("Clash Meta", "198.18.0.1", "255.254.0.0", None),
            iface("eth1", "172.20.10.5", "255.255.255.0", None),
            iface("en1", "10.0.1.8", "255.255.255.0", None),
            iface(
                "en0",
                "192.168.1.25",
                "255.255.255.0",
                Some("192.168.1.255"),
            ),
            iface(
                "Wi-Fi",
                "192.168.1.25",
                "255.255.255.0",
                Some("192.168.1.255"),
            ),
        ];

        let snapshot = select_lan_interfaces(raw);
        assert!(snapshot.vpn_or_virtual_detected);
        assert!(snapshot.multiple_subnets);
        assert_eq!(
            snapshot.local_ips,
            vec![
                Ipv4Addr::new(192, 168, 1, 25),
                Ipv4Addr::new(10, 0, 1, 8),
                Ipv4Addr::new(172, 20, 10, 5),
            ]
        );
        // 不应误把纯 loopback 判定为 VPN 干扰
        let clean = select_lan_interfaces(vec![
            iface("lo0", "127.0.0.1", "255.0.0.0", None),
            iface("以太网", "192.168.31.18", "255.255.255.0", None),
        ]);
        assert!(!clean.vpn_or_virtual_detected);
        assert!(!clean.multiple_subnets);
        assert_eq!(clean.local_ips, vec![Ipv4Addr::new(192, 168, 31, 18)]);

        let targets = collect_broadcast_targets(&clean);
        assert!(targets.contains(&(
            Some(Ipv4Addr::new(192, 168, 31, 18)),
            Ipv4Addr::new(192, 168, 31, 255)
        )));
        assert!(targets.contains(&(Some(Ipv4Addr::new(192, 168, 31, 18)), Ipv4Addr::BROADCAST)));
    }

    #[test]
    fn deduplicates_multichannel_peer_by_id_and_ranks_reachable_address_first() {
        let local_ifaces = vec![iface(
            "en0",
            "192.168.50.10",
            "255.255.255.0",
            Some("192.168.50.255"),
        )];
        let mut registry = DiscoveryRegistry::new();
        let peer_dev = device(7, "MacBook Pro", "macos");

        // mDNS 率先发现该设备，附带多个网段及非法 link-local 地址
        assert!(registry.record_mdns(
            "peer-mdns-1",
            peer_dev.clone(),
            vec![
                Ipv4Addr::new(169, 254, 8, 8),
                Ipv4Addr::new(172, 16, 4, 20),
                Ipv4Addr::new(10, 0, 0, 99),
            ],
            38762,
            1_000,
        ));

        // UDP 广播也扫到同一设备（新改名 + 同子网实测源 IP）
        let mut updated_dev = peer_dev.clone();
        updated_dev.name = "工作室 MacBook".into();
        let pkt = DiscoveryPacket::new(
            DiscoveryPacketKind::Announce,
            &updated_dev,
            38762,
            &[Ipv4Addr::new(10, 0, 0, 99), Ipv4Addr::new(192, 168, 50, 42)],
        );
        assert!(registry.record_udp(&pkt, Ipv4Addr::new(192, 168, 50, 42), 2_000));

        // 严格合并为 1 条记录
        let obs = registry.to_observations(&local_ifaces);
        assert_eq!(obs.len(), 1);
        let peer = &obs[&peer_dev.id].peer;
        assert_eq!(peer.device.name, "工作室 MacBook");
        // 同子网实测可达地址排首位，且完全剔除 169.254.x.x 并去重
        assert_eq!(
            peer.addresses,
            vec!["192.168.50.42", "10.0.0.99", "172.16.4.20"]
        );
    }

    #[test]
    fn heartbeat_timeout_evicts_offline_peers_within_10_to_15_seconds() {
        assert!((10_000..=15_000).contains(&PEER_TIMEOUT_MS));

        let local_ifaces = vec![iface("en0", "192.168.1.10", "255.255.255.0", None)];
        let mut registry = DiscoveryRegistry::new();
        let peer_a = device(1, "办公台式机", "windows");
        let peer_b = device(2, "笔记本", "macos");

        let pkt_a = DiscoveryPacket::new(
            DiscoveryPacketKind::Announce,
            &peer_a,
            38762,
            &[Ipv4Addr::new(192, 168, 1, 21)],
        );
        let pkt_b = DiscoveryPacket::new(
            DiscoveryPacketKind::Announce,
            &peer_b,
            38762,
            &[Ipv4Addr::new(192, 168, 1, 22)],
        );

        // peer_a 同时通过 mDNS 与 UDP 发现，peer_b 通过 UDP 发现
        assert!(registry.record_mdns(
            "peer-a-mdns",
            peer_a.clone(),
            vec![Ipv4Addr::new(192, 168, 1, 21)],
            38762,
            1_000,
        ));
        assert!(registry.record_udp(&pkt_a, Ipv4Addr::new(192, 168, 1, 21), 1_000));
        assert!(registry.record_udp(&pkt_b, Ipv4Addr::new(192, 168, 1, 22), 1_000));

        // 10 秒时未超时，两者均在线；此时 peer_b 续期心跳
        assert!(registry.prune_expired(11_000, PEER_TIMEOUT_MS).is_empty());
        assert_eq!(registry.to_observations(&local_ifaces).len(), 2);
        assert!(registry.record_udp(&pkt_b, Ipv4Addr::new(192, 168, 1, 22), 11_000));

        // 13.5 秒时，peer_a 超过 12 秒无心跳，连同陈旧 mDNS 缓存一并移出在线列表
        let expired = registry.prune_expired(13_500, PEER_TIMEOUT_MS);
        assert_eq!(expired, vec![peer_a.id.clone()]);
        let obs = registry.to_observations(&local_ifaces);
        assert!(!obs.contains_key(&peer_a.id));
        assert!(obs.contains_key(&peer_b.id));

        // 收到 peer_b 的 Bye 报文立即下线
        assert!(registry.handle_bye(&peer_b.id));
        assert!(registry.to_observations(&local_ifaces).is_empty());
    }

    #[test]
    fn udp_packet_codec_validates_and_roundtrips() -> Result<()> {
        let dev = device(3, "  开发机\n\t ", "macos");
        let pkt = DiscoveryPacket::new(
            DiscoveryPacketKind::Probe,
            &dev,
            38762,
            &[
                Ipv4Addr::new(192, 168, 2, 15),
                Ipv4Addr::new(169, 254, 1, 1),
                Ipv4Addr::LOCALHOST,
            ],
        );
        let encoded = encode_packet(&pkt)?;
        let decoded = decode_packet(&encoded)?;
        assert_eq!(decoded.kind, DiscoveryPacketKind::Probe);
        assert_eq!(decoded.id, dev.id);
        assert_eq!(decoded.name, "开发机");
        assert_eq!(decoded.addresses, vec!["192.168.2.15"]);

        // 拒绝错误魔数、非法 ID、零端口（非 Bye）与超长包
        let mut bad_magic = pkt.clone();
        bad_magic.magic = "other-proto".into();
        assert!(encode_packet(&bad_magic).is_err());

        let mut bad_id = pkt.clone();
        bad_id.id = "not-hex".into();
        assert!(encode_packet(&bad_id).is_err());

        let mut zero_port = pkt.clone();
        zero_port.tcp_port = 0;
        assert!(encode_packet(&zero_port).is_err());

        let bye = DiscoveryPacket::new(DiscoveryPacketKind::Bye, &dev, 0, &[]);
        assert_eq!(
            decode_packet(&encode_packet(&bye)?)?.kind,
            DiscoveryPacketKind::Bye
        );

        assert!(decode_packet(&vec![b'a'; MAX_PACKET_BYTES + 1]).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn udp_sockets_exchange_encoded_discovery_packets() -> Result<()> {
        let receiver = bind_udp_socket(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0), false)?;
        let sender = bind_udp_socket(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0), false)?;
        let dest = receiver.local_addr()?;

        let dev = device(9, "测试主机", "linux");
        let pkt = DiscoveryPacket::new(
            DiscoveryPacketKind::Announce,
            &dev,
            38762,
            &[Ipv4Addr::new(192, 168, 88, 9)],
        );
        let wire = encode_packet(&pkt)?;
        sender.send_to(&wire, dest).await?;

        let mut buf = vec![0u8; MAX_PACKET_BYTES];
        let (len, _) =
            tokio::time::timeout(Duration::from_secs(2), receiver.recv_from(&mut buf)).await??;
        let received = decode_packet(&buf[..len])?;
        assert_eq!(received, pkt);
        Ok(())
    }

    #[test]
    fn builds_diagnostic_status_for_platform_permissions_firewall_and_vpn() {
        let empty = InterfaceSnapshot::default();
        let no_lan = build_discovery_status(
            "macos",
            &empty,
            38762,
            UDP_DISCOVERY_PORT,
            ChannelHealth {
                status: ChannelState::Active,
                error: None,
            },
            ChannelHealth {
                status: ChannelState::Error,
                error: Some("广播发送失败（Operation not permitted）".into()),
            },
            true,
            100,
            200,
        );
        assert!(no_lan.local_ip.is_none());
        let kinds: Vec<_> = no_lan.hints.iter().map(|h| h.kind).collect();
        assert!(kinds.contains(&DiscoveryHintKind::NoLanInterface));
        assert!(kinds.contains(&DiscoveryHintKind::MacosLocalNetworkPermission));
        assert!(kinds.contains(&DiscoveryHintKind::UdpBroadcastError));

        let vpn_snapshot = InterfaceSnapshot {
            interfaces: vec![iface("Ethernet", "192.168.1.9", "255.255.255.0", None)],
            local_ips: vec![Ipv4Addr::new(192, 168, 1, 9)],
            vpn_or_virtual_detected: true,
            multiple_subnets: false,
        };
        let win_status = build_discovery_status(
            "windows",
            &vpn_snapshot,
            38762,
            UDP_DISCOVERY_PORT,
            ChannelHealth {
                status: ChannelState::Error,
                error: Some("bind 5353 failed".into()),
            },
            ChannelHealth {
                status: ChannelState::Active,
                error: None,
            },
            false,
            100,
            200,
        );
        assert_eq!(win_status.local_ip.as_deref(), Some("192.168.1.9"));
        let win_kinds: Vec<_> = win_status.hints.iter().map(|h| h.kind).collect();
        assert!(win_kinds.contains(&DiscoveryHintKind::WindowsFirewall));
        assert!(win_kinds.contains(&DiscoveryHintKind::MultiNicOrVpn));
        assert!(win_kinds.contains(&DiscoveryHintKind::MdnsError));
        assert!(!win_kinds.contains(&DiscoveryHintKind::MacosLocalNetworkPermission));
    }
}
