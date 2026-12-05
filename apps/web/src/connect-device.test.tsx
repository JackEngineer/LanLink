import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { renderToStaticMarkup } from 'react-dom/server'
import { expect, it } from 'vitest'
import { ConnectDeviceDialog } from './connect-device'
import { Sidebar } from './devices'
import type { Pairing } from './lanlink'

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

it('keeps the manual connection action available next to the empty nearby list', () => {
  const page = renderToStaticMarkup(
    <Sidebar
      device={undefined}
      peers={[]}
      agentStatus="已连接"
      agentAvailable
      peersLoading={false}
      incomingCount={0}
      onConnect={() => {}}
    />,
  )
  expect(page).toContain('暂未发现其他设备')
  expect(page).toContain('通过地址连接')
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
