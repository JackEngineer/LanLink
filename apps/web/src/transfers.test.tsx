import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { renderToStaticMarkup } from 'react-dom/server'
import { afterEach, expect, it } from 'vitest'
import type { Peer, Transfer } from './lanlink'
import { IncomingTransfers, TransferRows } from './transfers'
import { useUi } from './ui-state'

const peers: Peer[] = ['A', 'B', 'C'].map((id) => ({
  id,
  name: `电脑${id}`,
  platform: 'windows',
  addresses: [],
  port: 38762,
  online: true,
  paired: true,
}))
const record = (
  id: string,
  peer_id: string,
  status: Transfer['status'] = 'offered',
  direction: Transfer['direction'] = 'incoming',
): Transfer => ({
  id,
  peer_id,
  status,
  direction,
  name: `${id}.txt`,
  size: 100,
  offset: 50,
  sha256: 'hash',
  error: null,
  created_at: 1,
})
function render(children: React.ReactNode) {
  return renderToStaticMarkup(
    <QueryClientProvider client={new QueryClient()}>
      {children}
    </QueryClientProvider>,
  )
}
afterEach(() => {
  useUi.setState({ uploads: [] })
})

it('shows only the selected device records with the existing actions', () => {
  const html = render(
    <TransferRows
      records={[
        record('a', 'A'),
        record('progress', 'A', 'transferring'),
        record('done', 'A', 'completed'),
        record('other', 'B'),
      ]}
      peers={peers}
      peerId="A"
      agentAvailable
      localPlatform="macos"
    />,
  )
  expect(html).toContain('a.txt')
  expect(html).toContain('接收 a.txt')
  expect(html).toContain('progress.txt 传输进度')
  expect(html).toContain('50%')
  expect(html).toContain('在文件夹中显示 done.txt')
  expect(html).not.toContain('下载 done.txt')
  expect(html).not.toContain('other.txt')
})

it.each(['macos', 'windows', 'linux', undefined])(
  'offers reveal only on supported local platforms (%s)',
  (localPlatform) => {
    const html = render(
      <TransferRows
        records={[
          record('received', 'A', 'completed'),
          record('sent', 'A', 'completed', 'outgoing'),
          record('pending', 'A'),
        ]}
        peers={peers}
        agentAvailable
        localPlatform={localPlatform}
      />,
    )
    expect(html.includes('在文件夹中显示 received.txt')).toBe(
      localPlatform === 'macos' || localPlatform === 'windows',
    )
    expect(html).toContain('下载 received.txt')
    expect(html).not.toContain('在文件夹中显示 sent.txt')
    expect(html).not.toContain('在文件夹中显示 pending.txt')
  },
)

it('groups other devices pending incoming files without changing selection or including outgoing and completed records', () => {
  useUi.getState().selectPeer('A')
  const html = render(
    <IncomingTransfers
      records={[
        record('own', 'A'),
        record('b1', 'B'),
        record('b2', 'B'),
        record('c', 'C'),
        record('sent', 'C', 'offered', 'outgoing'),
        record('done', 'C', 'completed'),
      ]}
      peers={peers}
      currentPeerId="A"
    />,
  )
  expect(html).toContain('电脑B · 2 个待接收')
  expect(html).toContain('电脑C · 1 个待接收')
  expect(html).not.toContain('电脑A')
  expect(useUi.getState().peerId).toBe('A')
  expect(useUi.getState().view).toBe('chat')
})

it('keeps pending reminders available outside device pages and provides a fallback for absent devices', () => {
  const html = render(
    <IncomingTransfers
      records={[record('b', 'B'), record('unknown', 'missing')]}
      peers={peers}
    />,
  )
  expect(html).toContain('电脑B · 1 个待接收')
  expect(html).toContain('设备 missing · 1 个待接收')
  expect(
    render(
      <IncomingTransfers
        records={[record('done', 'A', 'completed')]}
        peers={peers}
      />,
    ),
  ).toBe('')
})
