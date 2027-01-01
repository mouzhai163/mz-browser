import { getStoreKey, setStoreKey } from '../../store-commands';

const LOCAL_KEY = 'environment.local_proxy_bindings';
const FRONT_KEY = 'environment.front_proxy_bindings';

export interface EnvironmentLocalProxyBinding {
  env_uuid: string;
  node_name: string;
  updated_at: string;
  /** 只出现在旧版本写坏的那条记录里，见 LOST_KEY */
  dismissed?: string[];
}

/**
 * 0.0.3 之前创建环境时，本地代理绑定错存在这个键下。后端靠它认出丢了绑定的环境并阻止直连；
 * 用户重新确认过不用本地代理的环境记进 dismissed，就不再拦。
 */
const LOST_KEY = 'undefined';

export type EnvironmentLocalProxyBindingMap = Record<string, EnvironmentLocalProxyBinding>;

/** 前置节点：流量先经过它，再到环境的代理 IP */
export interface FrontProxySelection {
  /** local：Clash Verge 的节点，key 是节点名；remote：代理列表里的代理，key 是 UUID */
  source: 'local' | 'remote';
  key: string;
  /** 只用来显示 */
  name: string;
}

export interface EnvironmentFrontProxyBinding extends FrontProxySelection {
  env_uuid: string;
  updated_at: string;
}

export type EnvironmentFrontProxyBindingMap = Record<string, EnvironmentFrontProxyBinding>;

async function readMap<T>(key: string): Promise<Record<string, T>> {
  const raw = await getStoreKey<Record<string, T>>(key);
  return raw && typeof raw === 'object' ? raw : {};
}

// 每次修改都是“读整张表、改一项、写回去”。同时改几个环境时必须排队，
// 否则后写的会盖掉先写的，环境会丢掉绑定
let queue: Promise<unknown> = Promise.resolve();

function updateMap<T>(
  key: string,
  change: (current: Record<string, T>) => Record<string, T> | null
): Promise<void> {
  const run = queue.then(async () => {
    const next = change(await readMap<T>(key));
    if (next) {
      await setStoreKey(key, next);
    }
  });
  queue = run.catch(() => undefined);
  return run;
}

function without<T>(current: Record<string, T>, envUuid: string): Record<string, T> | null {
  if (!(envUuid in current)) {
    return null;
  }
  const next = { ...current };
  delete next[envUuid];
  return next;
}

export async function getEnvironmentLocalProxyBindings(): Promise<EnvironmentLocalProxyBindingMap> {
  return readMap<EnvironmentLocalProxyBinding>(LOCAL_KEY);
}

export async function setEnvironmentLocalProxyBinding(
  envUuid: string,
  nodeName: string
): Promise<void> {
  await updateMap<EnvironmentLocalProxyBinding>(LOCAL_KEY, (current) => ({
    ...current,
    [envUuid]: {
      env_uuid: envUuid,
      node_name: nodeName,
      updated_at: new Date().toISOString(),
    },
  }));
}

export async function removeEnvironmentLocalProxyBinding(envUuid: string): Promise<void> {
  await updateMap<EnvironmentLocalProxyBinding>(LOCAL_KEY, (current) => {
    const next = without(current, envUuid);
    const lost = current[LOST_KEY];
    if (!lost || lost.dismissed?.includes(envUuid)) {
      return next;
    }
    return {
      ...(next ?? current),
      [LOST_KEY]: { ...lost, dismissed: [...(lost.dismissed ?? []), envUuid] },
    };
  });
}

export async function getEnvironmentFrontProxies(): Promise<EnvironmentFrontProxyBindingMap> {
  return readMap<EnvironmentFrontProxyBinding>(FRONT_KEY);
}

/** 设置环境的前置节点；传 null 表示不用前置节点 */
export async function setEnvironmentFrontProxy(
  envUuid: string,
  front: FrontProxySelection | null
): Promise<void> {
  await updateMap<EnvironmentFrontProxyBinding>(FRONT_KEY, (current) =>
    front
      ? {
          ...current,
          [envUuid]: {
            env_uuid: envUuid,
            source: front.source,
            key: front.key,
            name: front.name,
            updated_at: new Date().toISOString(),
          },
        }
      : without(current, envUuid)
  );
}
