use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::{
    infrastructure::{mihomo::MihomoLocalProxy, proxy::types::ProxyPassword},
    services::environment::ProxyConfig,
};

use super::types::EnvironmentProxyLike;

#[derive(Deserialize)]
struct LocalBinding {
    env_uuid: String,
    node_name: String,
}

/// 前置节点的来源
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FrontSource {
    /// Clash Verge 的节点，`key` 是节点名
    Local,
    /// 代理列表里的代理，`key` 是它的 UUID
    Remote,
}

/// 用户给环境选的前置节点
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontSelection {
    pub source: FrontSource,
    pub key: String,
}

#[derive(Deserialize)]
struct FrontBinding {
    env_uuid: String,
    #[serde(flatten)]
    selection: FrontSelection,
}

/// 浏览器流量离开本机后的第一站，启动前和运行中都要确认它能连
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstHop {
    pub source: FrontSource,
    pub name: String,
    pub host: String,
    pub port: u16,
    /// 后面还有环境自己的代理 IP
    pub chained: bool,
}

/// 环境实际要用的代理
#[derive(Debug, Clone)]
pub struct ResolvedProxy {
    pub config: ProxyConfig,
    /// 只有用到本地节点或前置节点时才有
    pub first_hop: Option<FirstHop>,
}

/// 只取这个环境自己的那条记录：别的记录坏了不影响它，它自己的坏了必须报错
fn own_entry<T: DeserializeOwned>(
    env_uuid: &str,
    bindings: Option<Value>,
    damaged: &str,
) -> Result<Option<T>, String> {
    let entry = match bindings {
        Some(Value::Object(mut entries)) => entries.remove(env_uuid),
        Some(_) => return Err(damaged.to_string()),
        None => None,
    };
    entry.map(|entry| serde_json::from_value(entry).map_err(|_| damaged.to_string())).transpose()
}

/// 0.0.3 之前创建环境时，本地代理绑定错存在 "undefined" 这个键下，环境自己没有记录
const LOST_BINDING_KEY: &str = "undefined";

#[derive(Debug, Deserialize)]
pub(super) struct LostBinding {
    pub node_name: String,
    /// 绑定是在环境创建完之后马上写的
    updated_at: DateTime<Utc>,
    /// 用户已经重新确认过不用本地代理的环境（前端清除绑定时写入）
    #[serde(default)]
    dismissed: Vec<String>,
}

pub(super) fn lost_binding(bindings: Option<&Value>) -> Option<LostBinding> {
    serde_json::from_value(bindings?.get(LOST_BINDING_KEY)?.clone()).ok()
}

impl LostBinding {
    /// 这个环境是不是丢了绑定的那一批。丢了就不能直连，否则会暴露真实 IP
    pub(super) fn may_belong_to(&self, env_uuid: &str, created_at: DateTime<Utc>) -> bool {
        let delay = self.updated_at - created_at;
        !self.dismissed.iter().any(|id| id == env_uuid)
            && delay >= Duration::seconds(-5)
            && delay <= Duration::minutes(2)
    }
}

/// 环境绑定的本地节点名（没有绑定返回 None，数据坏了报错，不能当成没绑定）
pub(super) fn local_binding(env_uuid: &str, bindings: Option<Value>) -> Result<Option<String>, String> {
    let damaged = "本地代理绑定数据损坏，已阻止启动；请重新选择代理";
    let Some(binding) = own_entry::<LocalBinding>(env_uuid, bindings, damaged)? else {
        return Ok(None);
    };
    if binding.env_uuid != env_uuid || binding.node_name.trim().is_empty() {
        return Err("本地代理绑定无效，已阻止启动".to_string());
    }
    Ok(Some(binding.node_name))
}

/// 环境选的前置节点（没有选返回 None，数据坏了报错）
pub(super) fn front_binding(env_uuid: &str, bindings: Option<Value>) -> Result<Option<FrontSelection>, String> {
    let damaged = "前置节点数据损坏，已阻止启动；请重新选择代理";
    let Some(binding) = own_entry::<FrontBinding>(env_uuid, bindings, damaged)? else {
        return Ok(None);
    };
    if binding.env_uuid != env_uuid || binding.selection.key.trim().is_empty() {
        return Err("前置节点数据无效，已阻止启动；请重新选择代理".to_string());
    }
    Ok(Some(binding.selection))
}

/// 本地节点对应的本机端口
pub(super) fn local_node(node_name: &str, local_proxies: Option<Value>) -> Result<ResolvedProxy, String> {
    let proxies: Vec<MihomoLocalProxy> =
        serde_json::from_value(local_proxies.ok_or("本地代理列表不存在，已阻止启动")?)
            .map_err(|_| "本地代理列表损坏，已阻止启动".to_string())?;
    let mut matching = proxies.iter().filter(|proxy| proxy.node_name == node_name);
    let proxy = matching
        .next()
        .ok_or_else(|| format!("本地节点“{node_name}”已不存在，已阻止启动；请重新选择节点"))?;
    if matching.next().is_some() {
        return Err("本地代理节点名称重复，已阻止启动；请重新绑定".to_string());
    }
    let config =
        validated_proxy(&proxy.listen_host, proxy.listen_port, &proxy.proxy_scheme, None, None)?;
    Ok(ResolvedProxy {
        first_hop: Some(FirstHop {
            source: FrontSource::Local,
            name: node_name.to_string(),
            host: config.host.clone(),
            port: config.port,
            chained: false,
        }),
        config,
    })
}

/// 环境自己的代理 IP
pub(super) fn remote_proxy(proxy: EnvironmentProxyLike) -> Result<ProxyConfig, String> {
    validated_proxy(
        proxy.host.as_deref().ok_or("代理地址缺失，已阻止启动")?,
        proxy.port.ok_or("代理端口缺失，已阻止启动")?,
        proxy.proxy_type.as_deref().unwrap_or("http"),
        proxy.username,
        proxy.password.map(ProxyPassword::plain),
    )
}

/// 代理列表里的代理当前置节点
pub(super) fn remote_front(name: String, proxy: EnvironmentProxyLike) -> Result<ResolvedProxy, String> {
    let config = remote_proxy(proxy).map_err(|error| format!("前置节点“{name}”：{error}"))?;
    Ok(ResolvedProxy {
        first_hop: Some(FirstHop {
            source: FrontSource::Remote,
            name,
            host: config.host.clone(),
            port: config.port,
            chained: false,
        }),
        config,
    })
}

/// 把前置节点接到代理 IP 前面。选了前置节点却没有代理 IP 时阻止启动，不能只剩一跳
pub(super) fn chain(front: ResolvedProxy, exit: Option<ProxyConfig>) -> Result<ResolvedProxy, String> {
    let exit = exit.ok_or("环境选了前置节点，但没有可用的代理 IP，已阻止启动；请重新选择代理")?;
    if exit.host.eq_ignore_ascii_case(&front.config.host) && exit.port == front.config.port {
        return Err("前置节点和代理 IP 是同一个，已阻止启动；请换一个前置节点".to_string());
    }
    Ok(ResolvedProxy {
        config: ProxyConfig { front: Some(Box::new(front.config)), ..exit },
        first_hop: front.first_hop.map(|hop| FirstHop { chained: true, ..hop }),
    })
}

fn validated_proxy(
    host: &str,
    port: u16,
    scheme: &str,
    username: Option<String>,
    password: Option<ProxyPassword>,
) -> Result<ProxyConfig, String> {
    let host = host.trim();
    let scheme = scheme.trim().to_ascii_lowercase();
    if host.is_empty() || port == 0 || !matches!(scheme.as_str(), "http" | "https" | "socks5") {
        return Err("代理地址、端口或协议无效，已阻止启动".to_string());
    }
    Ok(ProxyConfig {
        host: host.to_string(),
        port,
        proxy_type: scheme,
        username,
        password,
        front: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 和 `resolve_environment_proxy` 同样的顺序，只是数据直接给
    fn resolve_proxy_config(
        env_uuid: &str,
        bindings: Option<Value>,
        local_proxies: Option<Value>,
        remote: Option<EnvironmentProxyLike>,
    ) -> Result<Option<ProxyConfig>, String> {
        if let Some(node) = local_binding(env_uuid, bindings)? {
            return local_node(&node, local_proxies).map(|resolved| Some(resolved.config));
        }
        remote.map(remote_proxy).transpose()
    }

    fn binding() -> Value {
        json!({"env-1": {"env_uuid": "env-1", "node_name": "test-node"}})
    }

    fn remote(host: Option<&str>, port: Option<u16>) -> EnvironmentProxyLike {
        EnvironmentProxyLike {
            host: host.map(str::to_string),
            port,
            proxy_type: Some("http".into()),
            username: None,
            password: None,
        }
    }

    fn local_proxy() -> Value {
        json!({
            "id": "proxy-1", "controller": "http://127.0.0.1:9090", "name": "Test",
            "node_name": "test-node", "listener_name": "test-listener",
            "listen_host": "127.0.0.1", "listen_port": 18080, "listener_type": "mixed",
            "proxy_scheme": "http", "status": "ready", "created_at": "", "updated_at": ""
        })
    }

    #[test]
    fn only_explicitly_unbound_environments_can_use_direct_mode() {
        assert!(resolve_proxy_config("env-1", None, None, None).unwrap().is_none());
        assert!(resolve_proxy_config("env-1", Some(binding()), None, None).is_err());
        assert!(resolve_proxy_config("env-1", Some(binding()), Some(json!([])), None).is_err());
    }

    #[test]
    fn missing_local_node_does_not_fall_back_to_a_remote_proxy() {
        assert!(
            resolve_proxy_config(
                "env-1",
                Some(binding()),
                Some(json!([])),
                Some(remote(Some("proxy.test"), Some(8080)))
            )
            .is_err()
        );
    }

    #[test]
    fn corrupted_bindings_and_incomplete_remote_proxies_fail_closed() {
        assert!(resolve_proxy_config("env-1", Some(json!("invalid")), None, None).is_err());
        for proxy in [
            remote(None, Some(8080)),
            remote(Some(""), Some(8080)),
            remote(Some("proxy.test"), None),
            remote(Some("proxy.test"), Some(0)),
        ] {
            assert!(resolve_proxy_config("env-1", None, None, Some(proxy)).is_err());
        }
    }

    #[test]
    fn valid_remote_proxy_preserves_configuration() {
        let proxy = resolve_proxy_config(
            "env-1",
            None,
            None,
            Some(remote(Some(" proxy.test "), Some(8080))),
        )
        .unwrap()
        .unwrap();
        assert_eq!(proxy.host, "proxy.test");
        assert_eq!(proxy.port, 8080);
        assert_eq!(proxy.proxy_type, "http");
    }

    #[test]
    fn invalid_schemes_are_not_coerced_to_http() {
        assert!(validated_proxy("proxy.test", 8080, "unknown", None, None).is_err());
    }

    #[test]
    fn valid_local_bindings_resolve_and_duplicate_names_fail_closed() {
        let local = local_proxy();
        let proxy =
            resolve_proxy_config("env-1", Some(binding()), Some(json!([local.clone()])), None)
                .unwrap()
                .unwrap();
        assert_eq!(proxy.host, "127.0.0.1");
        assert_eq!(proxy.port, 18080);
        assert!(
            resolve_proxy_config(
                "env-1",
                Some(binding()),
                Some(json!([local.clone(), local])),
                None
            )
            .is_err()
        );
    }

    /// 0.0.3 之前写坏的那种记录：键是 "undefined"，没有 env_uuid
    fn with_lost_binding(mut bindings: Value) -> Value {
        bindings["undefined"] =
            json!({"node_name": "test-node", "updated_at": "2026-11-15T08:00:10.123Z"});
        bindings
    }

    #[test]
    fn a_damaged_record_of_another_environment_does_not_block_this_one() {
        let bindings = with_lost_binding(binding());
        assert_eq!(local_binding("env-1", Some(bindings.clone())).unwrap().unwrap(), "test-node");
        assert!(local_binding("env-2", Some(bindings)).unwrap().is_none());
        // 自己的记录坏了仍然阻止
        assert!(local_binding("env-1", Some(json!({"env-1": {"node_name": "x"}}))).is_err());
        assert!(front_binding("env-1", Some(json!({"env-1": {"source": "local"}}))).is_err());
    }

    #[test]
    fn environments_that_lost_their_binding_are_recognized_by_creation_time() {
        let at = |text: &str| text.parse::<DateTime<Utc>>().unwrap();
        let mut bindings = with_lost_binding(json!({}));
        let lost = lost_binding(Some(&bindings)).unwrap();
        assert_eq!(lost.node_name, "test-node");
        assert!(lost.may_belong_to("env-1", at("2026-11-15T08:00:10Z")));
        assert!(lost.may_belong_to("env-1", at("2026-11-15T07:59:00Z")));
        assert!(!lost.may_belong_to("env-1", at("2026-11-15T07:50:00Z")));
        assert!(!lost.may_belong_to("env-1", at("2026-11-15T08:05:00Z")));
        // 用户重新确认过的不再拦
        bindings["undefined"]["dismissed"] = json!(["env-1"]);
        let lost = lost_binding(Some(&bindings)).unwrap();
        assert!(!lost.may_belong_to("env-1", at("2026-11-15T08:00:10Z")));
        assert!(lost.may_belong_to("env-2", at("2026-11-15T08:00:10Z")));

        assert!(lost_binding(Some(&binding())).is_none());
        assert!(lost_binding(None).is_none());
    }

    #[test]
    fn mismatched_binding_identity_is_rejected() {
        let binding = json!({"env-1": {"env_uuid": "other-env", "node_name": "test-node"}});
        assert!(
            resolve_proxy_config("env-1", Some(binding), Some(json!([local_proxy()])), None)
                .is_err()
        );
    }

    #[test]
    fn a_chain_goes_through_the_front_node_and_keeps_the_exit_credentials() {
        let front = local_node("test-node", Some(json!([local_proxy()]))).unwrap();
        let mut exit = remote(Some("proxy.test"), Some(8080));
        exit.username = Some("u".into());
        exit.password = Some("p".into());
        let chained = chain(front, Some(remote_proxy(exit).unwrap())).unwrap();
        assert_eq!((chained.config.host.as_str(), chained.config.port), ("proxy.test", 8080));
        assert_eq!(chained.config.password.as_ref().unwrap().value, "p");
        let front = chained.config.front.as_ref().unwrap();
        assert_eq!((front.host.as_str(), front.port), ("127.0.0.1", 18080));
        let hop = chained.first_hop.unwrap();
        assert!(hop.chained && hop.source == FrontSource::Local && hop.port == 18080);
    }

    #[test]
    fn a_chain_never_shrinks_to_one_hop() {
        let front = || local_node("test-node", Some(json!([local_proxy()]))).unwrap();
        assert!(chain(front(), None).is_err());
        let same = remote_proxy(remote(Some("127.0.0.1"), Some(18080))).unwrap();
        assert!(chain(front(), Some(same)).is_err());
        assert!(local_node("gone", Some(json!([local_proxy()]))).is_err());
        assert!(remote_front("x".into(), remote(None, Some(1))).is_err());
    }

    #[test]
    fn front_bindings_are_read_strictly() {
        let stored = json!({
            "env-1": {"env_uuid": "env-1", "source": "remote", "key": "uuid-1", "name": "n", "updated_at": ""},
            "env-2": {"env_uuid": "env-1", "source": "local", "key": "a"},
            "env-3": {"env_uuid": "env-3", "source": "local", "key": " "},
        });
        assert_eq!(
            front_binding("env-1", Some(stored.clone())).unwrap(),
            Some(FrontSelection { source: FrontSource::Remote, key: "uuid-1".into() })
        );
        assert!(front_binding("env-2", Some(stored.clone())).is_err());
        assert!(front_binding("env-3", Some(stored.clone())).is_err());
        assert!(front_binding("env-4", Some(stored)).unwrap().is_none());
        assert!(front_binding("env-1", None).unwrap().is_none());
        assert!(front_binding("env-1", Some(json!([]))).is_err());
    }
}
