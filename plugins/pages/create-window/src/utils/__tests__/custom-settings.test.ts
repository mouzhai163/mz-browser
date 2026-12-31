import { describe, expect, it } from 'vitest';
import {
  findInvalidLocaleField,
  isValidTimezone,
  normalizeLanguageTag,
  parseGeolocation,
  readLocaleSettings,
  toStoredLocaleSettings,
} from '../locale-settings';
import {
  findInvalidDeviceField,
  isValidMacAddress,
  isValidStartupParameters,
  normalizePortList,
} from '../device-settings';
import { getDefaultWindowConfig } from '../default-config';
import type { BasicSettings } from '../../types';

const basic = (patch: Partial<BasicSettings>): BasicSettings => ({
  ...getDefaultWindowConfig().basicSettings,
  ...patch,
});

describe('custom language, time zone and location', () => {
  it('normalizes language tags and rejects free text', () => {
    expect(normalizeLanguageTag('fr-fr')).toBe('fr-FR');
    expect(normalizeLanguageTag(' en-US ')).toBe('en-US');
    expect(normalizeLanguageTag('zh-Hans-CN')).toBe('zh-Hans-CN');
    expect(normalizeLanguageTag('english')).toBeNull();
    expect(normalizeLanguageTag('custom')).toBeNull();
    expect(normalizeLanguageTag('')).toBeNull();
  });

  it('accepts only real IANA time zones', () => {
    expect(isValidTimezone('Europe/Paris')).toBe(true);
    expect(isValidTimezone('UTC')).toBe(true);
    expect(isValidTimezone('Mars/Olympus')).toBe(false);
    expect(isValidTimezone('custom')).toBe(false);
  });

  it('parses latitude and longitude within range', () => {
    expect(parseGeolocation('48.85,2.35')).toEqual({ latitude: 48.85, longitude: 2.35 });
    expect(parseGeolocation('91,0')).toBeNull();
    expect(parseGeolocation('48.85,')).toBeNull();
    expect(parseGeolocation('')).toBeNull();
  });

  it('stores the value itself instead of the word custom', () => {
    const settings = basic({
      language: 'custom',
      customLanguage: 'fr-fr',
      interfaceLanguage: 'ip',
      timezone: 'custom',
      customTimezone: 'Europe/Paris',
      geolocation: 'custom',
      customGeolocation: ' 48.85 , 2.35 ',
    });
    expect(findInvalidLocaleField(settings)).toBeNull();
    expect(toStoredLocaleSettings(settings)).toEqual({
      language: 'fr-FR',
      interfaceLanguage: 'ip',
      timezone: 'Europe/Paris',
      geolocation: '48.85,2.35',
    });
  });

  it('refuses custom without a valid value', () => {
    expect(findInvalidLocaleField(basic({ language: 'custom', customLanguage: '' }))).toBe('language');
    expect(findInvalidLocaleField(basic({ timezone: 'custom', customTimezone: 'Paris' }))).toBe('timezone');
    expect(findInvalidLocaleField(basic({ geolocation: 'custom', customGeolocation: '1' }))).toBe(
      'geolocation'
    );
    expect(() => toStoredLocaleSettings(basic({ language: 'custom' }))).toThrow();
  });

  it('reads stored values back, treating the old literal custom as IP', () => {
    expect(
      readLocaleSettings({
        language: 'fr-FR',
        interfaceLanguage: 'custom',
        timezone: 'ip',
        geolocation: { latitude: 1, longitude: 2 },
      })
    ).toMatchObject({
      language: 'custom',
      customLanguage: 'fr-FR',
      interfaceLanguage: 'ip',
      timezone: 'ip',
      geolocation: 'custom',
      customGeolocation: '1,2',
    });
  });
});

describe('device settings typed by hand', () => {
  it('checks MAC addresses in the format the kernel parses', () => {
    expect(isValidMacAddress('AA-BB-CC-DD-EE-FF')).toBe(true);
    expect(isValidMacAddress('aa:bb:cc:dd:ee:ff')).toBe(true);
    expect(isValidMacAddress('AABBCCDDEEFF')).toBe(false);
  });

  it('normalizes the port whitelist the kernel splits on commas', () => {
    expect(normalizePortList('3306, 6379，3306\n80')).toBe('3306,6379,80');
    expect(normalizePortList('')).toBe('');
    expect(normalizePortList('70000')).toBeNull();
    expect(normalizePortList('abc')).toBeNull();
  });

  it('checks startup parameter syntax', () => {
    expect(isValidStartupParameters('--mute-audio; --force-dark-mode\n--disable-features=Translate')).toBe(
      true
    );
    expect(isValidStartupParameters('mute-audio')).toBe(false);
    expect(isValidStartupParameters('')).toBe(true);
  });

  it('skips Chromium-only fields for Firefox', () => {
    const device = { ...getDefaultWindowConfig().deviceSettings, macAddressMode: 'custom' as const, macAddress: 'x' };
    expect(findInvalidDeviceField(device, false)).toBe('macAddress');
    expect(findInvalidDeviceField(device, true)).toBeNull();
  });
});
