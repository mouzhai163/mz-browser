import { beforeEach, describe, expect, it, vi } from 'vitest';

const data = new Map<string, unknown>();
vi.mock('../../../store-commands', () => ({
  getStoreKey: vi.fn(async (key: string) => {
    await new Promise((resolve) => setTimeout(resolve, 1));
    return structuredClone(data.get(key));
  }),
  setStoreKey: vi.fn(async (key: string, value: unknown) => {
    await new Promise((resolve) => setTimeout(resolve, 1));
    data.set(key, structuredClone(value));
  }),
}));

import {
  getEnvironmentFrontProxies,
  getEnvironmentLocalProxyBindings,
  removeEnvironmentLocalProxyBinding,
  setEnvironmentFrontProxy,
  setEnvironmentLocalProxyBinding,
} from '../environment-local-proxy-binding-store';

describe('environment proxy bindings', () => {
  beforeEach(() => data.clear());

  it('keeps every binding when several environments are saved at once', async () => {
    const ids = Array.from({ length: 25 }, (_, index) => `env-${index}`);
    await Promise.all(ids.map((id) => setEnvironmentLocalProxyBinding(id, `node-${id}`)));
    expect(Object.keys(await getEnvironmentLocalProxyBindings()).sort()).toEqual([...ids].sort());
  });

  it('sets, replaces and clears a front node without touching other environments', async () => {
    await Promise.all([
      setEnvironmentFrontProxy('a', { source: 'local', key: '香港', name: '香港' }),
      setEnvironmentFrontProxy('b', { source: 'remote', key: 'uuid', name: 'v2ray' }),
    ]);
    await setEnvironmentFrontProxy('a', null);
    const fronts = await getEnvironmentFrontProxies();
    expect(fronts.a).toBeUndefined();
    expect(fronts.b).toMatchObject({ env_uuid: 'b', source: 'remote', key: 'uuid' });
  });

  it('a failed change does not block the next one', async () => {
    const { setStoreKey } = await import('../../../store-commands');
    vi.mocked(setStoreKey).mockRejectedValueOnce(new Error('disk'));
    await expect(setEnvironmentLocalProxyBinding('x', 'n')).rejects.toThrow('disk');
    await setEnvironmentLocalProxyBinding('y', 'n');
    await removeEnvironmentLocalProxyBinding('missing');
    expect(Object.keys(await getEnvironmentLocalProxyBindings())).toEqual(['y']);
  });

  it('remembers which environments were confirmed to need no local proxy', async () => {
    const key = 'environment.local_proxy_bindings';
    const lost = { node_name: 'n', updated_at: '2026-11-15T08:00:10.123Z' };
    data.set(key, { undefined: lost, a: { env_uuid: 'a', node_name: 'n', updated_at: '' } });
    await removeEnvironmentLocalProxyBinding('a');
    await removeEnvironmentLocalProxyBinding('b');
    await removeEnvironmentLocalProxyBinding('b');
    expect(data.get(key)).toEqual({ undefined: { ...lost, dismissed: ['a', 'b'] } });
    await setEnvironmentLocalProxyBinding('c', 'n');
    expect(data.get(key)).toHaveProperty('undefined.dismissed', ['a', 'b']);
  });
});
