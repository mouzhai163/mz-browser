//! Chromium 环境的链式代理：浏览器只连本机的转发端口，由 [`Forwarder`] 先连前置节点、再连代理 IP。
//!
//! 每个环境一个转发端口，浏览器退出时关掉。Firefox 环境自带转发器，不走这里（见 gecko）。

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::Mutex;

use super::socks_forward::{Forwarder, Upstream};
use super::types::BrowserProxyConfigPayload;

/// 一次启动。浏览器退出时按编号清理，不会误关同一个环境重新启动后的端口
#[derive(Default)]
struct Session {
    id: u64,
    forwarder: Option<Forwarder>,
}

fn registry() -> &'static Mutex<HashMap<String, Session>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Session>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 环境开始启动：关掉上一次留下的端口，返回这次启动的编号
pub async fn begin(env_id: &str) -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    registry().lock().await.insert(env_id.to_string(), Session { id, forwarder: None });
    id
}

/// 这次启动的浏览器已经退出（或没启动起来）
pub async fn end(env_id: &str, session: u64) {
    let mut sessions = registry().lock().await;
    if sessions.get(env_id).is_some_and(|current| current.id == session) {
        sessions.remove(env_id);
    }
}

/// 运行中切换成不走链式的代理后，关掉转发端口
pub async fn close_port(env_id: &str) {
    if let Some(session) = registry().lock().await.get_mut(env_id) {
        session.forwarder = None;
    }
}

/// 把链式代理换成浏览器能直接用的本机代理；不是链式的原样返回。
/// 已经有转发端口的环境沿用原端口，只换上游。
pub async fn for_browser(
    env_id: &str,
    proxy: Option<BrowserProxyConfigPayload>,
) -> Result<Option<BrowserProxyConfigPayload>, String> {
    let Some(proxy) = proxy else { return Ok(None) };
    if proxy.front.is_none() {
        return Ok(Some(proxy));
    }
    let upstream = Upstream::from_proxy(Some(&proxy))?;
    let mut sessions = registry().lock().await;
    let session = sessions.entry(env_id.to_string()).or_default();
    let port = match &session.forwarder {
        Some(forwarder) => {
            forwarder.set_upstream(upstream).await;
            forwarder.port
        }
        None => {
            let forwarder = Forwarder::start(upstream).await?;
            let port = forwarder.port;
            session.forwarder = Some(forwarder);
            port
        }
    };
    Ok(Some(BrowserProxyConfigPayload {
        mode: proxy.mode,
        server: format!("socks5://127.0.0.1:{port}"),
        bypass_list: proxy.bypass_list,
        auth: None,
        front: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(server: &str) -> BrowserProxyConfigPayload {
        BrowserProxyConfigPayload {
            mode: "fixed_servers".into(),
            server: server.into(),
            bypass_list: None,
            auth: None,
            front: None,
        }
    }

    async fn port(env_id: &str) -> Option<u16> {
        let sessions = registry().lock().await;
        sessions.get(env_id)?.forwarder.as_ref().map(|forwarder| forwarder.port)
    }

    #[tokio::test]
    async fn the_browser_only_sees_a_local_port_and_it_survives_a_switch() {
        let first_session = begin("env-chain").await;
        assert!(for_browser("env-chain", None).await.unwrap().is_none());
        let plain = for_browser("env-chain", Some(payload("http://1.2.3.4:80"))).await.unwrap().unwrap();
        assert_eq!(plain.server, "http://1.2.3.4:80");
        assert!(port("env-chain").await.is_none());

        let mut chained = payload("socks5://1.2.3.4:1080");
        chained.auth = Some(HashMap::from([(
            "socks5://1.2.3.4:1080".to_string(),
            super::super::types::BrowserProxyAuthPayload { username: "u".into(), password: "p".into() },
        )]));
        chained.front = Some(Box::new(payload("http://127.0.0.1:17601")));
        let local = for_browser("env-chain", Some(chained.clone())).await.unwrap().unwrap();
        let first = port("env-chain").await.unwrap();
        assert_eq!(local.server, format!("socks5://127.0.0.1:{first}"));
        let sent = serde_json::to_string(&local).unwrap();
        assert!(!sent.contains("1.2.3.4") && !sent.contains("front") && !sent.contains("auth"));

        chained.server = "http://5.6.7.8:80".into();
        for_browser("env-chain", Some(chained.clone())).await.unwrap();
        assert_eq!(port("env-chain").await, Some(first));

        // 重新启动后，上一次的浏览器才报告退出：不能关掉新的端口
        let second_session = begin("env-chain").await;
        for_browser("env-chain", Some(chained)).await.unwrap();
        end("env-chain", first_session).await;
        assert!(port("env-chain").await.is_some());
        close_port("env-chain").await;
        assert!(port("env-chain").await.is_none());
        end("env-chain", second_session).await;
        assert!(!registry().lock().await.contains_key("env-chain"));
    }
}
