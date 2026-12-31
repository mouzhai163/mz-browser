import { create } from 'zustand';
import { invoke } from '@/lib/tauri';
import { listen } from '@tauri-apps/api/event';

/** 运行中环境的第一跳（本地节点或前置节点）状态，由主程序定时检查 */
export interface FirstHopStatus {
  env_uuid: string;
  name: string;
  chained: boolean;
  connected: boolean;
}

interface FirstHopState {
  /** 只保存断开的环境 */
  broken: Record<string, FirstHopStatus>;
  initListener: () => Promise<() => void>;
}

export const useFirstHopStore = create<FirstHopState>((set) => ({
  broken: {},
  initListener: async () => {
    const apply = (status: FirstHopStatus) =>
      set((state) => {
        const broken = { ...state.broken };
        if (status.connected) {
          delete broken[status.env_uuid];
        } else {
          broken[status.env_uuid] = status;
        }
        return { broken };
      });

    const unlisten = await listen<FirstHopStatus>('environment-first-hop-status', (event) =>
      apply(event.payload)
    );
    const statuses = await invoke<FirstHopStatus[]>('get_first_hop_statuses').catch(() => []);
    set({
      broken: Object.fromEntries(
        statuses.filter((status) => !status.connected).map((status) => [status.env_uuid, status])
      ),
    });
    return unlisten;
  },
}));
