/**
 * 语言、界面语言、时区、地理位置的“基于 IP / 自定义”设置。
 *
 * 存储格式（后端和内核读的就是这个）：'ip' 表示启动时按出口 IP 推断；其他值就是具体的值，
 * 例如 'fr-FR'、'Europe/Paris'、'48.8566,2.3522'。界面上拆成模式 + 自定义值两部分。
 * 以前的版本选“自定义”时会把字符串 'custom' 原样存下来，读取时按“基于 IP”处理。
 */
import type { BasicSettings, MatchMode } from '../types';

/** 常用语言。输入框可以输入列表以外的语言代码，只要格式正确 */
export const LANGUAGE_SUGGESTIONS = [
  'en-US', 'en-GB', 'en-CA', 'en-AU', 'en-IN', 'en-SG', 'en-NZ', 'en-IE', 'en-ZA', 'en-PH',
  'zh-CN', 'zh-TW', 'zh-HK', 'ja-JP', 'ko-KR', 'vi-VN', 'th-TH', 'id-ID', 'ms-MY', 'fil-PH',
  'hi-IN', 'bn-BD', 'ur-PK', 'fa-IR', 'ar-SA', 'ar-AE', 'ar-EG', 'he-IL', 'tr-TR',
  'fr-FR', 'fr-CA', 'fr-BE', 'fr-CH', 'de-DE', 'de-AT', 'de-CH', 'it-IT', 'es-ES', 'es-MX',
  'es-AR', 'es-CO', 'es-CL', 'es-PE', 'es-US', 'pt-BR', 'pt-PT', 'nl-NL', 'nl-BE', 'pl-PL',
  'cs-CZ', 'sk-SK', 'hu-HU', 'ro-RO', 'bg-BG', 'el-GR', 'sv-SE', 'nb-NO', 'da-DK', 'fi-FI',
  'uk-UA', 'ru-RU', 'kk-KZ', 'hr-HR', 'sr-RS', 'sl-SI', 'lt-LT', 'lv-LV', 'et-EE',
] as const;

/** 浏览器知道的全部 IANA 时区 */
export function timezoneSuggestions(): string[] {
  try {
    const values = (Intl as unknown as { supportedValuesOf?: (key: string) => string[] })
      .supportedValuesOf?.('timeZone');
    if (values && values.length > 0) return values;
  } catch {
    // 旧运行时没有 supportedValuesOf
  }
  return ['UTC'];
}

const LANGUAGE_TAG = /^[a-z]{2,3}(-[A-Z][a-z]{3})?(-([A-Z]{2}|\d{3}))?$/;

/** 规范化语言代码（en-us → en-US）；格式不对返回 null */
export function normalizeLanguageTag(value: string | undefined): string | null {
  const raw = (value ?? '').trim();
  if (!raw || raw.length > 16) return null;
  try {
    const [canonical] = Intl.getCanonicalLocales(raw);
    return canonical && LANGUAGE_TAG.test(canonical) ? canonical : null;
  } catch {
    return null;
  }
}

/** 时区必须是浏览器认识的 IANA 名称，例如 Europe/Paris、UTC */
export function isValidTimezone(value: string | undefined): boolean {
  const raw = (value ?? '').trim();
  if (!raw || raw.length > 64 || !/^[A-Za-z0-9/_+-]+$/.test(raw)) return false;
  if (raw !== 'UTC' && !raw.includes('/')) return false;
  try {
    new Intl.DateTimeFormat('en-US', { timeZone: raw });
    return true;
  } catch {
    return false;
  }
}

export interface Coordinates {
  latitude: number;
  longitude: number;
}

/** 解析 "纬度,经度"；越界或格式不对返回 null */
export function parseGeolocation(value: string | undefined): Coordinates | null {
  const parts = (value ?? '').split(',');
  if (parts.length !== 2 || parts.some((part) => part.trim() === '')) return null;
  const [latitude, longitude] = parts.map((part) => Number(part.trim()));
  if (!Number.isFinite(latitude) || !Number.isFinite(longitude)) return null;
  if (latitude < -90 || latitude > 90 || longitude < -180 || longitude > 180) return null;
  return { latitude, longitude };
}

export function formatGeolocation(latitude: string, longitude: string): string {
  return `${latitude.trim()},${longitude.trim()}`;
}

/** 把存储的值拆成模式 + 自定义值 */
export function readMatchSetting(stored: unknown): { mode: MatchMode; value?: string } {
  if (stored && typeof stored === 'object') {
    // 很早的版本把定位存成 {latitude, longitude}
    const { latitude, longitude } = stored as { latitude?: unknown; longitude?: unknown };
    if (typeof latitude === 'number' && typeof longitude === 'number') {
      return { mode: 'custom', value: `${latitude},${longitude}` };
    }
    return { mode: 'ip' };
  }
  const text = typeof stored === 'string' ? stored.trim() : '';
  if (!text || text.toLowerCase() === 'ip' || text.toLowerCase() === 'custom') {
    return { mode: 'ip' };
  }
  return { mode: 'custom', value: text };
}

type LocaleField = 'language' | 'interfaceLanguage' | 'timezone' | 'geolocation';

/** 从存储的 basic_settings 读出四项设置 */
export function readLocaleSettings(
  basic: Record<string, unknown>
): Pick<
  BasicSettings,
  | 'language'
  | 'interfaceLanguage'
  | 'timezone'
  | 'geolocation'
  | 'customLanguage'
  | 'customInterfaceLanguage'
  | 'customTimezone'
  | 'customGeolocation'
> {
  const language = readMatchSetting(basic.language);
  const interfaceLanguage = readMatchSetting(basic.interfaceLanguage);
  const timezone = readMatchSetting(basic.timezone);
  const geolocation = readMatchSetting(basic.geolocation);
  return {
    language: language.mode,
    customLanguage: language.value,
    interfaceLanguage: interfaceLanguage.mode,
    customInterfaceLanguage: interfaceLanguage.value,
    timezone: timezone.mode,
    customTimezone: timezone.value,
    geolocation: geolocation.mode,
    customGeolocation: geolocation.value,
  };
}

/** 选了“自定义”但值不对的第一项；都没问题返回 null */
export function findInvalidLocaleField(basic: BasicSettings): LocaleField | null {
  if (basic.language === 'custom' && !normalizeLanguageTag(basic.customLanguage)) return 'language';
  if (basic.interfaceLanguage === 'custom' && !normalizeLanguageTag(basic.customInterfaceLanguage)) {
    return 'interfaceLanguage';
  }
  if (basic.timezone === 'custom' && !isValidTimezone(basic.customTimezone)) return 'timezone';
  if (basic.geolocation === 'custom' && !parseGeolocation(basic.customGeolocation)) return 'geolocation';
  return null;
}

/** 转成存储格式。调用前应先用 findInvalidLocaleField 检查，这里遇到无效值直接报错 */
export function toStoredLocaleSettings(basic: BasicSettings): Record<LocaleField, string> {
  const invalid = findInvalidLocaleField(basic);
  if (invalid) {
    throw new Error(`自定义的${LOCALE_FIELD_NAMES[invalid]}无效`);
  }
  const coordinates = basic.geolocation === 'custom' ? parseGeolocation(basic.customGeolocation) : null;
  return {
    language: basic.language === 'custom' ? normalizeLanguageTag(basic.customLanguage)! : 'ip',
    interfaceLanguage:
      basic.interfaceLanguage === 'custom'
        ? normalizeLanguageTag(basic.customInterfaceLanguage)!
        : 'ip',
    timezone: basic.timezone === 'custom' ? basic.customTimezone!.trim() : 'ip',
    geolocation: coordinates ? `${coordinates.latitude},${coordinates.longitude}` : 'ip',
  };
}

const LOCALE_FIELD_NAMES: Record<LocaleField, string> = {
  language: '语言',
  interfaceLanguage: '界面语言',
  timezone: '时区',
  geolocation: '地理位置',
};
