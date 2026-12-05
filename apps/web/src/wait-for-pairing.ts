import type { QueryClient } from '@tanstack/react-query'
import type { Pairing } from './lanlink'
import { agentKeys } from './use-lanlink'

export function waitForPairingCode(client: QueryClient, id: string) {
  return new Promise<void>((resolve, reject) => {
    function check() {
      const pairings = client.getQueryData<Pairing[]>(agentKeys.pairings)
      if (pairings?.some((pairing) => pairing.id === id)) {
        clearTimeout(timer)
        unsubscribe()
        resolve()
      }
    }

    const unsubscribe = client.getQueryCache().subscribe(check)
    const timer = setTimeout(() => {
      unsubscribe()
      reject(
        new Error(
          '尚未收到安全码。请确认对方仍打开 LANLink，两台电脑连在同一局域网，然后重试配对。',
        ),
      )
    }, 30_000)
    check()
  })
}
