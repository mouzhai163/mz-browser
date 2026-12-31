//! 本地节点和链式代理：启动前检查、失败时说明断在哪一跳、运行中监测。
//!
//! 原则：任何一跳不通都阻止启动或断网，绝不改走直连。

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter};

use super::kernel::network_fingerprint::detect_exit;
use super::launch_runtime::{FirstHop, FrontSource, ResolvedProxy, first_hop_of};
use super::{KernelService, ProxyConfig};
use crate::app::context::AppContext;
use crate::core::error::{Error, Result};
use crate::infrastructure::proxy::IpInfo;
use crate::services::mihomo::ListenerState;

const MONITOR_INTERVAL: Duration = Duration::from_secs(5);
/// 前置节点是远程代理时检查得慢一些（每 4 轮，约 20 秒）
const REMOTE_CHECK_EVERY: u32 = 4;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const EVENT_FIRST_HOP_STATUS: &str = "environment-first-hop-status";

/// 运行中环境的第一跳状态（前端在环境列表里标出断开）
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirstHopStatus {
    pub env_uuid: String,
    pub name: String,
    pub chained: bool,
    pub connected: bool,
}

static STATUSES: LazyLock<Mutex<HashMap<String, FirstHopStatus>>> = LazyLock::new(Default::default);

pub fn statuses() -> Vec<FirstHopStatus> {
    STATUSES.lock().map(|items| items.values().cloned().collect()).unwrap_or_default()
}

fn label(hop: &FirstHop) -> String {
    match (hop.chained, hop.source) {
        (true, _) => format!("前置节点“{}”", hop.name),
        (false, _) => format!("本地节点“{}”", hop.name),
    }
}

async fn accepts(host: &str, port: u16) -> bool {
    tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect((host, port)))
        .await
        .is_ok_and(|result| result.is_ok())
}

/// 第一跳能不能连。Clash 的节点端口被清掉时会先补回去
async fn first_hop_problem(app: &AppHandle, hop: &FirstHop) -> Option<String> {
    let label = label(hop);
    if hop.source == FrontSource::Remote {
        return (!accepts(&hop.host, hop.port).await)
            .then(|| format!("{label}连不上，请检查这个代理是否已启动，再重试"));
    }
    match AppContext::get().mihomo_manager.ensure_listener(app, hop.port).await {
        ListenerState::Ready => None,
        ListenerState::ControllerDown => {
            Some(format!("{label}连不上，请先启动 Clash Verge，再重试"))
        }
        ListenerState::Missing => Some(format!(
            "Clash Verge 已运行，但{label}的本地端口没有打开，请在“本地代理”里重新应用节点"
        )),
    }
}

/// 启动前：第一跳连不上就阻止启动
pub(super) async fn ensure_first_hop(app: &AppHandle, hop: &FirstHop) -> Result<()> {
    match first_hop_problem(app, hop).await {
        None => Ok(()),
        Some(problem) => Err(Error::EnvironmentProxyBlocked(problem)),
    }
}

/// 走完整链路检测出口；失败时说明断在哪一跳
pub(super) async fn check_exit(resolved: &ResolvedProxy) -> std::result::Result<IpInfo, String> {
    let error = match detect_exit(Some(&resolved.config)).await {
        Ok(info) => return Ok(info),
        Err(error) => error,
    };
    let Some(hop) = &resolved.first_hop else { return Err(error) };
    // 再单独测一次前置节点，分清是哪一跳的问题
    let front_works = match resolved.config.front.as_deref() {
        Some(front) => detect_exit(Some(front)).await.is_ok(),
        None => false,
    };
    Err(broken_hop_message(hop, front_works))
}

fn broken_hop_message(hop: &FirstHop, front_works: bool) -> String {
    let label = label(hop);
    if front_works {
        format!("{label}正常，但代理 IP 连不上，或账号密码错误")
    } else if hop.source == FrontSource::Local {
        format!("Clash Verge 已运行，但{label}不可用，请换一个节点")
    } else {
        format!("{label}能连上，但不能上网，请检查这个代理")
    }
}

/// 代理选择界面里的“检测”：和启动时走同样的链路
pub async fn test_chain(app: &AppHandle, resolved: ResolvedProxy) -> std::result::Result<IpInfo, String> {
    if let Some(hop) = &resolved.first_hop {
        if let Some(problem) = first_hop_problem(app, hop).await {
            return Err(problem);
        }
    }
    check_exit(&resolved).await
}

/// 运行中切换代理：浏览器立刻改用新配置。第一跳暂时连不上也照样切换（断网），不能留在旧出口
pub(super) async fn apply_to_running(
    app: &AppHandle,
    env_uuid: String,
    resolved: Option<ResolvedProxy>,
) -> Result<()> {
    let config: Option<ProxyConfig> = resolved.as_ref().map(|resolved| resolved.config.clone());
    KernelService::refresh_proxy(env_uuid, config).await?;
    if let Some(hop) = resolved.and_then(|resolved| resolved.first_hop) {
        if let Some(problem) = first_hop_problem(app, &hop).await {
            return Err(Error::EnvironmentProxyBlocked(format!("已保存，但{problem}")));
        }
    }
    Ok(())
}

/// 定时检查运行中环境的第一跳：断开时通知界面，Clash Verge 重新打开后把端口补回去
pub fn start_monitor(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut round = 0u32;
        loop {
            tokio::time::sleep(MONITOR_INTERVAL).await;
            check_running(&app, round % REMOTE_CHECK_EVERY == 0).await;
            round = round.wrapping_add(1);
        }
    });
}

async fn check_running(app: &AppHandle, include_remote: bool) {
    let Ok(running) = KernelService::get_connected_environments().await else { return };
    let previous = STATUSES.lock().map(|items| items.clone()).unwrap_or_default();
    let mut checked: HashMap<(String, u16), bool> = HashMap::new();
    let mut current = HashMap::new();
    for env_uuid in running {
        let hop = match first_hop_of(app, &env_uuid).await {
            Ok(Some(hop)) => hop,
            _ => continue,
        };
        let known = previous.get(&env_uuid);
        let address = (hop.host.clone(), hop.port);
        let connected = match (checked.get(&address), known) {
            (Some(connected), _) => *connected,
            (None, Some(known)) if hop.source == FrontSource::Remote && !include_remote => known.connected,
            _ => {
                let connected = first_hop_problem(app, &hop).await.is_none();
                checked.insert(address, connected);
                connected
            }
        };
        current.insert(
            env_uuid.clone(),
            FirstHopStatus { env_uuid, name: hop.name, chained: hop.chained, connected },
        );
    }

    let changed = changed_statuses(&previous, &current);
    if let Ok(mut items) = STATUSES.lock() {
        *items = current;
    }
    for status in changed {
        if !status.connected {
            log::warn!("first proxy hop of environment {} is down", status.env_uuid);
        }
        let _ = app.emit(EVENT_FIRST_HOP_STATUS, status);
    }
}

/// 需要通知界面的变化；环境关掉或不再用前置节点时按“已连接”通知一次，让界面去掉标记
fn changed_statuses(
    previous: &HashMap<String, FirstHopStatus>,
    current: &HashMap<String, FirstHopStatus>,
) -> Vec<FirstHopStatus> {
    let keys: HashSet<&String> = previous.keys().chain(current.keys()).collect();
    keys.into_iter()
        .filter_map(|key| match (previous.get(key), current.get(key)) {
            (Some(before), Some(now)) if before == now => None,
            (_, Some(now)) => Some(now.clone()),
            (Some(before), None) if !before.connected => {
                Some(FirstHopStatus { connected: true, ..before.clone() })
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hop(source: FrontSource, chained: bool) -> FirstHop {
        FirstHop { source, name: "香港01".into(), host: "127.0.0.1".into(), port: 1, chained }
    }

    #[test]
    fn messages_name_the_broken_hop() {
        let message = broken_hop_message(&hop(FrontSource::Local, true), true);
        assert_eq!(message, "前置节点“香港01”正常，但代理 IP 连不上，或账号密码错误");
        let message = broken_hop_message(&hop(FrontSource::Local, true), false);
        assert_eq!(message, "Clash Verge 已运行，但前置节点“香港01”不可用，请换一个节点");
        let message = broken_hop_message(&hop(FrontSource::Local, false), false);
        assert!(message.contains("本地节点“香港01”"));
    }

    #[test]
    fn only_changes_are_reported() {
        let status = |connected| FirstHopStatus {
            env_uuid: "e".into(),
            name: "n".into(),
            chained: true,
            connected,
        };
        let map = |connected| HashMap::from([("e".to_string(), status(connected))]);
        assert!(changed_statuses(&map(true), &map(true)).is_empty());
        assert_eq!(changed_statuses(&map(true), &map(false)), [status(false)]);
        assert_eq!(changed_statuses(&map(false), &HashMap::new()), [status(true)]);
        assert!(changed_statuses(&map(true), &HashMap::new()).is_empty());
    }
}
