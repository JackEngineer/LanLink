import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useState, type FormEvent } from 'react'
import { api } from './api'
import { InlineError, Modal } from './components'
import { PairingRequests } from './devices'
import type { Pairing } from './lanlink'
import { useUi } from './ui-state'
import { agentKeys } from './use-lanlink'

export function ConnectDeviceDialog({
  agentAvailable,
  pairings,
  onClose,
}: {
  agentAvailable: boolean
  pairings: Pairing[]
  onClose: () => void
}) {
  const client = useQueryClient()
  const selectPeer = useUi((state) => state.selectPeer)
  const setPairingId = useUi((state) => state.setPairingId)
  const [address, setAddress] = useState('')
  const local = useQuery({
    queryKey: agentKeys.connectionAddresses,
    queryFn: ({ signal }) => api.connectionAddresses(signal),
    enabled: agentAvailable,
  })
  const connect = useMutation({
    mutationFn: api.connect,
    onSuccess: () => client.invalidateQueries({ queryKey: agentKeys.peers }),
  })

  function findDevice(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    const endpoint = address.trim()
    if (!endpoint || !agentAvailable || connect.isPending) return
    connect.mutate(endpoint, {
      onSuccess: ({ peer_id }) => {
        selectPeer(peer_id)
        onClose()
      },
    })
  }

  return (
    <Modal title="通过地址连接" onClose={onClose}>
      <div aria-live="polite">
        <PairingRequests
          pairings={pairings.filter((pairing) => !pairing.local_confirmed)}
          onSelect={(pairing) => {
            onClose()
            selectPeer(pairing.peer_id)
            setPairingId(pairing.id)
          }}
        />
      </div>
      <p className="modal-copy">
        请对方也打开「通过地址连接」，把其中的本机地址告诉你。
      </p>
      <form onSubmit={findDevice}>
        <label className="mobile-field">
          对方的连接地址
          <input
            type="text"
            placeholder="例如 192.168.1.8:38762"
            autoCapitalize="none"
            autoComplete="off"
            spellCheck={false}
            required
            maxLength={64}
            value={address}
            readOnly={connect.isPending}
            onChange={(event) => {
              setAddress(event.target.value)
              if (connect.isError) connect.reset()
            }}
          />
        </label>
        <button
          className="button button-primary button-small"
          type="submit"
          disabled={!agentAvailable || !address.trim() || connect.isPending}
        >
          {connect.isPending ? '正在查找…' : '查找设备'}
        </button>
        <span className="sr-only" role="status">
          {connect.isPending && '正在查找对方的设备'}
        </span>
        <InlineError error={connect.error} />
      </form>
      <section className="connection-addresses" aria-label="本机连接地址">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3>本机地址</h3>
          <button
            type="button"
            className="text-button"
            disabled={!agentAvailable || local.isFetching}
            onClick={() => void local.refetch()}
          >
            刷新地址
          </button>
        </div>
        {!agentAvailable ? (
          <p>请重新打开 LANLink，再试一次。</p>
        ) : local.isPending ? (
          <p role="status">正在读取本机地址…</p>
        ) : local.isError ? (
          <InlineError error={local.error} />
        ) : local.data.addresses.length === 0 ? (
          <p>尚未找到可分享的地址。请连接局域网后刷新。</p>
        ) : (
          <>
            <ul>
              {local.data.addresses.map((endpoint) => (
                <li key={endpoint}>
                  <input
                    className="local-address"
                    aria-label={`本机地址 ${endpoint}`}
                    value={endpoint}
                    readOnly
                    onFocus={(event) => event.currentTarget.select()}
                  />
                </li>
              ))}
            </ul>
            {local.data.addresses.length > 1 && (
              <p>请把与对方处于同一网络的地址告诉对方。</p>
            )}
          </>
        )}
      </section>
      <details className="connection-help">
        <summary>仍然找不到设备？</summary>
        <ul>
          <li>确认两台电脑都已打开 LANLink，并连接同一局域网。</li>
          <li>访客 Wi-Fi 可能禁止设备互访，请切换到同一个可信网络。</li>
          <li>在 Windows 防火墙中允许 LANLink 访问受信任的专用网络。</li>
        </ul>
      </details>
    </Modal>
  )
}
