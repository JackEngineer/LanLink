import { useMutation, useQueryClient } from '@tanstack/react-query'
import {
  ArrowDownToLine,
  ArrowLeftRight,
  ArrowUpFromLine,
  File,
  FolderOpen,
  X,
} from 'lucide-react'
import { useShallow } from 'zustand/react/shallow'
import { api } from './api'
import { EmptyState, InlineError } from './components'
import {
  formatBytes,
  formatTime,
  isoTime,
  percent,
  transferActions,
  transferLabels,
  type Peer,
  type Transfer,
  type TransferAction,
} from './lanlink'
import { agentKeys, useFileUploads } from './use-lanlink'
import { useUi } from './ui-state'

interface TransfersProps {
  records: Transfer[]
  peers: Peer[]
  agentAvailable: boolean
  isLoading: boolean
  error: Error | null
  localPlatform?: string
}

const filters = [
  { id: 'all', label: '全部' },
  { id: 'incoming', label: '接收' },
  { id: 'outgoing', label: '发送' },
] as const

export function Transfers({
  records,
  peers,
  agentAvailable,
  isLoading,
  error,
  localPlatform,
}: TransfersProps) {
  const filter = useUi((state) => state.transferFilter)
  const setFilter = useUi((state) => state.setTransferFilter)
  const visible = records.filter(
    (transfer) => filter === 'all' || transfer.direction === filter,
  )
  const hasUploads = useUi((state) => state.uploads.length > 0)
  const showUploads = filter !== 'incoming' && hasUploads

  return (
    <section className="transfers content-scroll" aria-label="文件传输记录">
      <div className="content-inner">
        <div className="segmented" aria-label="筛选传输记录">
          {filters.map(({ id, label }) => (
            <button
              type="button"
              aria-pressed={filter === id}
              key={id}
              onClick={() => setFilter(id)}
            >
              {label}
            </button>
          ))}
        </div>
        <InlineError error={error} />
        {!error && isLoading && <p className="loading">正在读取传输记录…</p>}
        {!error && !isLoading && !showUploads && visible.length === 0 && (
          <EmptyState
            icon={<ArrowLeftRight size={29} />}
            title={filter === 'all' ? '暂无传输记录' : '没有符合条件的传输'}
          >
            {filter === 'all' && <p>选中设备即可收发文件。</p>}
          </EmptyState>
        )}
        <TransferRows
          records={visible}
          peers={peers}
          agentAvailable={agentAvailable}
          localPlatform={localPlatform}
          showUploads={filter !== 'incoming'}
        />
      </div>
    </section>
  )
}

export function IncomingTransfers({
  records,
  peers,
  currentPeerId,
}: {
  records: Transfer[]
  peers: Peer[]
  currentPeerId?: string
}) {
  const selectPeer = useUi((state) => state.selectPeer)
  const setView = useUi((state) => state.setView)
  const setFilter = useUi((state) => state.setTransferFilter)
  const sources = new Map<string, number>()
  for (const transfer of records) {
    if (
      transfer.direction === 'incoming' &&
      transfer.status === 'offered' &&
      transfer.peer_id !== currentPeerId
    ) {
      sources.set(transfer.peer_id, (sources.get(transfer.peer_id) ?? 0) + 1)
    }
  }
  if (sources.size === 0) return null

  return (
    <section className="incoming-transfers" aria-label="待接收文件">
      <div className="sr-only" role="status">
        {Array.from(sources.values()).reduce((sum, count) => sum + count, 0)}{' '}
        个文件待接收
      </div>
      {Array.from(sources, ([id, count]) => {
        const peer = peers.find((item) => item.id === id)
        return (
          <button
            type="button"
            className="button button-small"
            key={id}
            onClick={() => {
              if (peer?.paired) selectPeer(id)
              else {
                setFilter('incoming')
                setView('transfers')
              }
            }}
          >
            <ArrowDownToLine size={15} aria-hidden="true" />
            <span>
              {peer?.name || `设备 ${id.slice(0, 8)}`} · {count} 个待接收
            </span>
          </button>
        )
      })}
    </section>
  )
}

export function TransferRows({
  records,
  peers,
  peerId,
  agentAvailable,
  localPlatform,
  showUploads = true,
}: {
  records: Transfer[]
  peers: Peer[]
  peerId?: string
  agentAvailable: boolean
  localPlatform?: string
  showUploads?: boolean
}) {
  const names = new Map(peers.map((peer) => [peer.id, peer.name]))
  const visible = records
    .filter((transfer) => peerId === undefined || transfer.peer_id === peerId)
    .sort((left, right) => {
      const leftPending =
        left.status === 'offered' && left.direction === 'incoming'
      const rightPending =
        right.status === 'offered' && right.direction === 'incoming'
      return (
        Number(rightPending) - Number(leftPending) ||
        right.created_at - left.created_at
      )
    })
  return (
    <>
      {showUploads && (
        <UploadRows peerId={peerId} agentAvailable={agentAvailable} />
      )}
      {visible.length > 0 && (
        <ol className="transfer-list" aria-label="文件传输记录">
          {visible.map((transfer) => (
            <TransferRow
              key={transfer.id}
              transfer={transfer}
              peerName={
                names.get(transfer.peer_id) ||
                `设备 ${transfer.peer_id.slice(0, 8)}`
              }
              agentAvailable={agentAvailable}
              localPlatform={localPlatform}
              devicePage={peerId !== undefined}
            />
          ))}
        </ol>
      )}
    </>
  )
}

const actionLabels: Record<TransferAction, string> = {
  accept: '接收',
  reject: '拒绝',
  cancel: '取消',
  retry: '重试',
}

function TransferRow({
  devicePage,
  transfer,
  peerName,
  agentAvailable,
  localPlatform,
}: {
  devicePage: boolean
  transfer: Transfer
  peerName: string
  agentAvailable: boolean
  localPlatform?: string
}) {
  const client = useQueryClient()
  const perform = useMutation({
    mutationFn: (action: TransferAction) =>
      api.transferAction(transfer.id, action),
    onSettled: () =>
      void client.invalidateQueries({ queryKey: agentKeys.transfers }),
  })
  const reveal = useMutation({
    mutationFn: () => api.revealTransfer(transfer.id),
  })
  const canReveal = localPlatform === 'macos' || localPlatform === 'windows'
  const actions = transferActions(transfer)
  const incoming = transfer.direction === 'incoming'
  const DirectionIcon = incoming ? ArrowDownToLine : ArrowUpFromLine
  const inProgress =
    transfer.status === 'transferring' || transfer.status === 'paused'
  const downloadable = incoming && transfer.status === 'completed'

  return (
    <li className="transfer-row">
      <span className="file-avatar">
        <DirectionIcon size={20} aria-hidden="true" />
      </span>
      <div className="transfer-content">
        <h2 className="file-name" title={transfer.name}>
          {transfer.name}
        </h2>
        <div className="file-details">
          <span className="min-w-0 truncate" title={peerName}>
            {incoming ? '来自' : '发送至'} {peerName}
          </span>
          <span>{formatBytes(transfer.size)}</span>
          <time dateTime={isoTime(transfer.created_at)}>
            {formatTime(transfer.created_at)}
          </time>
        </div>
        {inProgress && (
          <FileProgress
            value={percent(transfer.offset, transfer.size)}
            label={`${transfer.name} 传输进度`}
            detail={`${formatBytes(transfer.offset)} / ${formatBytes(transfer.size)}`}
          />
        )}
        {transfer.error && <p className="file-error">{transfer.error}</p>}
        <InlineError error={perform.error || reveal.error} />
      </div>
      <div className="transfer-actions">
        <span className={`transfer-status status-${transfer.status}`}>
          {transferLabels[transfer.status]}
        </span>
        <div className="file-actions">
          {downloadable && canReveal && (
            <button
              className="button button-small"
              type="button"
              disabled={!agentAvailable || reveal.isPending}
              aria-label={`在文件夹中显示 ${transfer.name}`}
              onClick={() => reveal.mutate()}
            >
              <FolderOpen size={15} aria-hidden="true" /> 在文件夹中显示
            </button>
          )}
          {downloadable && agentAvailable && (!devicePage || !canReveal) && (
            <a
              className="button button-small"
              href={api.downloadUrl(transfer.id)}
              download={transfer.name}
              aria-label={`下载 ${transfer.name}`}
            >
              <ArrowDownToLine size={15} aria-hidden="true" /> 下载
            </a>
          )}
          {actions.map((action) => (
            <button
              className={
                action === 'accept'
                  ? 'button button-small button-primary'
                  : 'button button-small'
              }
              type="button"
              key={action}
              disabled={perform.isPending || !agentAvailable}
              aria-label={`${actionLabels[action]} ${transfer.name}`}
              onClick={() => perform.mutate(action)}
            >
              {actionLabels[action]}
            </button>
          ))}
        </div>
      </div>
    </li>
  )
}

export function UploadRows({
  peerId,
  agentAvailable,
}: {
  peerId?: string
  agentAvailable: boolean
}) {
  const uploads = useUi(
    useShallow((state) =>
      state.uploads.filter((item) => !peerId || item.peerId === peerId),
    ),
  )
  const { startUpload, dismissUpload } = useFileUploads()

  if (uploads.length === 0) return null

  return (
    <ul className="uploads" aria-label="本地文件上传">
      {uploads.map((item) => (
        <li className="upload-row" key={item.id}>
          <span className="file-avatar">
            <File size={19} aria-hidden="true" />
          </span>
          <div className="transfer-content">
            <div className="file-name" title={item.file.name}>
              {item.file.name}
            </div>
            {item.status === 'queued' && (
              <p className="file-details">
                等待上传 · {formatBytes(item.file.size)}
              </p>
            )}
            {item.status === 'uploading' && (
              <FileProgress
                value={item.progress}
                label={`${item.file.name} 上传进度`}
                detail={
                  item.progress === 100
                    ? '正在保存到本地服务…'
                    : `正在上传到本地服务 · ${formatBytes(item.file.size)}`
                }
              />
            )}
            {item.status === 'failed' && (
              <p className="file-error" role="alert">
                {item.error}
              </p>
            )}
          </div>
          {item.status === 'failed' && (
            <button
              className="button button-small"
              type="button"
              disabled={!agentAvailable}
              onClick={() => startUpload(item.peerId, item.file, item.id)}
            >
              重试上传
            </button>
          )}
          <button
            className="icon-button"
            type="button"
            title={item.status === 'failed' ? '移除' : '取消上传'}
            aria-label={
              item.status === 'failed'
                ? `移除 ${item.file.name}`
                : `取消上传 ${item.file.name}`
            }
            onClick={() => dismissUpload(item.id)}
          >
            <X size={17} aria-hidden="true" />
          </button>
        </li>
      ))}
    </ul>
  )
}

function FileProgress({
  value,
  label,
  detail,
}: {
  value: number
  label: string
  detail: string
}) {
  return (
    <div className="file-progress">
      <progress value={value} max={100} aria-label={label} />
      <span>{value}%</span>
      <small>{detail}</small>
    </div>
  )
}
