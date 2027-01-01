import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

let clashRunning = false;
const invoke = vi.fn(async (command: string) => {
  if (command === 'find_process') return { running: clashRunning, process: null };
  if (command === 'get_mihomo_status') return { attached: false, controller: null };
  return null;
});
vi.mock('@/lib/tauri', () => ({ invoke: (command: string) => invoke(command) }));

const data = new Map<string, unknown>();
vi.mock('../../../store-commands', () => ({
  getStoreKey: vi.fn(async (key: string) => data.get(key)),
}));

import { useMihomoRuntimeStore } from '../mihomo-runtime-store';

const HALF_MINUTE = 30_000;
const checks = () => invoke.mock.calls.filter(([command]) => command === 'find_process').length;
const state = () => useMihomoRuntimeStore.getState();

describe('Clash process checks', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.stubGlobal('window', globalThis);
    clashRunning = false;
    data.clear();
    invoke.mockClear();
  });
  afterEach(() => {
    state().stopPolling();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it('checks once and stops for users who never used Clash', async () => {
    state().startPolling();
    await vi.advanceTimersByTimeAsync(0);
    const first = checks();
    expect(first).toBeGreaterThan(0);
    expect(state()).toMatchObject({ running: false, used: false });
    await vi.advanceTimersByTimeAsync(HALF_MINUTE * 4);
    expect(checks()).toBe(first);
  });

  it.each([
    ['mihomo.local_proxies', [{ node_name: 'a' }]],
    ['mihomo.connection_config', { controller: 'http://127.0.0.1:9097' }],
  ])('keeps checking when %s is saved', async (key, value) => {
    data.set(key, value);
    state().startPolling();
    await vi.advanceTimersByTimeAsync(0);
    const first = checks();
    expect(state().used).toBe(true);
    await vi.advanceTimersByTimeAsync(HALF_MINUTE * 2);
    expect(checks()).toBe(first * 3);
  });

  it('keeps checking while Clash runs, and while the local proxy page is open', async () => {
    clashRunning = true;
    state().startPolling();
    await vi.advanceTimersByTimeAsync(0);
    const first = checks();
    await vi.advanceTimersByTimeAsync(HALF_MINUTE);
    expect(checks()).toBeGreaterThan(first);

    clashRunning = false;
    const stopWatching = state().watch();
    await vi.advanceTimersByTimeAsync(0);
    clashRunning = true;
    await vi.advanceTimersByTimeAsync(HALF_MINUTE);
    expect(state().running).toBe(true);

    clashRunning = false;
    stopWatching();
    await vi.advanceTimersByTimeAsync(HALF_MINUTE);
    const last = checks();
    await vi.advanceTimersByTimeAsync(HALF_MINUTE * 3);
    expect(checks()).toBe(last);
  });

  it('stops for good when polling is turned off during a check', async () => {
    data.set('mihomo.local_proxies', [{}]);
    state().startPolling();
    state().stopPolling();
    await vi.advanceTimersByTimeAsync(0);
    const last = checks();
    await vi.advanceTimersByTimeAsync(HALF_MINUTE * 3);
    expect(checks()).toBe(last);
  });
});
