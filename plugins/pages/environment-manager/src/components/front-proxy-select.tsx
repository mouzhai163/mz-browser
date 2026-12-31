import { useTranslation } from 'react-i18next';
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import type { FrontProxySelection } from '../../../../services/store/src';
import { isFrontProxyConflict, type EnvironmentProxyCandidate } from '../utils';

const NONE = 'none';

interface FrontProxySelectProps {
  value: FrontProxySelection | null;
  onChange: (value: FrontProxySelection | null) => void;
  /** Clash Verge 里已经应用的节点 */
  localProxies: EnvironmentProxyCandidate[];
  remoteProxies: EnvironmentProxyCandidate[];
  /** 已经选作代理 IP 的，不能同时当前置节点 */
  excludedUuids: ReadonlySet<string>;
}

/** 选前置节点：流量先经过它，再到代理 IP */
export function FrontProxySelect({
  value,
  onChange,
  localProxies,
  remoteProxies,
  excludedUuids,
}: FrontProxySelectProps) {
  const { t } = useTranslation('environment');

  const locals: FrontProxySelection[] = localProxies.map((proxy) => ({
    source: 'local',
    key: proxy.node_name ?? proxy.uuid,
    name: proxy.name,
  }));
  const remotes: FrontProxySelection[] = remoteProxies
    .filter((proxy) => !excludedUuids.has(proxy.uuid))
    .map((proxy) => ({
      source: 'remote',
      key: proxy.uuid,
      name: proxy.name || `${proxy.host}:${proxy.port}`,
    }));
  const idOf = (item: FrontProxySelection) => `${item.source}:${item.key}`;
  const options = [...locals, ...remotes];
  const current = value ? idOf(value) : NONE;
  const missing = value !== null && !options.some((item) => idOf(item) === current);

  return (
    <div className="flex items-center gap-3 rounded-lg border border-border/50 bg-muted/30 px-3 py-2">
      <span className="shrink-0 text-xs font-medium">{t('dialog.proxy.front.label')}</span>
      <Select
        value={current}
        onValueChange={(next) => {
          if (next === NONE) {
            onChange(null);
            return;
          }
          const selected = options.find((item) => idOf(item) === next);
          if (selected) {
            onChange(selected);
          }
        }}
      >
        <SelectTrigger
          size="sm"
          className="h-8 w-[220px] text-xs"
          aria-label={t('dialog.proxy.front.label')}
        >
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={NONE}>{t('dialog.proxy.front.none')}</SelectItem>
          {missing && value ? (
            <SelectItem value={current}>
              {t(
                isFrontProxyConflict(value, excludedUuids)
                  ? 'dialog.proxy.front.conflict'
                  : 'dialog.proxy.front.missing',
                { name: value.name }
              )}
            </SelectItem>
          ) : null}
          {locals.length > 0 ? (
            <SelectGroup>
              <SelectLabel>{t('dialog.proxy.front.localGroup')}</SelectLabel>
              {locals.map((item) => (
                <SelectItem key={idOf(item)} value={idOf(item)}>
                  {item.name}
                </SelectItem>
              ))}
            </SelectGroup>
          ) : null}
          {remotes.length > 0 ? (
            <SelectGroup>
              <SelectLabel>{t('dialog.proxy.front.remoteGroup')}</SelectLabel>
              {remotes.map((item) => (
                <SelectItem key={idOf(item)} value={idOf(item)}>
                  {item.name}
                </SelectItem>
              ))}
            </SelectGroup>
          ) : null}
        </SelectContent>
      </Select>
      <span className="min-w-0 text-[11px] text-muted-foreground">
        {value ? t('dialog.proxy.front.activeHint') : t('dialog.proxy.front.hint')}
      </span>
    </div>
  );
}
