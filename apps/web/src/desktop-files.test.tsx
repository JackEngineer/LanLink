// @vitest-environment jsdom
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { api } from './api'
import { App } from './app'
import type { Peer, Transfer } from './lanlink'
import { useUi } from './ui-state'
import { agentKeys } from './use-lanlink'

const peers: Peer[] = ['A', 'B', 'C'].map((id) => ({
  id,
  name: `电脑${id}`,
  platform: 'windows',
  addresses: [],
  port: 38762,
  paired: true,
  online: true,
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
let client: QueryClient
let root: Root
let container: HTMLDivElement
let records: Transfer[]

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true)
  useUi.setState({
    view: 'chat',
    peerId: 'A',
    sidebarOpen: false,
    pairingId: null,
    drafts: {},
    uploads: [],
  })
  records = [record('a', 'A'), record('b', 'B'), record('c', 'C')]
  client = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  })
  vi.spyOn(api, 'health').mockResolvedValue({ status: 'ok', version: '0.2.3' })
  vi.spyOn(api, 'device').mockResolvedValue({
    id: 'local',
    name: '本机',
    platform: 'macos',
  })
  vi.spyOn(api, 'peers').mockResolvedValue(peers)
  vi.spyOn(api, 'pairings').mockResolvedValue([])
  vi.spyOn(api, 'settings').mockResolvedValue({
    download_dir: '/received',
    max_file_size: 1024,
  })
  vi.spyOn(api, 'messages').mockResolvedValue([])
  vi.spyOn(api, 'transfers').mockImplementation(async () => records)
  vi.spyOn(api, 'socket').mockImplementation(() => new Promise(() => {}))
  container = document.createElement('div')
  document.body.append(container)
  root = createRoot(container)
})

afterEach(async () => {
  await act(async () => root.unmount())
  client.clear()
  container.remove()
  useUi.setState({ uploads: [], drafts: {} })
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

async function flush() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 10))
  })
}
async function mount() {
  await act(async () =>
    root.render(
      <QueryClientProvider client={client}>
        <App />
      </QueryClientProvider>,
    ),
  )
  await vi.waitFor(async () => {
    await flush()
    expect(container.querySelector('h1')?.textContent).toBe('电脑A')
    expect(container.querySelector('textarea')).not.toBeNull()
  })
}
function button(label: string) {
  const result = Array.from(container.querySelectorAll('button')).find(
    (item) =>
      item.getAttribute('aria-label') === label ||
      item.textContent?.trim() === label,
  )
  if (!result) throw new Error(`没有找到按钮 ${label}`)
  return result
}
async function click(label: string) {
  await act(async () => button(label).click())
  await flush()
}

it('keeps file selection and drops on the selected device, preserves the upload queue across devices, and sends text', async () => {
  const waiting: {
    resolve: (value: Transfer) => void
    peerId: string
    file: File
  }[] = []
  const upload = vi
    .spyOn(api, 'upload')
    .mockImplementation(
      (peerId, file) =>
        new Promise((resolve) => waiting.push({ resolve, peerId, file })),
    )
  const send = vi.spyOn(api, 'send').mockResolvedValue({
    id: 'message',
    peer_id: 'A',
    direction: 'outgoing',
    body: '链接说明',
    status: 'sent',
    created_at: 1,
  })
  await mount()
  const selected = new File(['select'], 'selected.txt')
  const dropped = new File(['drop'], 'dropped.txt')
  const fileInput =
    container.querySelector<HTMLInputElement>('input[type="file"]')!
  await act(async () => {
    Object.defineProperty(fileInput, 'files', {
      value: [selected],
      configurable: true,
    })
    fileInput.dispatchEvent(new Event('change', { bubbles: true }))
    const drop = new Event('drop', { bubbles: true, cancelable: true })
    Object.defineProperty(drop, 'dataTransfer', {
      value: { types: ['Files'], files: [dropped] },
    })
    container.querySelector('.chat')!.dispatchEvent(drop)
  })
  expect(useUi.getState()).toMatchObject({ view: 'chat', peerId: 'A' })
  expect(container.textContent).toContain('selected.txt')
  expect(container.textContent).toContain('dropped.txt')
  expect(upload.mock.calls[0].slice(0, 2)).toEqual(['A', selected])
  await click('电脑B · 1 个待接收')
  expect(container.textContent).not.toContain('selected.txt')
  expect(container.textContent).not.toContain('dropped.txt')
  await act(async () => {
    useUi.getState().selectPeer('A')
    waiting[0].resolve({
      ...record('selected', 'A', 'awaiting_accept', 'outgoing'),
      name: selected.name,
    })
  })
  await flush()
  expect(upload.mock.calls[1].slice(0, 2)).toEqual(['A', dropped])
  await act(async () =>
    waiting[1].resolve({
      ...record('dropped', 'A', 'awaiting_accept', 'outgoing'),
      name: dropped.name,
    }),
  )
  await flush()
  expect(useUi.getState().uploads).toHaveLength(0)
  expect(useUi.getState()).toMatchObject({ view: 'chat', peerId: 'A' })
  await act(async () => useUi.getState().setDraft('A', '链接说明'))
  await click('发送')
  expect(send).toHaveBeenCalledWith('A', '链接说明')
  expect(useUi.getState().drafts.A).toBeUndefined()
})

it('keeps focus on A when B arrives, selects among multiple sources, accepts on that device, and retains A progress', async () => {
  records = [record('a', 'A', 'transferring', 'outgoing')]
  await mount()
  const textarea = container.querySelector('textarea')!
  textarea.focus()
  await act(async () => {
    records = [...records, record('b', 'B'), record('c', 'C')]
    client.setQueryData(agentKeys.transfers, records)
  })
  await flush()
  expect(document.activeElement).toBe(textarea)
  expect(container.querySelector('h1')?.textContent).toBe('电脑A')
  expect(button('电脑B · 1 个待接收')).toBeDefined()
  expect(button('电脑C · 1 个待接收')).toBeDefined()
  const action = vi
    .spyOn(api, 'transferAction')
    .mockImplementation(async (id, command) => {
      if (command === 'accept')
        records = records.map((item) =>
          item.id === id
            ? { ...item, status: 'completed', offset: item.size }
            : item,
        )
      return { ok: true }
    })
  await click('电脑C · 1 个待接收')
  expect(container.querySelector('h1')?.textContent).toBe('电脑C')
  expect(container.querySelector('.chat')?.textContent).not.toContain('a.txt')
  await click('接收 c.txt')
  expect(action).toHaveBeenCalledWith('c', 'accept')
  expect(container.querySelector('.chat')?.textContent).toContain('已完成')
  expect(button('电脑B · 1 个待接收')).toBeDefined()
  await act(async () => useUi.getState().selectPeer('A'))
  await flush()
  expect(container.querySelector('progress')?.getAttribute('value')).toBe('50')
  expect(container.querySelector('.chat')?.textContent).not.toContain('c.txt')
  await act(async () => useUi.getState().setView('transfers'))
  await flush()
  expect(button('电脑B · 1 个待接收')).toBeDefined()
})

it('reveals the exact completed record, keeps failures on that row, and retries without losing download', async () => {
  records = [
    record('first', 'A', 'completed'),
    record('second', 'A', 'completed'),
  ]
  const reveal = vi
    .spyOn(api, 'revealTransfer')
    .mockRejectedValueOnce(new Error('找不到已接收的文件。'))
    .mockResolvedValueOnce(undefined)
  await mount()
  await click('在文件夹中显示 first.txt')
  const row = button('在文件夹中显示 first.txt').closest('li')!
  expect(row.textContent).toContain('找不到已接收的文件。')
  expect(
    button('在文件夹中显示 second.txt').closest('li')!.textContent,
  ).not.toContain('找不到')
  expect(row.querySelector('a')?.getAttribute('href')).toBe(
    '/api/v1/transfers/first/download',
  )
  await click('在文件夹中显示 first.txt')
  expect(reveal.mock.calls).toEqual([['first'], ['first']])
  expect(row.textContent).not.toContain('找不到')
  expect(row.querySelector('a')).not.toBeNull()
})

it('keeps receive and new upload actions visible with long text history, including after opening a reminder', async () => {
  vi.mocked(api.messages).mockImplementation(async (peerId) =>
    Array.from({ length: 120 }, (_, index) => ({
      id: `${peerId}-${index}`,
      peer_id: peerId,
      direction: 'incoming',
      body: `历史文字 ${index}`,
      status: 'sent',
      created_at: index,
    })),
  )
  await mount()
  expect(button('选择文件').textContent).toContain('选择文件')
  expect(
    container.querySelectorAll('button[aria-label="选择文件"]'),
  ).toHaveLength(1)
  expect(
    container.querySelector<HTMLDetailsElement>('.text-history')?.open,
  ).toBe(false)
  expect(
    container.querySelector('[aria-label="设备文件"]')?.textContent,
  ).not.toContain('历史文字')
  await click('电脑B · 1 个待接收')
  expect(container.querySelector('h1')?.textContent).toBe('电脑B')
  expect(button('接收 b.txt').closest('[aria-label="设备文件"]')).not.toBeNull()
  expect(
    container.querySelector<HTMLDetailsElement>('.text-history')?.open,
  ).toBe(false)
  const files = container.querySelector<HTMLElement>('[aria-label="设备文件"]')!
  const texts = container.querySelector<HTMLElement>('.text-history-scroll')!
  await act(async () => {
    container.querySelector<HTMLDetailsElement>('.text-history')!.open = true
  })
  texts.scrollTop = 900
  files.scrollTop = 700
  await act(async () => {
    records = records.map((item) =>
      item.id === 'b' ? { ...item, offset: 75 } : item,
    )
    client.setQueryData(agentKeys.transfers, records)
  })
  await flush()
  expect(files.scrollTop).toBe(700)
  await act(async () => {
    records = [...records, record('new', 'B')]
    client.setQueryData(agentKeys.transfers, records)
  })
  await flush()
  expect(files.scrollTop).toBe(0)
  expect(texts.scrollTop).toBe(900)
  expect(button('接收 new.txt').closest('[aria-label="设备文件"]')).toBe(files)
  files.scrollTop = 700
  await act(async () =>
    useUi.getState().putUpload({
      id: 'queuedB',
      peerId: 'B',
      file: new File(['x'], 'new-upload.txt'),
      status: 'queued',
      progress: 0,
    }),
  )
  expect(files.scrollTop).toBe(0)
  expect(files.textContent).toContain('new-upload.txt')
  expect(texts.scrollTop).toBe(900)
})
