import { useMutation, useQueryClient } from '@tanstack/react-query'
import {
  ArrowLeftRight,
  Check,
  ChevronRight,
  Link2,
  MessageSquare,
  QrCode,
  Radio,
  RefreshCw,
  Settings2,
  X,
} from 'lucide-react'
import { useEffect, useState, type ReactNode } from 'react'
import { api } from './api'
import { DeviceIcon, InlineError, Modal } from './components'
import {
  platformName,
  type Device,
  type DiscoveryHint,
  type DiscoveryStatus,
  type Pairing,
  type Peer,
} from './lanlink'
import { agentKey } from './use-lanlink'
import { useUi } from './ui-state'

export const DISCOVERY_EMPTY_DELAY_MS = 5_000

interface SidebarProps {
  device: Device | undefined
  peers: Peer[]
  discovery?: DiscoveryStatus
  refreshing?: boolean
  agentStatus: string
  agentAvailable: boolean
  peersLoading: boolean
  incomingCount: number
  onRefresh?: () => void
  onConnect: () => void
  onMobile?: () => void
}

function defaultDiagnosticHints(platform?: string): DiscoveryHint[] {
  const os = (platform ?? '').toLowerCase()
  if (os === 'macos') {
    return [
      {
        kind: 'macos_local_network_permission',
        title: '暂未发现同网设备',
        detail:
          '请检查 macOS「系统设置 → 隐私与安全性 → 本地网络」权限，确认同一 Wi-Fi 且未开启 VPN 隧道。',
      },
    ]
  }
  if (os === 'windows') {
    return [
      {
        kind: 'windows_firewall',
        title: '暂未发现同网设备',
        detail:
          '请检查 Windows 防火墙是否放行专用网络，确认同一 Wi-Fi 且未开启 VPN 隧道。',
      },
    ]
  }
  return [
    {
      kind: 'multi_nic_or_vpn',
      title: '暂未发现同网设备',
      detail:
        '请确认两台设备在同一局域网，检查系统防火墙及多网卡 / VPN 网段是否一致。',
    },
  ]
}

function useDiscoveryEmptyElapsed(
  active: boolean,
  startedAt: number | undefined,
): boolean {
  const computeElapsed = (start: number | undefined) =>
    start !== undefined && Date.now() - start >= DISCOVERY_EMPTY_DELAY_MS

  const [elapsed, setElapsed] = useState(() => computeElapsed(startedAt))

  useEffect(() => {
    if (!active) {
      return
    }
    const remaining =
      startedAt !== undefined
        ? Math.max(0, DISCOVERY_EMPTY_DELAY_MS - (Date.now() - startedAt))
        : DISCOVERY_EMPTY_DELAY_MS
    if (remaining === 0) {
      const immediate = window.setTimeout(() => setElapsed(true), 0)
      return () => window.clearTimeout(immediate)
    }
    const timer = window.setTimeout(() => setElapsed(true), remaining)
    return () => window.clearTimeout(timer)
  }, [active, startedAt])

  if (!active) return false
  return elapsed || computeElapsed(startedAt)
}

export function Sidebar({
  device,
  peers,
  discovery,
  refreshing = false,
  agentStatus,
  agentAvailable,
  peersLoading,
  incomingCount,
  onRefresh,
  onConnect,
  onMobile,
}: SidebarProps) {
  const peerId = useUi((state) => state.peerId)
  const view = useUi((state) => state.view)
  const open = useUi((state) => state.sidebarOpen)
  const setView = useUi((state) => state.setView)
  const selectPeer = useUi((state) => state.selectPeer)
  const setSidebarOpen = useUi((state) => state.setSidebarOpen)

  // 已配对设备置顶，组内按在线优先、名称升序排列
  const paired = [...peers.filter((peer) => peer.paired)].sort(
    (a, b) =>
      Number(b.online) - Number(a.online) || a.name.localeCompare(b.name),
  )
  const nearby = peers.filter((peer) => !peer.paired && peer.online)
  const showEmptyDiagnostics = useDiscoveryEmptyElapsed(
    agentAvailable && !peersLoading && nearby.length === 0,
    discovery?.started_at,
  )
  const hints =
    discovery && discovery.hints.length > 0
      ? discovery.hints
      : defaultDiagnosticHints(discovery?.platform ?? device?.platform)

  return (
    <>
      {open && (
        <button
          type="button"
          className="sidebar-scrim"
          aria-label="关闭设备侧栏"
          onClick={() => setSidebarOpen(false)}
        />
      )}
      <aside
        id="device-sidebar"
        className={open ? 'sidebar sidebar-open' : 'sidebar'}
        aria-label="设备与导航"
      >
        <div className="brand">
          <img className="brand-mark" src="/logo.png" alt="" />
          <span>LANLink</span>
          <button
            type="button"
            className="icon-button mobile-only ml-auto"
            aria-label="关闭设备侧栏"
            onClick={() => setSidebarOpen(false)}
          >
            <X size={20} aria-hidden="true" />
          </button>
        </div>
        <nav className="main-nav" aria-label="主要导航">
          <button
            type="button"
            aria-current={view === 'chat' ? 'page' : undefined}
            onClick={() => setView('chat')}
          >
            <MessageSquare size={17} aria-hidden="true" />
            聊天
          </button>
          <button
            type="button"
            aria-current={view === 'transfers' ? 'page' : undefined}
            onClick={() => setView('transfers')}
          >
            <ArrowLeftRight size={17} aria-hidden="true" />
            文件传输
            {incomingCount > 0 && (
              <span
                className="nav-count"
                aria-label={`${incomingCount} 个文件待接收`}
              >
                {incomingCount}
              </span>
            )}
          </button>
          <button
            type="button"
            aria-current={view === 'settings' ? 'page' : undefined}
            onClick={() => setView('settings')}
          >
            <Settings2 size={17} aria-hidden="true" />
            设置
          </button>
        </nav>
        <div className="device-list">
          {paired.length > 0 && (
            <DeviceGroup
              title="已配对"
              peers={paired}
              agentAvailable={agentAvailable}
              selectedId={view === 'chat' ? peerId : null}
              onSelect={selectPeer}
            />
          )}
          <DeviceGroup
            title="附近设备"
            peers={nearby}
            agentAvailable={agentAvailable}
            selectedId={view === 'chat' ? peerId : null}
            onSelect={selectPeer}
            action={
              onRefresh && (
                <button
                  type="button"
                  className="icon-button discovery-refresh"
                  aria-label="刷新附近设备"
                  title="重新探测局域网设备"
                  disabled={!agentAvailable || refreshing}
                  onClick={onRefresh}
                >
                  <RefreshCw
                    size={14}
                    className={refreshing ? 'spin' : undefined}
                    aria-hidden="true"
                  />
                </button>
              )
            }
            emptyContent={
              !agentAvailable || peersLoading ? (
                <p className="device-empty">正在读取设备…</p>
              ) : !showEmptyDiagnostics ? (
                <p className="discovery-scanning" role="status">
                  <Radio size={14} aria-hidden="true" />
                  正在自动发现同网设备…
                </p>
              ) : (
                <div className="discovery-empty" role="status">
                  <div className="discovery-local-ip">
                    <span>本机 IP</span>
                    <code>{discovery?.local_ip ?? '未检测到局域网 IP'}</code>
                  </div>
                  <ul className="discovery-hints">
                    {hints.map((hint, index) => (
                      <li key={`${hint.kind}-${index}`}>
                        <strong>{hint.title}</strong>
                        <span>{hint.detail}</span>
                      </li>
                    ))}
                  </ul>
                  <div className="discovery-fallback">
                    <button
                      type="button"
                      className="discovery-fallback-link"
                      aria-haspopup="dialog"
                      disabled={!agentAvailable}
                      onClick={onConnect}
                    >
                      <Link2 size={13} aria-hidden="true" />
                      手动连 IP
                    </button>
                    {onMobile && (
                      <button
                        type="button"
                        className="discovery-fallback-link"
                        aria-haspopup="dialog"
                        disabled={!agentAvailable}
                        onClick={onMobile}
                      >
                        <QrCode size={13} aria-hidden="true" />
                        扫码
                      </button>
                    )}
                  </div>
                </div>
              )
            }
          />
          {(!showEmptyDiagnostics || nearby.length > 0) && (
            <div className="sidebar-fallback-row">
              <button
                type="button"
                className="discovery-fallback-link"
                aria-haspopup="dialog"
                disabled={!agentAvailable}
                onClick={onConnect}
              >
                <Link2 size={13} aria-hidden="true" />
                手动连 IP
              </button>
              {onMobile && (
                <button
                  type="button"
                  className="discovery-fallback-link"
                  aria-haspopup="dialog"
                  disabled={!agentAvailable}
                  onClick={onMobile}
                >
                  <QrCode size={13} aria-hidden="true" />
                  扫码
                </button>
              )}
            </div>
          )}
        </div>
        <div className="sidebar-footer">
          <span className="device-avatar">
            <DeviceIcon platform={device?.platform} />
          </span>
          <div className="min-w-0">
            <div className="local-name" title={device?.name}>
              {device?.name || '此设备'}
            </div>
            <div className="service-status">
              <span
                className={
                  agentAvailable ? 'status-dot status-online' : 'status-dot'
                }
              />
              {agentStatus}
            </div>
          </div>
        </div>
      </aside>
    </>
  )
}

function DeviceGroup({
  title,
  peers,
  agentAvailable,
  selectedId,
  onSelect,
  action,
  emptyContent,
}: {
  title: string
  peers: Peer[]
  agentAvailable: boolean
  selectedId: string | null
  onSelect: (id: string) => void
  action?: ReactNode
  emptyContent?: ReactNode
}) {
  return (
    <div className="device-group">
      <div className="device-group-header">
        <h2>{title}</h2>
        {action}
      </div>
      {peers.length === 0 ? (
        emptyContent
      ) : (
        <ul>
          {peers.map((peer) => {
            const primaryIp = peer.addresses[0]
            return (
              <li key={peer.id}>
                <button
                  type="button"
                  className={
                    agentAvailable && !peer.online
                      ? 'device-row device-row-offline'
                      : 'device-row'
                  }
                  aria-pressed={selectedId === peer.id}
                  onClick={() => onSelect(peer.id)}
                >
                  <span className="device-avatar">
                    <DeviceIcon platform={peer.platform} />
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="device-name" title={peer.name}>
                      {peer.name}
                    </span>
                    <span className="device-detail">
                      {platformName(peer.platform)} ·{' '}
                      {agentAvailable
                        ? peer.online
                          ? '在线'
                          : '离线'
                        : '状态未知'}
                    </span>
                    {primaryIp && (
                      <span className="device-ip" title={primaryIp}>
                        {primaryIp}
                      </span>
                    )}
                  </span>
                  <span
                    className={
                      agentAvailable && peer.online
                        ? 'status-dot status-online'
                        : 'status-dot'
                    }
                    aria-hidden="true"
                  />
                </button>
              </li>
            )
          })}
        </ul>
      )}
    </div>
  )
}

export function PairingRequests({
  pairings,
  onSelect,
}: {
  pairings: Pairing[]
  onSelect: (pairing: Pairing) => void
}) {
  if (pairings.length === 0) return null

  return (
    <div className="request-bar" aria-label="设备配对">
      {pairings.map((pairing) => (
        <button
          type="button"
          key={pairing.id}
          aria-haspopup="dialog"
          onClick={() => onSelect(pairing)}
        >
          <Link2 size={17} aria-hidden="true" />
          <span className="min-w-0 truncate">
            {pairing.local_confirmed ? '等待配对确认' : '有配对请求'} ·{' '}
            {pairing.peer_name}
          </span>
          <ChevronRight size={16} aria-hidden="true" />
        </button>
      ))}
    </div>
  )
}

export function PairingDialog({
  pairing,
  now,
  agentAvailable,
  onClose,
}: {
  pairing: Pairing
  now: number
  agentAvailable: boolean
  onClose: () => void
}) {
  const client = useQueryClient()
  const expired = pairing.expires_at <= now
  const seconds = Math.max(0, Math.ceil((pairing.expires_at - now) / 1000))
  const confirm = useMutation({
    mutationFn: (accept: boolean) => api.confirm(pairing.id, accept),
    onSettled: () => void client.invalidateQueries({ queryKey: agentKey }),
    onSuccess: (_result, accept) => {
      if (!accept) onClose()
    },
  })
  const localConfirmed =
    pairing.local_confirmed || (confirm.isSuccess && confirm.variables)

  return (
    <Modal title="确认设备配对" onClose={onClose}>
      <p className="modal-copy">
        请在「{pairing.peer_name}」上核对安全码。两台设备都需要确认。
      </p>
      <div className="security-code" aria-label={`安全码 ${pairing.code}`}>
        {pairing.code}
      </div>
      <div className="pairing-checks">
        <span>
          {localConfirmed ? <Check size={16} /> : <Radio size={16} />} 此设备
          {localConfirmed ? '已确认' : '待确认'}
        </span>
        <span>
          {pairing.remote_confirmed ? <Check size={16} /> : <Radio size={16} />}{' '}
          对方{pairing.remote_confirmed ? '已确认' : '待确认'}
        </span>
      </div>
      <p className="modal-detail">
        {expired ? '此配对请求已过期。' : `${seconds} 秒后过期`}
      </p>
      <InlineError error={confirm.error} />
      <div className="modal-actions">
        {expired ? (
          <button className="button" type="button" onClick={onClose}>
            关闭
          </button>
        ) : (
          <>
            <button
              className="button"
              type="button"
              disabled={confirm.isPending || !agentAvailable}
              onClick={() => confirm.mutate(false)}
            >
              拒绝
            </button>
            <button
              className="button button-primary"
              type="button"
              disabled={
                confirm.isPending || Boolean(localConfirmed) || !agentAvailable
              }
              onClick={() => confirm.mutate(true)}
            >
              {localConfirmed ? '已确认' : '安全码一致，确认'}
            </button>
          </>
        )}
      </div>
    </Modal>
  )
}
