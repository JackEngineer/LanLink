import { afterEach, describe, expect, it, vi } from 'vitest'
import { api } from './api'
import type { Transfer } from './lanlink'

afterEach(() => {
  vi.unstubAllGlobals()
  vi.useRealTimers()
})

function mockFetch(...responses: Response[]) {
  const fetchMock = vi.fn<typeof fetch>()
  for (const response of responses) fetchMock.mockResolvedValueOnce(response)
  vi.stubGlobal('fetch', fetchMock)
  return fetchMock
}

function mockUploadResponses(
  ...responses: ({ status: number; body: unknown } | 'network-error')[]
) {
  const send = vi.fn()
  vi.stubGlobal(
    'XMLHttpRequest',
    class extends EventTarget {
      upload = new EventTarget()
      open = vi.fn()
      setRequestHeader = vi.fn()
      response: unknown
      status = 0

      send(data: FormData) {
        send(data.get('file'))
        const response = responses.shift()
        if (response === 'network-error') {
          this.dispatchEvent(new Event('error'))
        } else {
          this.status = response?.status ?? 500
          this.response = response?.body
          this.dispatchEvent(new Event('load'))
        }
        this.dispatchEvent(new Event('loadend'))
      }
    },
  )
  return send
}

const busyUpload = {
  status: 400,
  body: { error: 'another upload is in progress' },
}

describe('local Agent requests', () => {
  it('reads complete LAN addresses from the authenticated local service', async () => {
    const addresses = { addresses: ['192.168.1.12:42424'] }
    const fetchMock = mockFetch(
      Response.json({ token: 'launch-token' }),
      Response.json(addresses),
    )

    await expect(api.connectionAddresses()).resolves.toEqual(addresses)
    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      '/api/v1/connection-addresses',
      expect.objectContaining({
        mode: 'same-origin',
        headers: { 'X-LANLink-Token': 'launch-token' },
      }),
    )
  })

  it('reads discovery status and triggers discovery refresh with local authentication', async () => {
    const status = {
      local_ip: '192.168.1.15',
      local_ips: ['192.168.1.15'],
      tcp_port: 38762,
      udp_port: 38763,
      platform: 'macos',
      mdns: { status: 'active' },
      udp: { status: 'active' },
      vpn_or_virtual_detected: false,
      multiple_subnets: false,
      started_at: 100,
      last_refresh_at: 200,
      hints: [],
    }
    const fetchMock = mockFetch(
      Response.json({ token: 'launch-token' }),
      Response.json(status),
      Response.json({ token: 'launch-token' }),
      Response.json(status),
    )

    await expect(api.discovery()).resolves.toEqual(status)
    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      '/api/v1/discovery',
      expect.objectContaining({
        mode: 'same-origin',
        headers: { 'X-LANLink-Token': 'launch-token' },
      }),
    )

    await expect(api.refreshDiscovery()).resolves.toEqual(status)
    expect(fetchMock).toHaveBeenNthCalledWith(
      4,
      '/api/v1/discovery/refresh',
      expect.objectContaining({
        method: 'POST',
        headers: new Headers({ 'X-LANLink-Token': 'launch-token' }),
      }),
    )
  })

  it('sends the exact remote endpoint to the local service without confirming any pairing', async () => {
    const address = '192.168.1.77:43210'
    const fetchMock = mockFetch(
      Response.json({ token: 'launch-token' }),
      Response.json({ peer_id: 'remote' }),
    )

    await expect(api.connect(address)).resolves.toMatchObject({
      peer_id: 'remote',
    })
    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      '/api/v1/connections',
      expect.objectContaining({
        method: 'POST',
        headers: new Headers({
          'X-LANLink-Token': 'launch-token',
          'Content-Type': 'application/json',
        }),
        body: JSON.stringify({ address }),
      }),
    )
    expect(fetchMock).toHaveBeenCalledTimes(2)
  })

  it('authenticates the desktop mobile snapshot before requesting its private URL', async () => {
    const state = { addresses: ['192.168.1.2'], session: null }
    const fetchMock = mockFetch(
      Response.json({ token: 'launch-token' }),
      Response.json(state),
    )

    await expect(api.mobile()).resolves.toEqual(state)
    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      '/api/v1/mobile',
      expect.objectContaining({
        headers: { 'X-LANLink-Token': 'launch-token' },
        mode: 'same-origin',
        credentials: 'same-origin',
      }),
    )
  })

  it.each([true, false])(
    'submits the mobile code with remember=%s and desktop authentication',
    async (remember) => {
      const fetchMock = mockFetch(
        Response.json({ token: 'launch-token' }),
        Response.json({ addresses: [], session: null }),
      )

      await api.approveMobile('012345', remember)
      expect(fetchMock).toHaveBeenNthCalledWith(
        2,
        '/api/v1/mobile/approve',
        expect.objectContaining({
          method: 'POST',
          referrerPolicy: 'same-origin',
          headers: new Headers({
            'X-LANLink-Token': 'launch-token',
            'Content-Type': 'application/json',
          }),
          body: JSON.stringify({ code: '012345', remember }),
        }),
      )
      expect(api.mobileDownloadUrl('file /?#')).toBe(
        '/api/v1/mobile/files/file%20%2F%3F%23',
      )
    },
  )

  it('sends QR text to the current session only via the authenticated local API', async () => {
    const id = 'message-id'
    const body = '电脑回复'
    const fetchMock = mockFetch(
      Response.json({ token: 'launch-token' }),
      Response.json({ id, body, direction: 'to_mobile' }),
    )
    await expect(api.sendMobileText('session-uuid', id, body)).resolves.toEqual(
      {
        id,
        body,
        direction: 'to_mobile',
      },
    )
    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      '/api/v1/mobile/messages/session-uuid',
      expect.objectContaining({
        method: 'POST',
        headers: new Headers({
          'X-LANLink-Token': 'launch-token',
          'Content-Type': 'application/json',
        }),
        body: JSON.stringify({ id, body }),
      }),
    )
  })

  it('remembers the browser by default when approving a mobile connection', async () => {
    const fetchMock = mockFetch(
      Response.json({ token: 'launch-token' }),
      Response.json({ addresses: [], session: null }),
    )

    await api.approveMobile('012345')

    expect(fetchMock.mock.calls[1][1]?.body).toBe(
      JSON.stringify({ code: '012345', remember: true }),
    )
  })

  it('forgets the encoded mobile browser with desktop authentication and returns updated state', async () => {
    const state = { addresses: [], session: null, remembered_browsers: [] }
    const fetchMock = mockFetch(
      Response.json({ token: 'launch-token' }),
      Response.json(state),
    )

    await expect(api.forgetMobileBrowser('browser /?#')).resolves.toEqual(state)

    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      '/api/v1/mobile/browsers/browser%20%2F%3F%23',
      expect.objectContaining({
        method: 'DELETE',
        credentials: 'same-origin',
        headers: new Headers({ 'X-LANLink-Token': 'launch-token' }),
      }),
    )
  })

  it('bootstraps a same-origin session before a mutation and authenticates the encoded request', async () => {
    const fetchMock = mockFetch(
      Response.json({ token: 'launch-token' }),
      Response.json({ ok: true }),
    )

    await expect(api.confirm('pair/name?', false)).resolves.toEqual({
      ok: true,
    })

    expect(fetchMock).toHaveBeenNthCalledWith(
      1,
      '/api/v1/session',
      expect.objectContaining({
        mode: 'same-origin',
        credentials: 'same-origin',
        cache: 'no-store',
      }),
    )
    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      '/api/v1/pairings/pair%2Fname%3F/confirm',
      expect.objectContaining({
        method: 'POST',
        headers: new Headers({
          'X-LANLink-Token': 'launch-token',
          'Content-Type': 'application/json',
        }),
        body: JSON.stringify({ accept: false }),
      }),
    )
  })

  it('keeps reads on loopback and surfaces the Agent error message', async () => {
    const fetchMock = mockFetch(
      Response.json({ error: '此设备未配对。' }, { status: 403 }),
    )

    await expect(api.messages('device / #1')).rejects.toThrow('此设备未配对。')
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith(
      '/api/v1/messages?peer_id=device+%2F+%231',
      expect.objectContaining({ credentials: 'same-origin' }),
    )
  })

  it('checks for upgrades with an authenticated local request and surfaces a retryable error', async () => {
    const fetchMock = mockFetch(
      Response.json({ token: 'launch-token' }),
      Response.json(
        { error: '无法检查更新，请确认网络连接后重试。' },
        { status: 502 },
      ),
    )

    await expect(api.checkUpdate()).rejects.toThrow(
      '无法检查更新，请确认网络连接后重试。',
    )
    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      '/api/v1/updates/check',
      expect.objectContaining({
        method: 'POST',
        mode: 'same-origin',
        headers: new Headers({ 'X-LANLink-Token': 'launch-token' }),
      }),
    )
  })

  it('sends the selected upgrade version to the authenticated local Agent', async () => {
    const version = '0.2.0-preview.3'
    const fetchMock = mockFetch(
      Response.json({ token: 'launch-token' }),
      Response.json({ version }),
    )

    await expect(api.applyUpdate(version)).resolves.toEqual({ version })
    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      '/api/v1/updates/apply',
      expect.objectContaining({
        method: 'POST',
        body: JSON.stringify({ version }),
        headers: new Headers({
          'X-LANLink-Token': 'launch-token',
          'Content-Type': 'application/json',
        }),
      }),
    )
  })

  it('does not send a mutation when the Agent returns no session token', async () => {
    const fetchMock = mockFetch(Response.json(null))

    await expect(api.send('peer', 'message')).rejects.toThrow('有效的会话')
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })

  it('uses a same-origin WebSocket with the per-launch token as a subprotocol', async () => {
    mockFetch(Response.json({ token: 'launch-token' }))
    const connect = vi.fn()
    vi.stubGlobal('window', { location: { href: 'http://127.0.0.1:38761/' } })
    vi.stubGlobal(
      'WebSocket',
      class {
        constructor(url: URL, protocols: string[]) {
          connect(url.href, protocols)
        }
      },
    )

    await api.socket(new AbortController().signal)

    expect(connect).toHaveBeenCalledExactlyOnceWith(
      'ws://127.0.0.1:38761/api/v1/ws',
      ['lanlink', 'launch-token'],
    )
  })

  it('submits the original browser File in multipart and reports progress', async () => {
    mockFetch(Response.json({ token: 'launch-token' }))
    const file = new File(['sample'], 'sample.txt')
    const transfer: Transfer = {
      id: 'transfer-1',
      peer_id: 'device+two',
      direction: 'outgoing',
      name: file.name,
      size: file.size,
      status: 'offered',
      sha256: 'hash',
      offset: 0,
      error: null,
      created_at: 0,
    }
    const progress = vi.fn()
    const open = vi.fn()
    const header = vi.fn()
    const sentFile = vi.fn()

    vi.stubGlobal(
      'XMLHttpRequest',
      class extends EventTarget {
        upload = new EventTarget()
        response = transfer
        status = 201
        open = open
        setRequestHeader = header

        send(body: FormData) {
          sentFile(body.get('file'))
          this.upload.dispatchEvent(
            Object.assign(new Event('progress'), {
              lengthComputable: true,
              loaded: 1,
              total: 2,
            }),
          )
          this.dispatchEvent(new Event('load'))
          this.dispatchEvent(new Event('loadend'))
        }
      },
    )

    await expect(
      api.upload(
        transfer.peer_id,
        file,
        progress,
        new AbortController().signal,
      ),
    ).resolves.toEqual(transfer)

    expect(open).toHaveBeenCalledExactlyOnceWith(
      'POST',
      '/api/v1/transfers?peer_id=device%2Btwo',
    )
    expect(header).toHaveBeenCalledExactlyOnceWith(
      'X-LANLink-Token',
      'launch-token',
    )
    expect(sentFile.mock.calls[0][0]).toBe(file)
    expect(progress).toHaveBeenCalledExactlyOnceWith(50)
  })

  it('retries the same File after the Agent refuses admission before reading it', async () => {
    vi.useFakeTimers()
    mockFetch(Response.json({ token: 'launch-token' }))
    const file = new File(['sample'], 'sample.txt')
    const transfer = { id: 'transfer-1', name: file.name }
    const send = mockUploadResponses(busyUpload, {
      status: 200,
      body: transfer,
    })
    const result = api
      .upload('peer', file, vi.fn(), new AbortController().signal)
      .catch((error: unknown) => error)

    await vi.runAllTimersAsync()
    await expect(result).resolves.toEqual(transfer)
    expect(send.mock.calls).toEqual([[file], [file]])
  })

  it('stops retrying when the Agent stays busy', async () => {
    vi.useFakeTimers()
    mockFetch(Response.json({ token: 'launch-token' }))
    const send = mockUploadResponses(...Array(6).fill(busyUpload))
    const result = expect(
      api.upload(
        'peer',
        new File([], 'sample.txt'),
        vi.fn(),
        new AbortController().signal,
      ),
    ).rejects.toThrow('another upload is in progress')

    await vi.runAllTimersAsync()
    await result
    expect(send).toHaveBeenCalledTimes(5)
  })

  it('sends no second request when cancelled during an admission retry delay', async () => {
    vi.useFakeTimers()
    mockFetch(Response.json({ token: 'launch-token' }))
    const send = mockUploadResponses(busyUpload)
    const controller = new AbortController()
    const cancelled = new Error('cancelled')
    const result = api
      .upload('peer', new File([], 'sample.txt'), vi.fn(), controller.signal)
      .catch((error: unknown) => error)

    await vi.advanceTimersByTimeAsync(0)
    expect(send).toHaveBeenCalledTimes(1)
    controller.abort(cancelled)
    await expect(result).resolves.toBe(cancelled)
    expect(vi.getTimerCount()).toBe(0)
    expect(send).toHaveBeenCalledTimes(1)
  })

  it('aborts the session request if cancelled before sending the multipart body', async () => {
    const fetchMock = vi.fn<typeof fetch>((_path, options) => {
      return new Promise((_, reject) => {
        const signal = options?.signal
        signal?.addEventListener('abort', () => reject(signal.reason), {
          once: true,
        })
      })
    })
    vi.stubGlobal('fetch', fetchMock)
    const send = mockUploadResponses()
    const controller = new AbortController()
    const upload = api.upload(
      'peer',
      new File([], 'sample.txt'),
      vi.fn(),
      controller.signal,
    )
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith(
      '/api/v1/session',
      expect.objectContaining({ signal: controller.signal }),
    )

    controller.abort()
    await expect(upload).rejects.toBe(controller.signal.reason)
    expect(send).not.toHaveBeenCalled()
  })

  it.each([
    { status: 400, body: { error: 'file exceeds configured limit' } },
    { status: 500, body: busyUpload.body },
  ])(
    'does not retry an unrelated failure with status $status',
    async (response) => {
      vi.useFakeTimers()
      mockFetch(Response.json({ token: 'launch-token' }))
      const send = mockUploadResponses(response)
      const result = expect(
        api.upload(
          'peer',
          new File([], 'sample.txt'),
          vi.fn(),
          new AbortController().signal,
        ),
      ).rejects.toThrow(response.body.error)
      await Promise.all([result, vi.runAllTimersAsync()])
      expect(send).toHaveBeenCalledTimes(1)
    },
  )

  it('does not repeat a POST whose connection failed without an Agent response', async () => {
    vi.useFakeTimers()
    mockFetch(Response.json({ token: 'launch-token' }))
    const send = mockUploadResponses('network-error')
    const result = expect(
      api.upload(
        'peer',
        new File([], 'sample.txt'),
        vi.fn(),
        new AbortController().signal,
      ),
    ).rejects.toThrow('上传中断')
    await Promise.all([result, vi.runAllTimersAsync()])
    expect(send).toHaveBeenCalledTimes(1)
  })
})
