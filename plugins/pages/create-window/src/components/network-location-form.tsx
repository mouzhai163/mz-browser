import { useState, useMemo, useEffect } from 'react';
import { useTranslation } from 'react-i18next';
import { X } from 'lucide-react';
import { Label } from '@/components/ui/label';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { cn } from '@/lib/utils';
import type {
  BasicSettings,
  MatchMode,
  GeolocationPrompt,
  AdvancedFingerprintSettings,
  ProxySourceMode,
} from '../types';
import { CreateWindowProxyDrawer } from './create-window-proxy-drawer';
import {
  LANGUAGE_SUGGESTIONS,
  formatGeolocation,
  isValidTimezone,
  normalizeLanguageTag,
  parseGeolocation,
  timezoneSuggestions,
} from '../utils/locale-settings';
// @ts-ignore - Cross-plugin import
import { listProxies, type ProxyItem } from '../../../environment-manager/src/api';
// @ts-ignore - Cross-plugin import
import {
  getLocalMihomoProxyRecords,
  type MihomoLocalProxyRecord,
} from '../../../environment-manager/src/utils';

import type { FrontProxySelection } from '../../../../services/store/src';

interface NetworkLocationFormProps {
  basicSettings: BasicSettings;
  advancedSettings: AdvancedFingerprintSettings;
  proxySourceMode: ProxySourceMode;
  proxyUuids: string[]; // 代理 UUID 列表
  localProxyNodeNames: string[];
  frontProxy: FrontProxySelection | null;
  createCount?: number; // 可选，仅在创建模式下使用，用于限制代理选择数量
  onBasicSettingsChange: (value: BasicSettings) => void;
  onAdvancedSettingsChange: (value: AdvancedFingerprintSettings) => void;
  onProxySelectionChange: (value: {
    mode: ProxySourceMode;
    remoteProxyUuids: string[];
    localProxyNodeNames: string[];
    frontProxy: FrontProxySelection | null;
  }) => void;
}

interface ProxyDisplayItem {
  key: string;
  name: string;
  host: string;
  port: number;
  source: ProxySourceMode;
}

// 分段控制器组件
function SegmentedControl<T extends string>({
  value,
  options,
  onChange,
}: {
  value: T;
  options: { value: T; label: string }[];
  onChange: (value: T) => void;
}) {
  return (
    <div className="inline-flex rounded-full bg-muted p-0.5">
      {options.map((option) => (
        <button
          key={option.value}
          type="button"
          onClick={() => onChange(option.value)}
          className={cn(
            'px-3 py-1 text-xs rounded-full transition-all duration-200',
            value === option.value
              ? 'bg-background text-foreground shadow-sm'
              : 'text-muted-foreground hover:text-foreground'
          )}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}

/** 可以自由输入、带下拉建议的输入框；格式不对时标红 */
function SuggestInput({
  listId,
  suggestions,
  value,
  placeholder,
  invalid,
  onChange,
}: {
  listId: string;
  suggestions: readonly string[];
  value: string;
  placeholder: string;
  invalid: boolean;
  onChange: (value: string) => void;
}) {
  return (
    <>
      <Input
        list={listId}
        value={value}
        placeholder={placeholder}
        aria-invalid={invalid}
        spellCheck={false}
        className="h-8 text-xs font-mono"
        onChange={(event) => onChange(event.target.value)}
      />
      <datalist id={listId}>
        {suggestions.map((item) => (
          <option key={item} value={item} />
        ))}
      </datalist>
    </>
  );
}

export function NetworkLocationForm({
  basicSettings,
  advancedSettings,
  proxySourceMode,
  proxyUuids,
  localProxyNodeNames,
  frontProxy,
  createCount,
  onBasicSettingsChange,
  onAdvancedSettingsChange,
  onProxySelectionChange,
}: NetworkLocationFormProps) {
  const { t } = useTranslation('create-window');
  const [proxyDrawerOpen, setProxyDrawerOpen] = useState(false);
  const [allProxies, setAllProxies] = useState<ProxyItem[]>([]);
  const [localProxies, setLocalProxies] = useState<MihomoLocalProxyRecord[]>([]);
  const timezones = useMemo(() => timezoneSuggestions(), []);

  // 获取选中的代理信息（用于显示）
  const selectedProxies = useMemo<ProxyDisplayItem[]>(() => {
    if (proxySourceMode === 'local') {
      const localProxyMap = new Map(localProxies.map((proxy) => [proxy.node_name, proxy]));
      return localProxyNodeNames.map((nodeName) => {
        const proxy = localProxyMap.get(nodeName);
        return {
          key: nodeName,
          name: proxy?.name || nodeName,
          host: proxy?.listen_host || '127.0.0.1',
          port: proxy?.listen_port || 0,
          source: 'local',
        };
      });
    }

    return allProxies
      .filter((p) => proxyUuids.includes(p.uuid))
      .map((proxy) => ({
        key: proxy.uuid,
        name: proxy.name,
        host: proxy.host,
        port: proxy.port,
        source: 'remote',
      }));
  }, [proxySourceMode, proxyUuids, localProxyNodeNames, allProxies, localProxies]);

  // 加载代理列表（用于匹配）
  useEffect(() => {
    listProxies()
      .then(setAllProxies)
      .catch(() => {
        // 忽略错误
      });
    getLocalMihomoProxyRecords()
      .then(setLocalProxies)
      .catch(() => {
        // 忽略错误
      });
  }, []);

  const matchModeOptions = [
    { value: 'ip' as MatchMode, label: t('basicSettings.matchMode.ip') },
    { value: 'custom' as MatchMode, label: t('basicSettings.matchMode.custom') },
  ];

  const geolocationPromptOptions = [
    { value: 'ask' as GeolocationPrompt, label: t('basicSettings.geolocationPromptOptions.ask') },
    {
      value: 'allow' as GeolocationPrompt,
      label: t('basicSettings.geolocationPromptOptions.allow'),
    },
    {
      value: 'forbid' as GeolocationPrompt,
      label: t('basicSettings.geolocationPromptOptions.forbid'),
    },
  ];

  const webrtcOptions = [
    { value: 'real' as const, label: t('advancedFingerprint.webrtcMode.real') },
    { value: 'replace' as const, label: t('advancedFingerprint.webrtcMode.replace') },
    { value: 'disable' as const, label: t('advancedFingerprint.webrtcMode.disable') },
  ];

  return (
    <div className="space-y-4 p-4 border border-border rounded-lg">
      <h3 className="text-sm font-semibold">{t('sections.networkLocation')}</h3>

      {/* 代理IP */}
      <div className="space-y-2">
        <div className="flex items-center justify-between">
          <Label className="text-xs">{t('windowInfo.proxyIp')}</Label>
          <Button
            variant="outline"
            size="sm"
            className="h-7 text-xs"
            onClick={() => setProxyDrawerOpen(true)}
          >
            {t('windowInfo.proxyIpActions.set') || '设置'}
          </Button>
        </div>
        {selectedProxies.length > 0 ? (
          <div className="space-y-1">
            {proxySourceMode === 'remote' && frontProxy ? (
              <p className="text-[11px] text-muted-foreground">
                {t('windowInfo.frontProxy', { name: frontProxy.name })}
              </p>
            ) : null}
            {selectedProxies.map((proxy) => (
              <div key={proxy.key} className="flex items-center gap-1">
                <div className="flex-1 h-8 px-2 flex items-center text-xs bg-muted rounded overflow-hidden">
                  <span className="truncate">
                    {proxy.source === 'local' ? `${proxy.name} · ` : ''}
                    {proxy.host}:{proxy.port}
                  </span>
                </div>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="h-8 w-8 shrink-0"
                  onClick={() => {
                    if (proxy.source === 'local') {
                      onProxySelectionChange({
                        mode: 'local',
                        remoteProxyUuids: [],
                        localProxyNodeNames: localProxyNodeNames.filter(
                          (nodeName) => nodeName !== proxy.key
                        ),
                        frontProxy: null,
                      });
                      return;
                    }

                    onProxySelectionChange({
                      mode: 'remote',
                      remoteProxyUuids: proxyUuids.filter((uuid) => uuid !== proxy.key),
                      localProxyNodeNames: [],
                      frontProxy: proxyUuids.length > 1 ? frontProxy : null,
                    });
                  }}
                >
                  <X className="h-3.5 w-3.5" />
                </Button>
              </div>
            ))}
          </div>
        ) : (
          <div className="h-8 px-3 flex items-center text-xs text-muted-foreground bg-muted rounded">
            {t('windowInfo.noProxy')}
          </div>
        )}
      </div>

      {/* WebRTC */}
      <div className="flex items-center justify-between gap-4">
        <Label className="text-xs shrink-0">{t('advancedFingerprint.webrtc')}</Label>
        <SegmentedControl
          value={advancedSettings.webrtc}
          options={webrtcOptions}
          onChange={(v) => onAdvancedSettingsChange({ ...advancedSettings, webrtc: v })}
        />
      </div>

      {/* 语言 & 界面语言：选“自定义”时在下面填具体的值 */}
      <div className="grid grid-cols-2 gap-x-12 gap-y-4">
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-4">
            <Label className="text-xs shrink-0">{t('basicSettings.language')}</Label>
            <SegmentedControl
              value={basicSettings.language}
              options={matchModeOptions}
              onChange={(v) => onBasicSettingsChange({ ...basicSettings, language: v })}
            />
          </div>
          {basicSettings.language === 'custom' && (
            <SuggestInput
              listId="mz-language-suggestions"
              suggestions={LANGUAGE_SUGGESTIONS}
              value={basicSettings.customLanguage ?? ''}
              placeholder={t('basicSettings.customPlaceholder.language')}
              invalid={!normalizeLanguageTag(basicSettings.customLanguage)}
              onChange={(v) => onBasicSettingsChange({ ...basicSettings, customLanguage: v })}
            />
          )}
        </div>
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-4">
            <Label className="text-xs shrink-0">{t('basicSettings.interfaceLanguage')}</Label>
            <SegmentedControl
              value={basicSettings.interfaceLanguage}
              options={matchModeOptions}
              onChange={(v) => onBasicSettingsChange({ ...basicSettings, interfaceLanguage: v })}
            />
          </div>
          {basicSettings.interfaceLanguage === 'custom' && (
            <SuggestInput
              listId="mz-interface-language-suggestions"
              suggestions={LANGUAGE_SUGGESTIONS}
              value={basicSettings.customInterfaceLanguage ?? ''}
              placeholder={t('basicSettings.customPlaceholder.language')}
              invalid={!normalizeLanguageTag(basicSettings.customInterfaceLanguage)}
              onChange={(v) =>
                onBasicSettingsChange({ ...basicSettings, customInterfaceLanguage: v })
              }
            />
          )}
        </div>
      </div>

      {/* 时区 & 地理位置 */}
      <div className="grid grid-cols-2 gap-x-12 gap-y-4">
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-4">
            <Label className="text-xs shrink-0">{t('basicSettings.timezone')}</Label>
            <SegmentedControl
              value={basicSettings.timezone}
              options={matchModeOptions}
              onChange={(v) => onBasicSettingsChange({ ...basicSettings, timezone: v })}
            />
          </div>
          {basicSettings.timezone === 'custom' && (
            <SuggestInput
              listId="mz-timezone-suggestions"
              suggestions={timezones}
              value={basicSettings.customTimezone ?? ''}
              placeholder={t('basicSettings.customPlaceholder.timezone')}
              invalid={!isValidTimezone(basicSettings.customTimezone)}
              onChange={(v) => onBasicSettingsChange({ ...basicSettings, customTimezone: v })}
            />
          )}
        </div>
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-4">
            <Label className="text-xs shrink-0">{t('basicSettings.geolocation')}</Label>
            <SegmentedControl
              value={basicSettings.geolocation}
              options={matchModeOptions}
              onChange={(v) => onBasicSettingsChange({ ...basicSettings, geolocation: v })}
            />
          </div>
          {basicSettings.geolocation === 'custom' && (
            <div className="flex items-center gap-1">
              {(['latitude', 'longitude'] as const).map((part, index) => {
                const parts = (basicSettings.customGeolocation ?? '').split(',');
                return (
                  <Input
                    key={part}
                    inputMode="decimal"
                    value={parts[index]?.trim() ?? ''}
                    placeholder={t(`basicSettings.customPlaceholder.${part}`)}
                    aria-invalid={!parseGeolocation(basicSettings.customGeolocation)}
                    className="h-8 text-xs font-mono"
                    onChange={(event) => {
                      const next = [parts[0] ?? '', parts[1] ?? ''];
                      next[index] = event.target.value;
                      onBasicSettingsChange({
                        ...basicSettings,
                        customGeolocation: formatGeolocation(next[0], next[1]),
                      });
                    }}
                  />
                );
              })}
            </div>
          )}
        </div>
      </div>

      {/* 地理位置提示 */}
      <div className="flex items-center justify-between gap-4">
        <Label className="text-xs shrink-0">{t('basicSettings.geolocationPrompt')}</Label>
        <SegmentedControl
          value={basicSettings.geolocationPrompt}
          options={geolocationPromptOptions}
          onChange={(v) => onBasicSettingsChange({ ...basicSettings, geolocationPrompt: v })}
        />
      </div>

      {/* 代理设置抽屉 */}
      <CreateWindowProxyDrawer
        open={proxyDrawerOpen}
        selectedProxyMode={proxySourceMode}
        selectedProxyUuids={proxyUuids}
        selectedLocalProxyNodeNames={localProxyNodeNames}
        selectedFrontProxy={frontProxy}
        maxCount={createCount} // 传递最大数量限制
        onOpenChange={setProxyDrawerOpen}
        onConfirm={({
          mode,
          remoteProxyUuids,
          localProxyNodeNames: nextLocalProxyNodeNames,
          frontProxy: nextFrontProxy,
        }) => {
          onProxySelectionChange({
            mode,
            remoteProxyUuids,
            localProxyNodeNames: nextLocalProxyNodeNames,
            frontProxy: nextFrontProxy,
          });
        }}
      />
    </div>
  );
}
