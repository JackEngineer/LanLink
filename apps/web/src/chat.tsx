import {
  useIsMutating,
  useMutation,
  useQueryClient,
} from '@tanstack/react-query'
import {
  Check,
  CircleHelp,
  Copy,
  Link2,
  Paperclip,
  Send,
  Upload,
} from 'lucide-react'
import {
  type DragEvent,
  type FormEvent,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react'
import { api } from './api'
import { EmptyState, InlineError } from './components'
import {
  MESSAGE_MAX_BYTES,
  formatBytes,
  formatTime,
  isoTime,
  messageLabels,
  type Message,
  type Pairing,
  type Peer,
  type Transfer,
} from './lanlink'
import { TransferRows } from './transfers'
import { agentKey, agentKeys, useFileUploads } from './use-lanlink'
import { useUi } from './ui-state'
import { waitForPairingCode } from './wait-for-pairing'

export function StartChat() {
  const openSidebar = useUi((state) => state.setSidebarOpen)

  return (
    <EmptyState icon={<Upload size={29} />} title="选择设备收发文件">
      <button
        className="button mobile-only"
        type="button"
        onClick={() => openSidebar(true)}
      >
        查看设备
      </button>
    </EmptyState>
  )
}

export function PairPeer({
  peer,
  pairing,
  agentAvailable,
}: {
  peer: Peer
  pairing: Pairing | undefined
  agentAvailable: boolean
}) {
  const client = useQueryClient()
  const showPairing = useUi((state) => state.setPairingId)
  const mutationKey = ['pair', peer.id]
  const waiting = useIsMutating({ mutationKey }) > 0
  const pair = useMutation({
    mutationKey,
    mutationFn: async () => {
      const { id } = await api.pair(peer.id)
      showPairing(id)
      void client.invalidateQueries({ queryKey: agentKey })
      await waitForPairingCode(client, id)
    },
  })

  return (
    <EmptyState icon={<Link2 size={29} />} title="先配对此设备">
      <p>在两台设备上核对同一个安全码，再分别确认配对。</p>
      {pairing ? (
        <button
          className="button button-primary"
          type="button"
          onClick={() => showPairing(pairing.id)}
        >
          查看安全码
        </button>
      ) : (
        <button
          className="button button-primary"
          type="button"
          disabled={!agentAvailable || !peer.online || waiting}
          onClick={() => {
            if (!client.isMutating({ mutationKey })) pair.mutate()
          }}
        >
          {waiting ? '正在等待安全码…' : pair.isError ? '重试配对' : '发起配对'}
        </button>
      )}
      {!peer.online && <p>设备已离线。</p>}
      {!pairing && !waiting && <InlineError error={pair.error} />}
    </EmptyState>
  )
}

interface ChatProps {
  peer: Peer
  messages: Message[]
  maxFileSize: number | undefined
  agentAvailable: boolean
  isLoading: boolean
  messagesError: Error | null
  transfers?: Transfer[]
  transfersError?: Error | null
  transfersLoading?: boolean
  localPlatform?: string
}

export function Chat({
  peer,
  messages,
  maxFileSize,
  agentAvailable,
  isLoading,
  messagesError,
  transfers = [],
  transfersError,
  transfersLoading = false,
  localPlatform,
}: ChatProps) {
  const client = useQueryClient()
  const inputFile = useRef<HTMLInputElement>(null)
  const inputMessage = useRef<HTMLTextAreaElement>(null)
  const scrollArea = useRef<HTMLDivElement>(null)
  const textScroll = useRef<HTMLDivElement>(null)
  const followText = useRef(true)
  const [textOpen, setTextOpen] = useState(false)
  const dragDepth = useRef(0)
  const [dragging, setDragging] = useState(false)
  const [fileError, setFileError] = useState<Error | null>(null)
  const uploadIds = useUi((state) =>
    state.uploads
      .filter((item) => item.peerId === peer.id)
      .map((item) => item.id)
      .join(','),
  )
  const previousUploadIds = useRef(uploadIds)
  const fileActivity = transfers
    .filter((transfer) => transfer.peer_id === peer.id)
    .map((transfer) => `${transfer.id}:${transfer.status === 'offered'}`)
    .join(',')
  const draft = useUi((state) => state.drafts[peer.id] ?? '')
  const updateDraft = useUi((state) => state.setDraft)
  const { startUpload } = useFileUploads()
  const canAttach = agentAvailable && maxFileSize !== undefined
  const hasText = draft.trim().length > 0
  const tooLong =
    new TextEncoder().encode(draft.trim()).length > MESSAGE_MAX_BYTES

  const send = useMutation({
    mutationFn: (body: string) => api.send(peer.id, body),
    onSuccess: (message, body) => {
      followText.current = true
      setTextOpen(true)
      if (useUi.getState().drafts[peer.id]?.trim() === body)
        updateDraft(peer.id, '')
      client.setQueryData<Message[]>(
        agentKeys.messages(peer.id),
        (current = []) => [
          ...current.filter(({ id }) => id !== message.id),
          message,
        ],
      )
      void client.invalidateQueries({ queryKey: agentKeys.messages(peer.id) })
    },
  })

  useLayoutEffect(() => {
    if (scrollArea.current && scrollArea.current.scrollTop < 48)
      scrollArea.current.scrollTop = 0
  }, [fileActivity])

  useLayoutEffect(() => {
    const previous = new Set(previousUploadIds.current.split(','))
    if (
      scrollArea.current &&
      uploadIds.split(',').some((id) => id && !previous.has(id))
    )
      scrollArea.current.scrollTop = 0
    previousUploadIds.current = uploadIds
  }, [uploadIds])

  useLayoutEffect(() => {
    if (textOpen && followText.current && textScroll.current)
      textScroll.current.scrollTop = textScroll.current.scrollHeight
  }, [textOpen, messages])

  function sendMessage(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (hasText && !tooLong && agentAvailable && !send.isPending) {
      send.mutate(draft.trim())
      inputMessage.current?.focus()
    }
  }

  function uploadFiles(files: FileList) {
    if (!maxFileSize || !agentAvailable) {
      setFileError(new Error('无法读取本地文件上传设置，请稍后重试。'))
      return
    }

    const oversized: string[] = []
    for (const file of files) {
      if (file.size > maxFileSize) oversized.push(file.name)
      else startUpload(peer.id, file)
    }
    setFileError(
      oversized.length
        ? new Error(
            `${oversized.join('、')} 超过 ${formatBytes(maxFileSize)} 的单文件上限。`,
          )
        : null,
    )
  }

  function dragEnter(event: DragEvent<HTMLElement>) {
    if (!event.dataTransfer.types.includes('Files')) return
    event.preventDefault()
    dragDepth.current += 1
    setDragging(true)
  }

  function dragLeave(event: DragEvent<HTMLElement>) {
    if (!event.dataTransfer.types.includes('Files')) return
    dragDepth.current = Math.max(0, dragDepth.current - 1)
    if (dragDepth.current === 0) setDragging(false)
  }

  function drop(event: DragEvent<HTMLElement>) {
    if (!event.dataTransfer.types.includes('Files')) return
    event.preventDefault()
    dragDepth.current = 0
    setDragging(false)
    if (event.dataTransfer.files.length > 0)
      uploadFiles(event.dataTransfer.files)
  }

  const sorted = useMemo(
    () =>
      [...messages].sort((left, right) => left.created_at - right.created_at),
    [messages],
  )

  return (
    <section
      className="chat"
      aria-label={`与 ${peer.name} 收发文件`}
      onDragEnter={dragEnter}
      onDragLeave={dragLeave}
      onDragOver={(event) => {
        if (event.dataTransfer.types.includes('Files')) {
          event.preventDefault()
          event.dataTransfer.dropEffect = canAttach ? 'copy' : 'none'
        }
      }}
      onDrop={drop}
    >
      <div className="chat-history" ref={scrollArea} aria-label="设备文件">
        <InlineError error={transfersError} />
        {transfersLoading && <p className="loading">正在读取传输记录…</p>}
        <TransferRows
          records={transfers}
          peers={[peer]}
          peerId={peer.id}
          agentAvailable={agentAvailable}
          localPlatform={localPlatform}
        />
        {!transfersLoading &&
          !transfersError &&
          !uploadIds &&
          !transfers.some((transfer) => transfer.peer_id === peer.id) && (
            <EmptyState icon={<Upload size={29} />} title="暂无文件" />
          )}
      </div>
      <InlineError error={messagesError} />
      {(sorted.length > 0 || messagesError || isLoading) && (
        <details
          className="text-history"
          open={textOpen}
          onToggle={(event) => {
            const open = event.currentTarget.open
            if (open) followText.current = true
            setTextOpen(open)
          }}
        >
          <summary>文字记录</summary>
          <div
            className="text-history-scroll"
            ref={textScroll}
            onScroll={(event) => {
              const area = event.currentTarget
              followText.current =
                area.scrollHeight - area.scrollTop - area.clientHeight < 48
            }}
          >
            {!messagesError && isLoading && (
              <p className="loading">正在读取文字记录…</p>
            )}
            {sorted.length > 0 && (
              <ol
                className="messages"
                aria-label="文字记录"
                aria-live="polite"
                aria-relevant="additions"
              >
                {sorted.map((message) => (
                  <MessageBubble
                    key={message.id}
                    message={message}
                    agentAvailable={agentAvailable}
                  />
                ))}
              </ol>
            )}
          </div>
        </details>
      )}
      <div className="composer-area">
        <InlineError error={fileError || send.error} />
        {!peer.online && agentAvailable && (
          <p className="composer-note">
            <CircleHelp size={15} aria-hidden="true" />{' '}
            设备离线。消息将在对方重新连接后继续发送。
          </p>
        )}
        <form className="composer" onSubmit={sendMessage}>
          <input
            type="file"
            multiple
            hidden
            ref={inputFile}
            onChange={(event) => {
              if (event.currentTarget.files)
                uploadFiles(event.currentTarget.files)
              event.currentTarget.value = ''
            }}
          />
          <button
            className="button button-primary attach-button"
            type="button"
            aria-label="选择文件"
            title="选择文件"
            disabled={!canAttach}
            onClick={() => inputFile.current?.click()}
          >
            <Paperclip size={18} aria-hidden="true" /> 选择文件
          </button>
          <textarea
            ref={inputMessage}
            value={draft}
            aria-label="输入消息"
            aria-describedby={tooLong ? 'message-limit' : undefined}
            aria-invalid={tooLong || undefined}
            placeholder="输入消息…"
            onChange={(event) => updateDraft(peer.id, event.target.value)}
            onKeyDown={(event) => {
              if (
                event.key === 'Enter' &&
                !event.shiftKey &&
                !event.nativeEvent.isComposing &&
                event.nativeEvent.keyCode !== 229
              ) {
                event.preventDefault()
                event.currentTarget.form?.requestSubmit()
              }
            }}
          />
          <button
            className="button send-button"
            type="submit"
            disabled={!hasText || tooLong || !agentAvailable || send.isPending}
          >
            <Send size={16} aria-hidden="true" /> 发送
          </button>
        </form>
        {tooLong && (
          <p
            id="message-limit"
            className="composer-note text-error"
            role="alert"
          >
            单条消息最多 16 KiB。
          </p>
        )}
      </div>
      {dragging && (
        <div className="drop-overlay" aria-hidden="true">
          <Upload size={32} />
          <strong>{canAttach ? '松开以上传文件' : '本地服务暂不可用'}</strong>
        </div>
      )}
    </section>
  )
}

function MessageBubble({
  message,
  agentAvailable,
}: {
  message: Message
  agentAvailable: boolean
}) {
  const client = useQueryClient()
  const retry = useMutation({
    mutationFn: () => api.retryMessage(message.id),
    onSettled: () =>
      void client.invalidateQueries({
        queryKey: agentKeys.messages(message.peer_id),
      }),
  })
  const outgoing = message.direction === 'outgoing'
  const [copyResult, setCopyResult] = useState<'copied' | 'error' | null>(null)

  async function copyMessage() {
    try {
      await navigator.clipboard.writeText(message.body)
      setCopyResult('copied')
    } catch {
      setCopyResult('error')
    }
  }

  return (
    <li className={outgoing ? 'message message-outgoing' : 'message'}>
      <div className="message-bubble">{message.body}</div>
      <div className="message-meta">
        <time dateTime={isoTime(message.created_at)}>
          {formatTime(message.created_at)}
        </time>
        {outgoing && (
          <span className={message.status === 'failed' ? 'text-error' : ''}>
            {messageLabels[message.status]}
          </span>
        )}
        {outgoing && message.status === 'failed' && (
          <button
            className="text-button"
            type="button"
            disabled={retry.isPending || !agentAvailable}
            onClick={() => retry.mutate()}
          >
            重试
          </button>
        )}
        <button
          className="icon-button message-copy"
          type="button"
          aria-label="复制消息"
          title={copyResult === 'copied' ? '已复制' : '复制消息'}
          onClick={() => void copyMessage()}
        >
          {copyResult === 'copied' ? (
            <Check size={15} aria-hidden="true" />
          ) : (
            <Copy size={15} aria-hidden="true" />
          )}
        </button>
      </div>
      <p
        className={copyResult === 'error' ? 'message-copy-error' : 'sr-only'}
        role="status"
      >
        {copyResult === 'copied' && '消息已复制'}
        {copyResult === 'error' && '无法访问剪贴板，请选中消息文字并复制。'}
      </p>
      <InlineError error={retry.error} />
    </li>
  )
}
