import { create } from 'zustand';
import { invoke } from '@/lib/tauri';
import { getStoreKey } from '../../store-commands';

const MIHOMO_PROCESS_GROUPS = [
  ['clash-verge'],
  ['clash-verge-rev'],
  ['mihomo'],
];
const MIHOMO_PROCESS_POLL_INTERVAL_MS = 30_000;

interface ProcessInfo {
  process_name: string;
  pid: number;
  executable_path?: string | null;
}

interface FindProcessResult {
  running: boolean;
  process: ProcessInfo | null;
}

interface MihomoStatus {
  attached: boolean;
  controller: string | null;
  config_path?: string | null;
}

interface MihomoRuntimeState {
  running: boolean;
  /** 用过 Clash：连接过，或添加过本地代理。没用过也没在运行时，侧边栏不显示图标，也不定时检查 */
  used: boolean;
  attached: boolean;
  controller: string | null;
  configPath: string | null;
  processName: string | null;
  pid: number | null;
  executablePath: string | null;
  checkedAt: number | null;
  checking: boolean;
  polling: boolean;
  error: string | null;
  refresh: () => Promise<void>;
  /** 本地代理页打开期间一直检查（用户可能正要启动 Clash），返回停止函数 */
  watch: () => () => void;
  startPolling: () => void;
  stopPolling: () => void;
}

let pollingTimer: number | null = null;
let watchers = 0;

/** 读不到时当作用过，宁可多检查 */
async function hasUsedMihomo(): Promise<boolean> {
  try {
    const [proxies, connection] = await Promise.all([
      getStoreKey<unknown[]>('mihomo.local_proxies'),
      getStoreKey<unknown>('mihomo.connection_config'),
    ]);
    return Boolean(connection) || (Array.isArray(proxies) && proxies.length > 0);
  } catch {
    return true;
  }
}

async function queryMihomoProcess(): Promise<FindProcessResult> {
  for (const names of MIHOMO_PROCESS_GROUPS) {
    const result = await invoke<FindProcessResult>('find_process', {
      names,
      matchAll: names.length > 1,
    });
    if (result.running) {
      return result;
    }
  }

  return {
    running: false,
    process: null,
  };
}

export const useMihomoRuntimeStore = create<MihomoRuntimeState>((set, get) => ({
  running: false,
  used: false,
  attached: false,
  controller: null,
  configPath: null,
  processName: null,
  pid: null,
  executablePath: null,
  checkedAt: null,
  checking: false,
  polling: false,
  error: null,
  refresh: async () => {
    set({ checking: true });
    try {
      const result = await queryMihomoProcess();

      if (!result.running) {
        set({
          running: false,
          attached: false,
          controller: null,
          configPath: null,
          processName: null,
          pid: null,
          executablePath: null,
          checkedAt: Date.now(),
          checking: false,
          error: null,
        });
        await afterCheck(set, get);
        return;
      }

      let status: MihomoStatus | null = null;
      try {
        status = await invoke<MihomoStatus>('get_mihomo_status');
      } catch {
        status = null;
      }

      if (status?.attached) {
        try {
          await invoke<boolean>('ensure_mihomo_local_proxy_listeners');
        } catch {
          // Keep the runtime status refresh lightweight; listener self-heal failure
          // should not block the main Mihomo status update cycle.
        }
      }

      set({
        running: true,
        attached: status?.attached ?? false,
        controller: status?.controller ?? null,
        configPath: status?.config_path ?? null,
        processName: result.process?.process_name ?? null,
        pid: result.process?.pid ?? null,
        executablePath: result.process?.executable_path ?? null,
        checkedAt: Date.now(),
        checking: false,
        error: null,
      });
    } catch (error) {
      set({
        running: false,
        attached: false,
        controller: null,
        configPath: null,
        processName: null,
        pid: null,
        executablePath: null,
        checkedAt: Date.now(),
        checking: false,
        error: error instanceof Error ? error.message : '检测 Mihomo 进程失败',
      });
    }

    await afterCheck(set, get);
  },
  watch: () => {
    watchers += 1;
    void get().refresh();
    return () => {
      watchers -= 1;
    };
  },
  startPolling: () => {
    if (get().polling) {
      return;
    }
    set({ polling: true });
    void get().refresh();
  },
  stopPolling: () => {
    clearNext();
    set({ polling: false });
  },
}));

function clearNext() {
  if (pollingTimer != null) {
    window.clearTimeout(pollingTimer);
    pollingTimer = null;
  }
}

/** 每次检查完再决定要不要排下一次；没用过 Clash 的用户只在启动时和打开本地代理页时检查 */
async function afterCheck(
  set: (state: Partial<MihomoRuntimeState>) => void,
  get: () => MihomoRuntimeState
) {
  set({ used: await hasUsedMihomo() });
  clearNext();
  const { polling, running, used } = get();
  if (!polling || !(running || used || watchers > 0)) {
    return;
  }
  pollingTimer = window.setTimeout(() => {
    void get().refresh();
  }, MIHOMO_PROCESS_POLL_INTERVAL_MS);
}
