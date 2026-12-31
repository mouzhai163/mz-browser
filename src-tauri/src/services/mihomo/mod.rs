use std::collections::{HashMap, HashSet};

use chrono::Utc;
use futures::{StreamExt, stream};
use serde_json::json;
use serde_yaml::{Mapping, Number, Sequence, Value};
use uuid::Uuid;

use crate::infrastructure::mihomo::{
    ApplyMihomoNodeSelectionRequest, MihomoClient, MihomoConnectionConfig, MihomoConnectionInfo,
    MihomoGroupOverview, MihomoLocalProxy, MihomoNodeOverview, MihomoNodeSelectionSnapshot,
    MihomoOverview, MihomoProviderOverview, MihomoProxyDelayResult, MihomoStatus,
    RawProxiesResponse, RawProxy, UpdateMihomoLocalProxyRequest, detect_default_mihomo_config_path,
};
use crate::infrastructure::persistence::tauri_store;

const DEFAULT_DELAY_TEST_URL: &str = "https://www.apple.com/library/test/success.html";
const DEFAULT_DELAY_TIMEOUT_MS: u64 = 5000;
const MIHOMO_SELECTION_STORE_KEY: &str = "mihomo.local_node_selection";
const MIHOMO_LOCAL_PROXIES_STORE_KEY: &str = "mihomo.local_proxies";
const MIHOMO_CONNECTION_CONFIG_STORE_KEY: &str = "mihomo.connection_config";
const LOCAL_PROXY_HOST: &str = "127.0.0.1";
const LOCAL_PROXY_SCHEME: &str = "http";
const LOCAL_PROXY_LISTENER_TYPE: &str = "http";
const LOCAL_PROXY_STATUS_UNKNOWN: &str = "unknown";
const LOCAL_PROXY_PORT_BASE: u16 = 17601;
/// 节点端口在 17601..=19600 里循环使用
const LOCAL_PROXY_PORT_COUNT: u16 = 2000;
/// 最近一次分配出去的端口。新节点总是从它后面开始找，取消勾选的节点留下的端口不会马上给别的节点用，
/// 否则还连着旧端口的环境会悄悄换出口
const MIHOMO_LAST_PORT_STORE_KEY: &str = "mihomo.local_proxy_last_port";
const LISTENER_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(1500);
const MZ_LISTENER_PREFIX: &str = "mz-";

/// 本地节点端口的状态（启动环境前和运行中检查用）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenerState {
    /// 端口可以连
    Ready,
    /// 连不上 Mihomo（Clash Verge 没有运行，或者没有接入）
    ControllerDown,
    /// Mihomo 在运行，但端口补不回来
    Missing,
}

pub struct MihomoManager {
    /// 读配置、写配置、重载要一次做完，不能交叉
    config_lock: tokio::sync::Mutex<()>,
}

impl MihomoManager {
    pub fn new() -> Self {
        Self { config_lock: tokio::sync::Mutex::new(()) }
    }

    /// 确认本地节点端口能连；连不上时把端口补回 Clash 的配置（它重启或切换订阅会清掉）再试
    pub async fn ensure_listener(&self, app: &tauri::AppHandle, port: u16) -> ListenerState {
        if listener_accepts(port).await {
            return ListenerState::Ready;
        }
        let Some(config) = load_connection_config(app) else {
            return ListenerState::ControllerDown;
        };
        let reachable = match MihomoClient::new(&config) {
            Ok(client) => client.fetch_version().await.is_ok(),
            Err(_) => false,
        };
        if !reachable {
            return ListenerState::ControllerDown;
        }
        if let Err(error) = self.ensure_local_proxy_listeners(app).await {
            log::warn!("failed to restore the local node listeners: {error}");
            return ListenerState::Missing;
        }
        for _ in 0..5 {
            if listener_accepts(port).await {
                return ListenerState::Ready;
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
        ListenerState::Missing
    }

    pub async fn attach(
        &self,
        app: &tauri::AppHandle,
        config: MihomoConnectionConfig,
    ) -> Result<MihomoStatus, String> {
        let normalized_config = normalize_connection_config(config);
        let client = MihomoClient::new(&normalized_config).map_err(|error| error.to_string())?;
        let _ = build_overview(&normalized_config, &client)
            .await
            .map_err(|error| error.to_string())?;

        let controller = normalized_config.controller.clone();
        let config_path = normalized_config.config_path.clone();
        persist_connection_config(app, &normalized_config)?;

        Ok(MihomoStatus {
            attached: true,
            controller: Some(controller),
            config_path: Some(config_path),
        })
    }

    pub async fn status(&self, app: &tauri::AppHandle) -> MihomoStatus {
        let persisted = load_connection_config(app);
        let attached = if let Some(config) = persisted.as_ref() {
            match MihomoClient::new(config) {
                Ok(client) => client.fetch_version().await.is_ok(),
                Err(_) => false,
            }
        } else {
            false
        };

        MihomoStatus {
            attached,
            controller: persisted.as_ref().map(|config| config.controller.clone()),
            config_path: persisted.as_ref().map(|config| config.config_path.clone()),
        }
    }

    pub async fn connection_info(&self, app: &tauri::AppHandle) -> MihomoConnectionInfo {
        let persisted = load_connection_config(app);

        MihomoConnectionInfo {
            attached: persisted.is_some(),
            controller: persisted.as_ref().map(|config| config.controller.clone()),
            secret: persisted.as_ref().map(|config| config.secret.clone()),
            config_path: persisted.as_ref().map(|config| config.config_path.clone()),
        }
    }

    pub async fn overview(&self, app: &tauri::AppHandle) -> Result<MihomoOverview, String> {
        let config = require_connection_config(app)?;

        let client = MihomoClient::new(&config).map_err(|error| error.to_string())?;
        build_overview(&config, &client).await.map_err(|error| error.to_string())
    }

    pub async fn test_proxy_delay(
        &self,
        app: &tauri::AppHandle,
        proxy_name: String,
    ) -> Result<MihomoProxyDelayResult, String> {
        let config = require_connection_config(app)?;
        let client = MihomoClient::new(&config).map_err(|error| error.to_string())?;

        let delay_ms = client
            .test_proxy_delay(
                &proxy_name,
                DEFAULT_DELAY_TEST_URL,
                DEFAULT_DELAY_TIMEOUT_MS,
            )
            .await
            .ok()
            .flatten();

        Ok(MihomoProxyDelayResult {
            name: proxy_name,
            available: delay_ms.is_some(),
            delay_ms,
        })
    }

    pub async fn test_group_delays(
        &self,
        app: &tauri::AppHandle,
        group_name: String,
    ) -> Result<Vec<MihomoProxyDelayResult>, String> {
        let config = require_connection_config(app)?;
        let client = MihomoClient::new(&config).map_err(|error| error.to_string())?;
        let proxies = client.fetch_proxies().await.map_err(|error| error.to_string())?;

        let group = proxies
            .proxies
            .get(&group_name)
            .ok_or_else(|| format!("未找到策略组: {group_name}"))?;

        let leaf_nodes = group
            .all
            .iter()
            .filter(|candidate| {
                proxies
                    .proxies
                    .get(*candidate)
                    .is_some_and(|proxy| proxy.all.is_empty() && proxy.now.is_none())
            })
            .cloned()
            .collect::<Vec<_>>();

        let results = stream::iter(leaf_nodes.into_iter().map(|node_name| {
            let client = client.clone();
            async move {
                let delay_ms = client
                    .test_proxy_delay(&node_name, DEFAULT_DELAY_TEST_URL, DEFAULT_DELAY_TIMEOUT_MS)
                    .await
                    .ok()
                    .flatten();

                MihomoProxyDelayResult {
                    name: node_name,
                    available: delay_ms.is_some(),
                    delay_ms,
                }
            }
        }))
        .buffered(6)
        .collect::<Vec<_>>()
        .await;

        Ok(results)
    }

    pub async fn get_node_selection(
        &self,
        app: &tauri::AppHandle,
    ) -> Result<MihomoNodeSelectionSnapshot, String> {
        let config = require_connection_config(app)?;
        Ok(load_selection_snapshot(app)
            .filter(|snapshot| snapshot.controller == config.controller)
            .unwrap_or_else(|| empty_selection_snapshot(config.controller)))
    }

    pub async fn apply_node_selection(
        &self,
        app: &tauri::AppHandle,
        request: ApplyMihomoNodeSelectionRequest,
    ) -> Result<Vec<MihomoLocalProxy>, String> {
        let _guard = self.config_lock.lock().await;
        let config = require_connection_config(app)?;
        let controller = config.controller.clone();
        let client = MihomoClient::new(&config).map_err(|error| error.to_string())?;
        let proxies = client.fetch_proxies().await.map_err(|error| error.to_string())?;
        let available_nodes = collect_leaf_node_names(&proxies);
        let selected_node_names = normalize_selected_node_names(request.selected_node_names);

        for node_name in &selected_node_names {
            if !available_nodes.contains(node_name) {
                return Err(format!("未找到节点: {node_name}"));
            }
        }

        let last_port = tauri_store::get_store_key(app, MIHOMO_LAST_PORT_STORE_KEY)
            .and_then(|value| value.as_u64())
            .and_then(|port| u16::try_from(port).ok());
        let (proxies, last_port) = compile_local_proxies(
            &controller,
            &selected_node_names,
            &load_local_proxies(app),
            last_port,
            port_is_free,
        )?;
        // 先记下端口再写配置：中途失败也不会把用过的端口再发给别的节点
        tauri_store::set_store_key(app, MIHOMO_LAST_PORT_STORE_KEY, json!(last_port))?;
        sync_local_listeners(&client, &config.config_path, &proxies).await?;
        persist_selection_snapshot(
            app,
            &MihomoNodeSelectionSnapshot {
                controller: controller.clone(),
                selected_node_names,
                updated_at: now_iso_string(),
            },
        )?;
        persist_local_proxies(app, &proxies)?;

        Ok(proxies)
    }

    pub async fn get_local_proxies(
        &self,
        app: &tauri::AppHandle,
    ) -> Result<Vec<MihomoLocalProxy>, String> {
        let config = require_connection_config(app)?;
        Ok(load_local_proxies(app)
            .into_iter()
            .filter(|proxy| proxy.controller == config.controller)
            .collect())
    }

    pub async fn update_local_proxy(
        &self,
        app: &tauri::AppHandle,
        request: UpdateMihomoLocalProxyRequest,
    ) -> Result<MihomoLocalProxy, String> {
        let config = require_connection_config(app)?;
        let mut proxies = load_local_proxies(app);
        let proxy = proxies
            .iter_mut()
            .find(|proxy| proxy.controller == config.controller && proxy.id == request.id)
            .ok_or_else(|| "未找到对应的本地节点代理".to_string())?;

        proxy.status = normalize_local_proxy_status(&request.status);
        proxy.latency_ms = request.latency_ms;
        proxy.country = request.country.and_then(non_empty_string);
        proxy.country_code = request.country_code.and_then(non_empty_string);
        proxy.city = request.city.and_then(non_empty_string);
        proxy.updated_at = now_iso_string();

        let updated_proxy = proxy.clone();
        persist_local_proxies(app, &proxies)?;
        Ok(updated_proxy)
    }

    pub async fn ensure_local_proxy_listeners(
        &self,
        app: &tauri::AppHandle,
    ) -> Result<bool, String> {
        let _guard = self.config_lock.lock().await;
        let config = require_connection_config(app)?;
        let proxies = load_local_proxies(app)
            .into_iter()
            .filter(|proxy| proxy.controller == config.controller)
            .collect::<Vec<_>>();

        if proxies.is_empty() {
            return Ok(false);
        }

        let client = MihomoClient::new(&config).map_err(|error| error.to_string())?;
        sync_local_listeners(&client, &config.config_path, &proxies).await?;
        Ok(true)
    }
}

async fn build_overview(
    config: &MihomoConnectionConfig,
    client: &MihomoClient,
) -> anyhow::Result<MihomoOverview> {
    let version = client.fetch_version().await?;
    let providers = client.fetch_providers().await?;
    let proxies = client.fetch_proxies().await?;

    let mut provider_nodes = HashMap::new();
    let mut provider_items = Vec::new();
    for (provider_key, provider) in providers.providers {
        let name = provider.name.unwrap_or_else(|| provider_key.clone());
        provider_items.push(MihomoProviderOverview {
            name: name.clone(),
            provider_type: provider.r#type,
            vehicle_type: provider.vehicle_type,
            updated_at: provider.updated_at,
            node_count: provider.proxies.len(),
        });

        for proxy in provider.proxies {
            provider_nodes.insert(proxy.name, name.clone());
        }
    }
    let groups = normalize_groups(&proxies);
    let mut nodes = Vec::new();
    for (name, proxy) in proxies.proxies {
        nodes.push(MihomoNodeOverview {
            source_provider: provider_nodes.get(&name).cloned(),
            name,
            node_type: proxy.r#type,
            alive: proxy.alive,
            udp: proxy.udp,
        });
    }

    Ok(MihomoOverview {
        controller: config.controller.clone(),
        version: version.version,
        providers: provider_items,
        groups,
        nodes,
    })
}

fn normalize_groups(proxies: &RawProxiesResponse) -> Vec<MihomoGroupOverview> {
    let mut groups: Vec<MihomoGroupOverview> = Vec::new();
    let mut group_names: HashSet<String> = HashSet::new();

    for (name, proxy) in &proxies.proxies {
        if !is_group_proxy(proxy) || name == "GLOBAL" {
            continue;
        }

        group_names.insert(name.clone());
        groups.push(MihomoGroupOverview {
            name: name.clone(),
            group_type: proxy.r#type.clone(),
            selected: proxy.now.clone(),
            candidates: proxy.all.clone(),
        });
    }

    let mut ordered_groups = Vec::with_capacity(groups.len());
    let mut inserted: HashSet<String> = HashSet::new();

    if let Some(global) = proxies.proxies.get("GLOBAL") {
        for candidate in &global.all {
            if !group_names.contains(candidate.as_str()) || !inserted.insert(candidate.clone()) {
                continue;
            }

            if let Some(group) = groups.iter().find(|group| group.name == *candidate) {
                ordered_groups.push(group.clone());
            }
        }
    }

    for group in groups {
        if inserted.insert(group.name.clone()) {
            ordered_groups.push(group);
        }
    }

    ordered_groups
}

fn is_group_proxy(proxy: &RawProxy) -> bool {
    !proxy.all.is_empty() || proxy.now.is_some()
}

fn collect_leaf_node_names(proxies: &RawProxiesResponse) -> HashSet<String> {
    proxies
        .proxies
        .iter()
        .filter_map(|(name, proxy)| {
            if proxy.all.is_empty() && proxy.now.is_none() {
                Some(name.clone())
            } else {
                None
            }
        })
        .collect()
}

fn normalize_selected_node_names(node_names: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();

    for node_name in node_names {
        let trimmed = node_name.trim();
        if trimmed.is_empty() {
            continue;
        }

        if seen.insert(trimmed.to_string()) {
            normalized.push(trimmed.to_string());
        }
    }

    normalized
}

/// 已有的节点沿用原来的端口和编号；新节点从最近分配过的端口后面开始找空闲的
fn compile_local_proxies(
    controller: &str,
    selected_node_names: &[String],
    existing: &[MihomoLocalProxy],
    last_port: Option<u16>,
    is_free: impl Fn(u16) -> bool,
) -> Result<(Vec<MihomoLocalProxy>, u16), String> {
    let now = now_iso_string();
    let mut used: HashSet<u16> = existing.iter().map(|proxy| proxy.listen_port).collect();
    let mut last_port = existing
        .iter()
        .map(|proxy| proxy.listen_port)
        .chain(last_port)
        .filter(|port| (LOCAL_PROXY_PORT_BASE..LOCAL_PROXY_PORT_BASE + LOCAL_PROXY_PORT_COUNT).contains(port))
        .max()
        .unwrap_or(LOCAL_PROXY_PORT_BASE - 1);

    let mut proxies = Vec::with_capacity(selected_node_names.len());
    for node_name in selected_node_names {
        if let Some(known) = existing.iter().find(|proxy| &proxy.node_name == node_name) {
            proxies.push(MihomoLocalProxy {
                controller: controller.to_string(),
                ..known.clone()
            });
            continue;
        }

        let start = last_port + 1 - LOCAL_PROXY_PORT_BASE;
        let port = (0..LOCAL_PROXY_PORT_COUNT)
            .map(|offset| LOCAL_PROXY_PORT_BASE + (start + offset) % LOCAL_PROXY_PORT_COUNT)
            .find(|port| !used.contains(port) && is_free(*port))
            .ok_or_else(|| "没有可用的本地端口".to_string())?;
        used.insert(port);
        last_port = port;
        proxies.push(MihomoLocalProxy {
            id: Uuid::new_v4().to_string(),
            controller: controller.to_string(),
            name: node_name.clone(),
            node_name: node_name.clone(),
            listener_name: format!("mz-node-{:03}", port - LOCAL_PROXY_PORT_BASE + 1),
            listen_host: LOCAL_PROXY_HOST.to_string(),
            listen_port: port,
            listener_type: LOCAL_PROXY_LISTENER_TYPE.to_string(),
            proxy_scheme: LOCAL_PROXY_SCHEME.to_string(),
            status: LOCAL_PROXY_STATUS_UNKNOWN.to_string(),
            latency_ms: None,
            country: None,
            country_code: None,
            city: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        });
    }
    Ok((proxies, last_port))
}

fn port_is_free(port: u16) -> bool {
    std::net::TcpListener::bind((LOCAL_PROXY_HOST, port)).is_ok()
}

async fn listener_accepts(port: u16) -> bool {
    tokio::time::timeout(
        LISTENER_CHECK_TIMEOUT,
        tokio::net::TcpStream::connect((LOCAL_PROXY_HOST, port)),
    )
    .await
    .is_ok_and(|result| result.is_ok())
}

async fn sync_local_listeners(
    client: &MihomoClient,
    config_path: &str,
    proxies: &[MihomoLocalProxy],
) -> Result<(), String> {
    let original = tokio::fs::read_to_string(config_path)
        .await
        .map_err(|error| format!("读取 Mihomo 配置文件失败: {error}"))?;
    let next = merge_mz_listeners(&original, proxies)?;
    // 按内容比较：Clash Verge 写的文件和我们重新生成的只差排版时，不算有变化
    let changed = match (
        serde_yaml::from_str::<Value>(&original),
        serde_yaml::from_str::<Value>(&next),
    ) {
        (Ok(before), Ok(after)) => before != after,
        _ => true,
    };
    // 配置没变、端口也都开着就不用重载。重载会影响 Clash 里所有正在用的连接
    if !changed {
        let open = futures::future::join_all(proxies.iter().map(|proxy| listener_accepts(proxy.listen_port))).await;
        if open.iter().all(|open| *open) {
            return Ok(());
        }
    }

    if changed {
        tokio::fs::write(config_path, &next)
            .await
            .map_err(|error| format!("写入 Mihomo 配置文件失败: {error}"))?;
    }

    if let Err(error) = client.reload_config(&next).await {
        if changed {
            let restore_result = tokio::fs::write(config_path, &original).await;
            return match restore_result {
                Ok(_) => Err(format!("Mihomo 重载失败，已恢复原配置: {error}")),
                Err(restore_error) => Err(format!(
                    "Mihomo 重载失败，且恢复原配置失败: {error}; restore={restore_error}"
                )),
            };
        }

        return Err(format!("Mihomo 重载失败: {error}"));
    }

    Ok(())
}

fn merge_mz_listeners(
    original: &str,
    proxies: &[MihomoLocalProxy],
) -> Result<String, String> {
    let mut root = serde_yaml::from_str::<Value>(original)
        .map_err(|error| format!("解析 Mihomo 配置文件失败: {error}"))?;
    let mapping = root
        .as_mapping_mut()
        .ok_or_else(|| "Mihomo 配置文件根节点不是对象".to_string())?;
    let listeners_key = Value::String("listeners".to_string());

    let mut preserved = Sequence::new();
    if let Some(existing) = mapping.get(&listeners_key) {
        let sequence = existing
            .as_sequence()
            .ok_or_else(|| "Mihomo 配置中的 listeners 字段不是数组".to_string())?;
        for item in sequence {
            if !is_mz_listener(item) {
                preserved.push(item.clone());
            }
        }
    }

    for proxy in proxies {
        preserved.push(build_listener_value(proxy));
    }

    if preserved.is_empty() {
        mapping.remove(&listeners_key);
    } else {
        mapping.insert(listeners_key, Value::Sequence(preserved));
    }

    serde_yaml::to_string(&root).map_err(|error| format!("生成 Mihomo 配置文件失败: {error}"))
}

fn is_mz_listener(value: &Value) -> bool {
    value
        .as_mapping()
        .and_then(|mapping| mapping.get(&Value::String("name".to_string())))
        .and_then(Value::as_str)
        .is_some_and(|name| name.starts_with(MZ_LISTENER_PREFIX))
}

fn build_listener_value(proxy: &MihomoLocalProxy) -> Value {
    let mut mapping = Mapping::new();
    mapping.insert(
        Value::String("name".to_string()),
        Value::String(proxy.listener_name.clone()),
    );
    mapping.insert(
        Value::String("type".to_string()),
        Value::String(proxy.listener_type.clone()),
    );
    mapping.insert(
        Value::String("port".to_string()),
        Value::Number(Number::from(proxy.listen_port as u64)),
    );
    mapping.insert(
        Value::String("listen".to_string()),
        Value::String(proxy.listen_host.clone()),
    );
    mapping.insert(
        Value::String("proxy".to_string()),
        Value::String(proxy.node_name.clone()),
    );
    mapping.insert(
        Value::String("users".to_string()),
        Value::Sequence(Sequence::new()),
    );
    Value::Mapping(mapping)
}

fn load_selection_snapshot(app: &tauri::AppHandle) -> Option<MihomoNodeSelectionSnapshot> {
    let value = tauri_store::get_store_key(app, MIHOMO_SELECTION_STORE_KEY)?;
    serde_json::from_value(value).ok()
}

fn load_connection_config(app: &tauri::AppHandle) -> Option<MihomoConnectionConfig> {
    let value = tauri_store::get_store_key(app, MIHOMO_CONNECTION_CONFIG_STORE_KEY)?;
    let mut config: MihomoConnectionConfig = serde_json::from_value(value).ok()?;
    config.secret = business::secret::reveal(&config.secret).unwrap_or_default();
    Some(normalize_connection_config(config))
}

fn require_connection_config(app: &tauri::AppHandle) -> Result<MihomoConnectionConfig, String> {
    load_connection_config(app).ok_or_else(|| "当前未连接 Mihomo，请先完成连接配置".to_string())
}

fn persist_connection_config(
    app: &tauri::AppHandle,
    config: &MihomoConnectionConfig,
) -> Result<(), String> {
    let mut stored = config.clone();
    stored.secret = business::secret::protect(&config.secret).map_err(|error| error.to_string())?;
    tauri_store::set_store_key(
        app,
        MIHOMO_CONNECTION_CONFIG_STORE_KEY,
        serde_json::to_value(stored).map_err(|error| error.to_string())?,
    )
}

fn persist_selection_snapshot(
    app: &tauri::AppHandle,
    snapshot: &MihomoNodeSelectionSnapshot,
) -> Result<(), String> {
    tauri_store::set_store_key(
        app,
        MIHOMO_SELECTION_STORE_KEY,
        serde_json::to_value(snapshot).map_err(|error| error.to_string())?,
    )
}

fn empty_selection_snapshot(controller: String) -> MihomoNodeSelectionSnapshot {
    MihomoNodeSelectionSnapshot {
        controller,
        selected_node_names: Vec::new(),
        updated_at: now_iso_string(),
    }
}

fn load_local_proxies(app: &tauri::AppHandle) -> Vec<MihomoLocalProxy> {
    tauri_store::get_store_key(app, MIHOMO_LOCAL_PROXIES_STORE_KEY)
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

fn persist_local_proxies(
    app: &tauri::AppHandle,
    proxies: &[MihomoLocalProxy],
) -> Result<(), String> {
    tauri_store::set_store_key(app, MIHOMO_LOCAL_PROXIES_STORE_KEY, json!(proxies))
}

fn now_iso_string() -> String {
    Utc::now().to_rfc3339()
}

fn normalize_connection_config(config: MihomoConnectionConfig) -> MihomoConnectionConfig {
    let controller = config.controller.trim().to_string();
    let secret = config.secret.trim().to_string();
    let config_path = {
        let trimmed = config.config_path.trim();
        if trimmed.is_empty() {
            detect_default_mihomo_config_path()
        } else {
            trimmed.to_string()
        }
    };

    MihomoConnectionConfig {
        controller,
        secret,
        config_path,
    }
}

fn normalize_local_proxy_status(status: &str) -> String {
    match status.trim() {
        "healthy" => "healthy".to_string(),
        "unreachable" => "unreachable".to_string(),
        _ => "unknown".to_string(),
    }
}

fn non_empty_string(value: String) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

impl Default for MihomoManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn ports(proxies: &[MihomoLocalProxy]) -> Vec<(&str, u16)> {
        proxies.iter().map(|proxy| (proxy.node_name.as_str(), proxy.listen_port)).collect()
    }

    #[test]
    fn nodes_keep_their_port_and_released_ports_are_not_handed_out_again() {
        let (first, last) =
            compile_local_proxies("c", &names(&["香港", "日本", "美国"]), &[], None, |_| true).unwrap();
        assert_eq!(ports(&first), [("香港", 17601), ("日本", 17602), ("美国", 17603)]);

        // 取消“香港”“美国”，加上“新加坡”：日本端口不变，新加坡不能拿到别人用过的端口
        let (second, last) =
            compile_local_proxies("c", &names(&["新加坡", "日本"]), &first, Some(last), |_| true).unwrap();
        assert_eq!(ports(&second), [("新加坡", 17604), ("日本", 17602)]);
        assert_eq!(second[1].id, first[1].id);

        // 全部取消后再选，也不从头开始
        let (none, last) = compile_local_proxies("c", &[], &second, Some(last), |_| true).unwrap();
        assert!(none.is_empty());
        let (again, _) = compile_local_proxies("c", &names(&["香港"]), &none, Some(last), |_| true).unwrap();
        assert_eq!(ports(&again), [("香港", 17605)]);
    }

    #[test]
    fn occupied_ports_are_skipped_and_allocation_wraps_around() {
        let (proxies, _) =
            compile_local_proxies("c", &names(&["a", "b"]), &[], None, |port| port != 17601).unwrap();
        assert_eq!(ports(&proxies), [("a", 17602), ("b", 17603)]);

        let top = LOCAL_PROXY_PORT_BASE + LOCAL_PROXY_PORT_COUNT - 1;
        let (proxies, _) = compile_local_proxies("c", &names(&["a"]), &[], Some(top), |_| true).unwrap();
        assert_eq!(ports(&proxies), [("a", 17601)]);
        assert!(compile_local_proxies("c", &names(&["a"]), &[], None, |_| false).is_err());
    }

    #[test]
    fn merging_twice_changes_nothing_and_keeps_other_listeners() {
        let (proxies, _) = compile_local_proxies("c", &names(&["a"]), &[], None, |_| true).unwrap();
        let original = "mode: rule\nlisteners:\n  - {name: mine, type: http, port: 1}\n  - {name: mz-node-009, type: http, port: 2}\n";
        let once = merge_mz_listeners(original, &proxies).unwrap();
        assert!(once.contains("mine") && once.contains("17601") && !once.contains("mz-node-009"));
        assert_eq!(merge_mz_listeners(&once, &proxies).unwrap(), once);
    }
}
