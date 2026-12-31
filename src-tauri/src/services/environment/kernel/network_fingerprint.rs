use crate::infrastructure::{
    proxy::{client::build_proxy_client, detector, types::IpInfo},
    runtime::FingerprintConfig,
};

use super::{
    language::infer_language_from_country_code,
    types::{ProxyConfig, TIMEZONE_DETECTION_TIMEOUT_SECS},
};

/// "ip" 表示按出口 IP 推断。以前的界面选“自定义”时没有输入框，存下的是字符串 "custom"，
/// 也按“基于 IP”处理，不能原样交给内核。
fn is_ip_mode(value: &str) -> bool {
    let value = value.trim();
    value.eq_ignore_ascii_case("ip") || value.eq_ignore_ascii_case("custom")
}

fn automatic(value: &Option<String>) -> bool {
    value.as_deref().is_none_or(|value| value.trim().is_empty() || is_ip_mode(value))
}

fn automatic_geolocation(config: &FingerprintConfig) -> bool {
    config.geolocation.as_deref().is_some_and(is_ip_mode)
}

/// 语言代码：en、en-US、zh-Hans-CN、es-419 这类
fn valid_language(value: &str) -> bool {
    let mut parts = value.split('-');
    let Some(primary) = parts.next() else { return false };
    if !(2..=3).contains(&primary.len()) || !primary.chars().all(|c| c.is_ascii_lowercase()) {
        return false;
    }
    let rest: Vec<&str> = parts.collect();
    let script = |part: &str| {
        part.len() == 4
            && part.chars().next().is_some_and(|c| c.is_ascii_uppercase())
            && part.chars().skip(1).all(|c| c.is_ascii_lowercase())
    };
    let region = |part: &str| {
        (part.len() == 2 && part.chars().all(|c| c.is_ascii_uppercase()))
            || (part.len() == 3 && part.chars().all(|c| c.is_ascii_digit()))
    };
    match rest.as_slice() {
        [] => true,
        [one] => script(one) || region(one),
        [one, two] => script(one) && region(two),
        _ => false,
    }
}

/// IANA 时区名：Europe/Paris、America/Argentina/Buenos_Aires、UTC
fn valid_timezone(value: &str) -> bool {
    value.len() <= 64
        && (value == "UTC" || value.contains('/'))
        && value.split('/').all(|part| !part.is_empty())
        && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+'))
}

fn valid_geolocation(value: &str) -> bool {
    if let Ok(serde_json::Value::Object(object)) = serde_json::from_str::<serde_json::Value>(value) {
        let lat = object.get("latitude").and_then(serde_json::Value::as_f64);
        let lng = object.get("longitude").and_then(serde_json::Value::as_f64);
        return matches!((lat, lng), (Some(lat), Some(lng)) if in_range(lat, lng));
    }
    let Some((lat, lng)) = value.split_once(',') else { return false };
    matches!(
        (lat.trim().parse::<f64>(), lng.trim().parse::<f64>()),
        (Ok(lat), Ok(lng)) if in_range(lat, lng)
    )
}

fn in_range(lat: f64, lng: f64) -> bool {
    lat.is_finite() && lng.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lng)
}

/// 自定义的语言、时区、定位必须是内核能用的值；否则阻止启动，不带着错误的指纹打开页面
fn validate_explicit(config: &FingerprintConfig) -> Result<(), String> {
    fn explicit(value: &Option<String>) -> Option<&str> {
        value.as_deref().map(str::trim).filter(|value| !value.is_empty() && !is_ip_mode(value))
    }
    if let Some(language) = explicit(&config.language).filter(|value| !valid_language(value)) {
        return Err(format!("自定义语言“{language}”不是有效的语言代码（例如 fr-FR），请编辑环境；已阻止启动"));
    }
    if let Some(language) = explicit(&config.interface_language).filter(|value| !valid_language(value)) {
        return Err(format!("自定义界面语言“{language}”不是有效的语言代码（例如 fr-FR），请编辑环境；已阻止启动"));
    }
    if let Some(timezone) = explicit(&config.timezone).filter(|value| !valid_timezone(value)) {
        return Err(format!("自定义时区“{timezone}”无效（例如 Europe/Paris），请编辑环境；已阻止启动"));
    }
    if let Some(geolocation) = explicit(&config.geolocation).filter(|value| !valid_geolocation(value)) {
        return Err(format!("自定义地理位置“{geolocation}”无效，需要“纬度,经度”，请编辑环境；已阻止启动"));
    }
    Ok(())
}

/// 提前做好的出口检测结果（启动时和内核校验同时做）
pub(crate) type ExitProbe = Result<IpInfo, String>;

/// 语言、时区、定位里有没有“基于 IP”的项
fn needs_network_info(config: &FingerprintConfig) -> bool {
    automatic(&config.language)
        || config
            .interface_language
            .as_deref()
            .is_some_and(|value| value.trim().is_empty() || is_ip_mode(value))
        || automatic(&config.timezone)
        || automatic_geolocation(config)
}

/// 这次启动要不要出口检测：有“基于 IP”的项，或 WebRTC 选了“替换”（Firefox 要把出口 IP 写进候选）
pub(crate) fn needs_exit_probe(config: &FingerprintConfig) -> bool {
    needs_network_info(config) || config.webrtc.as_deref() == Some("replace")
}

/// 启动时提前做出口检测，和内核校验/下载同时进行；结果交给 [`resolve_network_fingerprint`]
pub(crate) async fn prefetch_exit(proxy: Option<&ProxyConfig>) -> ExitProbe {
    detect_exit(proxy).await
}

async fn exit_info(proxy: Option<&ProxyConfig>, prefetched: &mut Option<ExitProbe>) -> ExitProbe {
    match prefetched.take() {
        Some(result) => result,
        None => detect_exit(proxy).await,
    }
}

/// 按需解析语言、时区和定位；做了出口检测时返回检测到的出口 IP。
/// `prefetched` 是提前做好的检测结果（有就直接用，用过即清空），没有才现在检测。
pub(super) async fn resolve_network_fingerprint(
    config: &mut FingerprintConfig,
    proxy: Option<&ProxyConfig>,
    prefetched: &mut Option<ExitProbe>,
) -> Result<Option<String>, String> {
    validate_explicit(config)?;
    if !needs_network_info(config) {
        if config.interface_language.is_none() {
            config.interface_language = config.language.clone();
        }
        return Ok(None);
    }

    let info = exit_info(proxy, prefetched).await?;
    apply_network_info(config, &info)?;
    Ok(Some(info.ip.trim().to_string()).filter(|ip| !ip.is_empty()))
}

/// 出口 IP（WebRTC 选“替换”时要写进候选地址）。
pub(super) async fn detect_exit_ip(
    proxy: Option<&ProxyConfig>,
    prefetched: &mut Option<ExitProbe>,
) -> Result<String, String> {
    let info = exit_info(proxy, prefetched).await?;
    Some(info.ip.trim().to_string())
        .filter(|ip| !ip.is_empty())
        .ok_or_else(|| "出口检测缺少 IP，已阻止启动".to_string())
}

pub(crate) async fn detect_exit(proxy: Option<&ProxyConfig>) -> Result<IpInfo, String> {
    // 链式代理：临时开一个转发端口走完整的两跳，检测结果就是网站看到的出口
    if let Some(chained) = proxy.filter(|proxy| proxy.front.is_some()) {
        let forwarder = chained.start_forwarder().await?;
        let local = ProxyConfig {
            host: "127.0.0.1".to_string(),
            port: forwarder.port,
            proxy_type: "socks5".to_string(),
            username: None,
            password: None,
            front: None,
        };
        return detect_single_exit(Some(&local)).await;
    }
    detect_single_exit(proxy).await
}

async fn detect_single_exit(proxy: Option<&ProxyConfig>) -> Result<IpInfo, String> {
    // One GeoIP response supplies all automatic fields. A configured proxy is
    // mandatory for this request; no fallback to another network exit is allowed.
    let detected = if let Some(proxy) = proxy {
        let client = build_proxy_client(
            &proxy.to_infrastructure_proxy_config(),
            Some(TIMEZONE_DETECTION_TIMEOUT_SECS),
        )
        .map_err(|_| "代理检测客户端初始化失败，已阻止启动；未回退直连".to_string())?;
        detector::detect_ip_with_timeout(client, TIMEZONE_DETECTION_TIMEOUT_SECS).await
    } else {
        detector::detect_with_system_proxy(TIMEZONE_DETECTION_TIMEOUT_SECS).await
    };
    if !detected.success {
        return Err(
            "出口地区检测失败，已阻止启动；请检查代理或明确设置语言、时区和定位".to_string(),
        );
    }
    detected.ip_info.ok_or_else(|| "出口地区检测缺少结果，已阻止启动".to_string())
}

fn apply_network_info(config: &mut FingerprintConfig, info: &IpInfo) -> Result<(), String> {
    // Commit only after every requested field has been resolved successfully.
    let mut resolved = config.clone();
    if automatic(&resolved.language) {
        resolved.language = Some(
            infer_language_from_country_code(&info.country_code)
                .ok_or("无法从出口国家推断语言，请明确选择语言；已阻止启动")?,
        );
    }
    if resolved.interface_language.is_none() {
        resolved.interface_language = resolved.language.clone();
    } else if automatic(&resolved.interface_language) {
        resolved.interface_language = Some(
            infer_language_from_country_code(&info.country_code)
                .ok_or("无法从出口国家推断界面语言，请明确选择语言；已阻止启动")?,
        );
    }
    if automatic(&resolved.timezone) {
        let timezone = info.timezone.trim();
        if timezone.is_empty() || timezone.eq_ignore_ascii_case("ip") {
            return Err("出口检测缺少时区，请明确设置时区；已阻止启动".to_string());
        }
        resolved.timezone = Some(timezone.to_string());
    }
    if automatic_geolocation(&resolved) {
        let latitude: f64 =
            info.latitude.trim().parse().map_err(|_| "出口检测缺少有效纬度，已阻止启动")?;
        let longitude: f64 =
            info.longitude.trim().parse().map_err(|_| "出口检测缺少有效经度，已阻止启动")?;
        if !latitude.is_finite()
            || !longitude.is_finite()
            || !(-90.0..=90.0).contains(&latitude)
            || !(-180.0..=180.0).contains(&longitude)
        {
            return Err("出口定位坐标越界，已阻止启动".to_string());
        }
        resolved.geolocation = Some(format!("{latitude},{longitude}"));
    }
    *config = resolved;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> FingerprintConfig {
        serde_json::from_value(serde_json::json!({
            "language": "ip", "interface_language": "ip", "timezone": "ip", "geolocation": "ip"
        }))
        .unwrap()
    }

    fn info(country: &str, timezone: &str) -> IpInfo {
        serde_json::from_value(serde_json::json!({
            "ip": "203.0.113.1", "country_code": country, "timezone": timezone,
            "latitude": "0", "longitude": "0"
        }))
        .unwrap()
    }

    #[test]
    fn automatic_fields_use_the_same_exit_and_accept_zero_coordinates() {
        for (country, timezone, language) in [
            ("US", "America/New_York", "en-US"),
            ("GB", "Europe/London", "en-GB"),
            ("JP", "Asia/Tokyo", "ja-JP"),
            ("FR", "Europe/Paris", "fr-FR"),
        ] {
            let mut config = config();
            apply_network_info(&mut config, &info(country, timezone)).unwrap();
            assert_eq!(config.language.as_deref(), Some(language));
            assert_eq!(config.interface_language.as_deref(), Some(language));
            assert_eq!(config.timezone.as_deref(), Some(timezone));
            assert_eq!(config.geolocation.as_deref(), Some("0,0"));
        }
    }

    #[test]
    fn incomplete_results_do_not_partially_mutate_configuration() {
        let mut config = config();
        assert!(apply_network_info(&mut config, &info("US", "")).is_err());
        assert_eq!(config.language.as_deref(), Some("ip"));
        assert!(apply_network_info(&mut config, &info("unknown", "UTC")).is_err());
        let mut invalid = info("US", "UTC");
        invalid.latitude = "NaN".into();
        assert!(apply_network_info(&mut config, &invalid).is_err());
        invalid.latitude = "91".into();
        assert!(apply_network_info(&mut config, &invalid).is_err());
    }

    #[tokio::test]
    async fn explicit_configuration_does_not_require_a_network_probe() {
        let mut config = config();
        config.language = Some("fr-FR".into());
        config.interface_language = Some("en-GB".into());
        config.timezone = Some("Europe/Paris".into());
        config.geolocation = None;
        resolve_network_fingerprint(&mut config, None, &mut None).await.unwrap();
        assert_eq!(config.interface_language.as_deref(), Some("en-GB"));
    }

    #[tokio::test]
    async fn missing_interface_language_inherits_an_explicit_language_without_network_access() {
        let mut config = config();
        config.language = Some("fr-FR".into());
        config.interface_language = None;
        config.timezone = Some("Europe/Paris".into());
        config.geolocation = None;
        resolve_network_fingerprint(&mut config, None, &mut None).await.unwrap();
        assert_eq!(config.interface_language.as_deref(), Some("fr-FR"));
    }

    #[tokio::test]
    async fn a_prefetched_exit_result_is_used_without_a_new_probe() {
        // 代理指向一个不存在的端口：如果还去检测就会失败
        let proxy = ProxyConfig {
            host: "127.0.0.1".into(),
            port: 9,
            proxy_type: "socks5".into(),
            username: None,
            password: None,
            front: None,
        };
        let mut config = config();
        config.language = Some("ip".into());
        config.timezone = Some("ip".into());
        let mut prefetched = Some(Ok(info("DE", "Europe/Berlin")));
        let ip = resolve_network_fingerprint(&mut config, Some(&proxy), &mut prefetched).await.unwrap();
        assert!(prefetched.is_none(), "the prefetched result is consumed");
        assert_eq!(config.timezone.as_deref(), Some("Europe/Berlin"));
        assert!(ip.is_some());
    }

    #[tokio::test]
    async fn a_failed_prefetch_blocks_the_launch_only_when_network_info_is_needed() {
        let mut needed = config();
        needed.timezone = Some("ip".into());
        let mut failed = Some(Err("代理不可用".to_string()));
        assert!(resolve_network_fingerprint(&mut needed, None, &mut failed).await.is_err());

        let mut explicit = config();
        explicit.language = Some("fr-FR".into());
        explicit.interface_language = Some("fr-FR".into());
        explicit.timezone = Some("Europe/Paris".into());
        explicit.geolocation = None;
        let mut failed = Some(Err("代理不可用".to_string()));
        assert!(resolve_network_fingerprint(&mut explicit, None, &mut failed).await.unwrap().is_none());
    }

    #[test]
    fn legacy_custom_placeholders_are_resolved_from_the_exit() {
        let mut config: FingerprintConfig = serde_json::from_value(serde_json::json!({
            "language": "custom", "interface_language": "custom", "timezone": "custom", "geolocation": "custom"
        }))
        .unwrap();
        assert!(needs_network_info(&config));
        validate_explicit(&config).unwrap();
        apply_network_info(&mut config, &info("FR", "Europe/Paris")).unwrap();
        assert_eq!(config.language.as_deref(), Some("fr-FR"));
        assert_eq!(config.interface_language.as_deref(), Some("fr-FR"));
        assert_eq!(config.timezone.as_deref(), Some("Europe/Paris"));
        assert_eq!(config.geolocation.as_deref(), Some("0,0"));
    }

    #[test]
    fn explicit_values_must_be_usable_by_the_kernel() {
        for language in ["en", "fr-FR", "zh-Hans-CN", "es-419", "fil-PH"] {
            assert!(valid_language(language), "{language}");
        }
        for language in ["english", "fr_FR", "fr-fr", "EN-US", "en-US --no-sandbox", "zh-Hans-CN-x"] {
            assert!(!valid_language(language), "{language}");
        }
        for timezone in ["UTC", "Europe/Paris", "America/Argentina/Buenos_Aires", "Etc/GMT+8"] {
            assert!(valid_timezone(timezone), "{timezone}");
        }
        for timezone in ["Paris", "Europe/", "Europe/Paris x", "../etc"] {
            assert!(!valid_timezone(timezone), "{timezone}");
        }
        assert!(valid_geolocation("48.8566,2.3522"));
        assert!(valid_geolocation(r#"{"latitude":1.5,"longitude":-3}"#));
        assert!(!valid_geolocation("91,0"));
        assert!(!valid_geolocation("48.8"));

        let mut config = config();
        config.timezone = Some("Paris".into());
        assert!(validate_explicit(&config).unwrap_err().contains("时区"));
        config.timezone = Some("Europe/Paris".into());
        config.language = Some("english".into());
        assert!(validate_explicit(&config).unwrap_err().contains("语言"));
    }
}
