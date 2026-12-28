import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { renderToStaticMarkup } from 'react-dom/server'
import { expect, it } from 'vitest'
import { ConnectDeviceDialog } from './connect-device'
import { Sidebar } from './devices'
import type { DiscoveryStatus, Pairing, Peer } from './lanlink'

function renderDialog(addresses: string[], pairings: Pairing[] = []) {
  const client = new QueryClient()
  client.setQueryData(['agent', 'connection-addresses'], { addresses })
  return renderToStaticMarkup(
    <QueryClientProvider client={client}>
      <ConnectDeviceDialog
        agentAvailable
        pairings={pairings}
        onClose={() => {}}
      />
    </QueryClientProvider>,
  )
}

function makeDiscovery(
  overrides: Partial<DiscoveryStatus> = {},
): DiscoveryStatus {
  return {
    local_ip: '192.168.1.15',
    local_ips: ['192.168.1.15'],
    tcp_port: 38762,
    udp_port: 38763,
    platform: 'macos',
    mdns: { status: 'active' },
    udp: { status: 'active' },
    vpn_or_virtual_detected: false,
    multiple_subnets: false,
    started_at: Date.now() - 10_000,
    last_refresh_at: Date.now() - 1_000,
    hints: [],
    ...overrides,
  }
}

it('shows scanning state during the first 5 seconds before showing empty diagnostics', () => {
  const page = renderToStaticMarkup(
    <Sidebar
      device={undefined}
      peers={[]}
      discovery={makeDiscovery({ started_at: Date.now() - 1_000 })}
      agentStatus="本地服务已连接"
      agentAvailable
      peersLoading={false}
      incomingCount={0}
      onRefresh={() => {}}
      onConnect={() => {}}
      onMobile={() => {}}
    />,
  )
  expect(page).toContain('正在自动发现同网设备')
  expect(page).toContain('刷新附近设备')
  expect(page).toContain('手动连 IP')
})

it('shows local IP, diagnostic hints, and secondary fallbacks after 5 seconds empty', () => {
  const page = renderToStaticMarkup(
    <Sidebar
      device={undefined}
      peers={[]}
      discovery={makeDiscovery({
        started_at: Date.now() - 6_000,
        local_ip: '192.168.31.18',
        vpn_or_virtual_detected: true,
        hints: [
          {
            kind: 'macos_local_network_permission',
            title: '请检查 macOS 本地网络权限',
            detail: '前往系统设置允许 LANLink 访问本地网络。',
          },
          {
            kind: 'multi_nic_or_vpn',
            title: '检测到 VPN 或多网卡环境',
            detail: '请核对两台设备是否在同一局域网段。',
          },
        ],
      })}
      agentStatus="本地服务已连接"
      agentAvailable
      peersLoading={false}
      incomingCount={0}
      onRefresh={() => {}}
      onConnect={() => {}}
      onMobile={() => {}}
    />,
  )
  expect(page).toContain('192.168.31.18')
  expect(page).toContain('请检查 macOS 本地网络权限')
  expect(page).toContain('检测到 VPN 或多网卡环境')
  expect(page).toContain('手动连 IP')
  expect(page).toContain('扫码')
})

it('pins paired peers on top and shows platform, online status, and LAN IP on each card', () => {
  const peers: Peer[] = [
    {
      id: 'b'.repeat(64),
      name: '客厅台式机',
      platform: 'windows',
      addresses: ['192.168.1.42'],
      port: 38762,
      online: true,
      paired: false,
    },
    {
      id: 'a'.repeat(64),
      name: '常用 MacBook',
      platform: 'macos',
      addresses: ['192.168.1.18'],
      port: 38762,
      online: true,
      paired: true,
    },
  ]
  const page = renderToStaticMarkup(
    <Sidebar
      device={undefined}
      peers={peers}
      discovery={makeDiscovery()}
      agentStatus="本地服务已连接"
      agentAvailable
      peersLoading={false}
      incomingCount={0}
      onRefresh={() => {}}
      onConnect={() => {}}
      onMobile={() => {}}
    />,
  )
  expect(page).toContain('已配对')
  expect(page).toContain('附近设备')
  expect(page.indexOf('常用 MacBook')).toBeLessThan(page.indexOf('客厅台式机'))
  expect(page).toContain('macOS · 在线')
  expect(page).toContain('192.168.1.18')
  expect(page).toContain('Windows · 在线')
  expect(page).toContain('192.168.1.42')
})

it('shows every shareable address with the actual port and labels the remote input separately', () => {
  const html = renderDialog(['192.168.10.5:48201', '10.0.0.23:48201'])
  expect(html).toContain('192.168.10.5:48201')
  expect(html).toContain('10.0.0.23:48201')
  expect(html).toContain('对方的连接地址')
  expect(html).toContain('访客')
})

it('explains how to get a local address when no suitable network is connected', () => {
  expect(renderDialog([])).toContain('尚未找到可分享的地址')
})

it('offers each unconfirmed pairing inside the address dialog without revealing or approving its code', () => {
  const requests = ['Mac 甲', '电脑乙', '已确认的电脑'].map((name, index) => ({
    id: `pairing-${index}`,
    peer_id: `device-${index}`,
    peer_name: name,
    code: '654321',
    local_confirmed: index === 2,
    remote_confirmed: false,
    expires_at: Date.now() + 60_000,
  }))
  const html = renderDialog([], requests)
  expect(html.match(/有配对请求/g)).toHaveLength(2)
  expect(html).toContain('Mac 甲')
  expect(html).toContain('电脑乙')
  expect(html).not.toContain('已确认的电脑')
  expect(html).not.toContain('654321')
  expect(html).not.toContain('安全码一致，确认')
  expect(html.match(/<dialog\b/g)).toHaveLength(1)
})
