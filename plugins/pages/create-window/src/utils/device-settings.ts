/**
 * 设备设置里用户可以手动填的值：MAC 地址、端口扫描白名单、启动参数。
 * 启动参数是否允许由后端最终判断（会破坏隔离的开关在启动时拒绝），这里只查格式。
 */
import type { DeviceSettings } from '../types';

const MAC = /^([0-9A-Fa-f]{2}[:-]){5}[0-9A-Fa-f]{2}$/;

/** 内核要求 17 个字符的 AA-BB-CC-DD-EE-FF（也接受冒号） */
export function isValidMacAddress(value: string | undefined): boolean {
  return MAC.test((value ?? '').trim());
}

/** 把用户输入的端口列表整理成内核要的 "80,443"；有不合法的项返回 null */
export function normalizePortList(value: string | undefined): string | null {
  const items = (value ?? '')
    .split(/[,，\s]+/)
    .map((item) => item.trim())
    .filter(Boolean);
  const ports: number[] = [];
  for (const item of items) {
    if (!/^\d{1,5}$/.test(item)) return null;
    const port = Number(item);
    if (port < 1 || port > 65535) return null;
    if (!ports.includes(port)) ports.push(port);
  }
  return ports.join(',');
}

/** 启动参数：英文分号或换行隔开，每项是 --name 或 --name=value */
export function splitStartupParameters(value: string | undefined): string[] {
  return (value ?? '')
    .split(/[;\n\r]+/)
    .map((item) => item.trim())
    .filter(Boolean);
}

export function isValidStartupParameters(value: string | undefined): boolean {
  return splitStartupParameters(value).every((item) => /^--[a-z0-9-]+(=.*)?$/.test(item));
}

type DeviceField = 'macAddress' | 'scanWhitelist' | 'startupParameters';

/** 第一项填得不对的设置；都没问题返回 null。Firefox 内核不用这几项 */
export function findInvalidDeviceField(device: DeviceSettings, firefox: boolean): DeviceField | null {
  if (firefox) return null;
  if (device.macAddressMode === 'custom' && !isValidMacAddress(device.macAddress)) return 'macAddress';
  if (device.portScanProtection && normalizePortList(device.scanWhitelist) === null) {
    return 'scanWhitelist';
  }
  if (!isValidStartupParameters(device.startupParameters)) return 'startupParameters';
  return null;
}
