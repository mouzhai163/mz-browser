//! 环境里用户填的浏览器启动参数和“硬件加速”开关，转成 Chromium 命令行参数。
//!
//! 启动参数可以随便填，但会破坏隔离或绕开软件管理的开关一律拒绝：代理、配置目录、调试端口、
//! 沙箱、扩展、语言和 UA、证书、日志，以及能让浏览器执行任意程序的 *-cmd-prefix / *-launcher。

use crate::infrastructure::eventbus::FingerprintConfig;

/// 软件自己设置、或者会破坏指纹和隔离的开关
const BLOCKED: &[&str] = &[
    "user-data-dir",
    "lang",
    "user-agent",
    "load-extension",
    "disable-extensions-except",
    "disable-web-security",
    "enable-automation",
    "headless",
    "host-resolver-rules",
    "host-rules",
    "enable-logging",
    "log-file",
    "log-level",
    "v",
    "vmodule",
    "single-process",
    "no-zygote",
    "in-process-gpu",
    "disable-site-isolation-trials",
    "allow-running-insecure-content",
    "window-size",
    "window-position",
    "browser-subprocess-path",
    "force-webrtc-ip-handling-policy",
    "webrtc-ip-handling-policy",
];

/// 名字里含这些的开关也拒绝
const BLOCKED_PARTS: &[&str] =
    &["proxy", "sandbox", "remote-debugging", "remote-allow-origins", "certificate", "cmd-prefix", "launcher"];

/// 把一项启动参数检查后原样返回（`--name` 或 `--name=value`）
fn parse_parameter(item: &str) -> Result<String, String> {
    let Some(body) = item.strip_prefix("--") else {
        return Err(format!("启动参数“{item}”要以 -- 开头，例如 --mute-audio"));
    };
    let name = body.split('=').next().unwrap_or_default();
    let valid_name = !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !valid_name {
        return Err(format!("启动参数“{item}”的名字只能用小写字母、数字和 -"));
    }
    if item.chars().any(char::is_control) {
        return Err(format!("启动参数“{name}”里有控制字符"));
    }
    if name.starts_with("mz-")
        || BLOCKED.contains(&name)
        || BLOCKED_PARTS.iter().any(|part| name.contains(part))
    {
        return Err(format!("启动参数 --{name} 由软件管理或会破坏环境隔离，不能自己设置"));
    }
    Ok(item.to_string())
}

/// 环境配置里的启动参数（英文分号或换行隔开）和硬件加速开关对应的命令行参数
pub(super) fn user_browser_args(config: Option<&FingerprintConfig>) -> Result<Vec<String>, String> {
    let Some(config) = config else { return Ok(Vec::new()) };
    let mut args = Vec::new();
    if config.hardware_acceleration == Some(false) {
        args.push("--disable-gpu".to_string());
    }
    for item in config
        .startup_parameters
        .as_deref()
        .unwrap_or_default()
        .split([';', '\n', '\r'])
        .map(str::trim)
        .filter(|item| !item.is_empty())
    {
        let arg = parse_parameter(item)?;
        if !args.contains(&arg) {
            args.push(arg);
        }
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(hardware_acceleration: Option<bool>, startup_parameters: &str) -> FingerprintConfig {
        serde_json::from_value(serde_json::json!({
            "hardware_acceleration": hardware_acceleration,
            "startup_parameters": startup_parameters,
        }))
        .unwrap()
    }

    #[test]
    fn hardware_acceleration_off_disables_the_gpu() {
        assert_eq!(user_browser_args(Some(&config(Some(false), ""))).unwrap(), ["--disable-gpu"]);
        assert!(user_browser_args(Some(&config(Some(true), ""))).unwrap().is_empty());
        assert!(user_browser_args(Some(&config(None, ""))).unwrap().is_empty());
        assert!(user_browser_args(None).unwrap().is_empty());
    }

    #[test]
    fn parameters_are_split_on_semicolons_and_lines() {
        let args = user_browser_args(Some(&config(
            None,
            " --mute-audio ; --force-dark-mode\n--disable-features=Translate,AutofillServerCommunication;;--mute-audio",
        )))
        .unwrap();
        assert_eq!(
            args,
            ["--mute-audio", "--force-dark-mode", "--disable-features=Translate,AutofillServerCommunication"]
        );
    }

    #[test]
    fn switches_that_break_isolation_are_refused() {
        for item in [
            "--proxy-server=socks5://1.2.3.4:1080",
            "--no-proxy-server",
            "--no-sandbox",
            "--disable-gpu-sandbox",
            "--remote-debugging-port=9222",
            "--remote-debugging-pipe",
            "--user-data-dir=C:\\other",
            "--renderer-cmd-prefix=calc.exe",
            "--gpu-launcher=calc.exe",
            "--ignore-certificate-errors",
            "--mz-env-id=x",
            "--lang=de",
            "--user-agent=x",
            "--load-extension=C:\\x",
            "--enable-automation",
        ] {
            assert!(user_browser_args(Some(&config(None, item))).is_err(), "{item}");
        }
    }

    #[test]
    fn malformed_parameters_are_refused() {
        for item in ["mute-audio", "-mute-audio", "--Mute-Audio", "--", "--mute audio"] {
            assert!(user_browser_args(Some(&config(None, item))).is_err(), "{item}");
        }
    }
}
