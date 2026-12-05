import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { renderToStaticMarkup } from 'react-dom/server'
import { afterEach, expect, it, vi } from 'vitest'
import { Chat, PairPeer } from './chat'
import type { Message, Pairing, Peer } from './lanlink'
import { waitForPairingCode } from './wait-for-pairing'
import { agentKeys } from './use-lanlink'

const peer: Peer = {
  id: 'peer-1',
  name: '另一台电脑',
  platform: 'macos',
  addresses: [],
  port: 38762,
  online: false,
  paired: true,
}

const pairing: Pairing = {
  id: 'attempt',
  peer_id: peer.id,
  peer_name: peer.name,
  code: '12345 67890',
  local_confirmed: false,
  remote_confirmed: false,
  expires_at: Date.now() + 120_000,
}

afterEach(() => vi.useRealTimers())

it('finishes waiting when the requested code arrives, including an already cached code', async () => {
  const client = new QueryClient()
  const wait = waitForPairingCode(client, pairing.id)
  client.setQueryData(agentKeys.pairings, [pairing])
  await wait
  await waitForPairingCode(client, pairing.id)
})

it('keeps the pair button disabled when returning to a device waiting for a code', async () => {
  const client = new QueryClient()
  let finish!: () => void
  const code = new Promise<void>((resolve) => {
    finish = resolve
  })
  const pending = client
    .getMutationCache()
    .build(client, {
      mutationKey: ['pair', peer.id],
      mutationFn: () => code,
    })
    .execute(undefined)
  const html = renderToStaticMarkup(
    <QueryClientProvider client={client}>
      <PairPeer
        peer={{ ...peer, online: true }}
        pairing={undefined}
        agentAvailable
      />
    </QueryClientProvider>,
  )
  expect(html).toMatch(/<button[^>]*disabled[^>]*>正在等待安全码/)
  finish()
  await pending
})

it('times out without a matching code and still lets the user open a late code', async () => {
  vi.useFakeTimers()
  const client = new QueryClient()
  const wait = expect(waitForPairingCode(client, pairing.id)).rejects.toThrow(
    '尚未收到安全码',
  )
  client.setQueryData(agentKeys.pairings, [{ ...pairing, id: 'other-attempt' }])
  await vi.advanceTimersByTimeAsync(30_000)
  await wait
  const html = renderToStaticMarkup(
    <QueryClientProvider client={client}>
      <PairPeer peer={peer} pairing={pairing} agentAvailable />
    </QueryClientProvider>,
  )
  expect(html).toContain('查看安全码')
  expect(html).not.toContain('发起配对')
})

it.each([true, false])(
  'offers copying for received and sent messages with agentAvailable=%s',
  (agentAvailable) => {
    const messages: Message[] = (['incoming', 'outgoing'] as const).map(
      (direction, index) => ({
        id: `message-${index}`,
        peer_id: peer.id,
        direction,
        body: `第 ${index + 1} 条消息\n保留换行`,
        created_at: index,
        status: direction === 'outgoing' ? 'failed' : 'sent',
      }),
    )
    const html = renderToStaticMarkup(
      <QueryClientProvider client={new QueryClient()}>
        <Chat
          peer={peer}
          messages={messages}
          maxFileSize={undefined}
          agentAvailable={agentAvailable}
          isLoading={false}
          messagesError={null}
        />
      </QueryClientProvider>,
    )

    const copyButtons = html.match(/<button[^>]*aria-label="复制消息"[^>]*>/g)
    expect(copyButtons).toHaveLength(2)
    for (const button of copyButtons ?? []) {
      expect(button).toContain('type="button"')
      expect(button).not.toContain('disabled')
    }
    expect(html).toContain('重试')
    expect(html).toContain('第 1 条消息\n保留换行')
    expect(html).toContain('第 2 条消息\n保留换行')
  },
)
