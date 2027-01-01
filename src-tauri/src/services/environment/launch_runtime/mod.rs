mod detail;
mod fingerprint;
mod gpu_ids;
mod kernel;
mod paths;
mod proxy;
mod types;

use futures::future::join_all;
use tauri::{AppHandle, Manager};

use crate::{
    app::handle::get_app_handle,
    core::error::{Error, Result},
    domain::environment::KernelEngine,
    infrastructure::persistence::tauri_store,
    services::environment::{
        AccountInfo, BatchLaunchRequest, BatchLaunchResult, CookieGroup, ExtensionInfo,
        KernelService, KernelStatusEmitter, ProxyConfig, proxy_chain,
    },
};

use self::{
    detail::get_environment_launch_detail,
    fingerprint::build_fingerprint_config,
    kernel::resolve_kernel_launch,
    paths::get_launch_paths,
    types::{EnvironmentProxyLike, LaunchPaths},
};

pub use self::proxy::{FirstHop, FrontSelection, FrontSource, ResolvedProxy};

pub struct EnvironmentLaunchRuntimeService;

const ENVIRONMENT_LOCAL_PROXY_BINDINGS_STORE_KEY: &str = "environment.local_proxy_bindings";
const ENVIRONMENT_FRONT_PROXY_BINDINGS_STORE_KEY: &str = "environment.front_proxy_bindings";
const MIHOMO_LOCAL_PROXIES_STORE_KEY: &str = "mihomo.local_proxies";

impl EnvironmentLaunchRuntimeService {
    pub fn resolve_launch_paths(app: &AppHandle) -> Result<LaunchPaths> {
        get_launch_paths(app)
    }

    pub async fn start_environment_by_uuid(
        env_uuid: String,
        launch_paths: LaunchPaths,
        status_emitter: Option<KernelStatusEmitter>,
        display_id: Option<String>,
    ) -> Result<()> {
        let app = get_app_handle()?;
        let request = Self::build_launch_request(
            app.clone(),
            env_uuid,
            &launch_paths,
            status_emitter.clone(),
            display_id,
        )
        .await?;

        KernelService::launch_environment(
            app,
            request.exe_path,
            request.engine,
            request.env_uuid,
            request.cache_path,
            request.cookies,
            request.urls,
            request.proxy,
            request.fingerprint_config,
            request.accounts,
            request.extensions,
            request.exit_probe,
            status_emitter,
        )
        .await
    }

    /// 为打开外部链接启动环境（默认浏览器）：不打开环境自己配置的起始页，
    /// 链接随后由调用方通过 DevTools 开在前台标签页里。
    pub async fn start_environment_for_link(
        env_uuid: String,
        launch_paths: LaunchPaths,
        status_emitter: Option<KernelStatusEmitter>,
    ) -> Result<()> {
        let app = get_app_handle()?;
        let mut request = Self::build_launch_request(
            app.clone(),
            env_uuid,
            &launch_paths,
            status_emitter.clone(),
            None,
        )
        .await?;
        request.urls = Some(Vec::new());

        KernelService::launch_environment(
            app,
            request.exe_path,
            request.engine,
            request.env_uuid,
            request.cache_path,
            request.cookies,
            request.urls,
            request.proxy,
            request.fingerprint_config,
            request.accounts,
            request.extensions,
            request.exit_probe,
            status_emitter,
        )
        .await
    }

    pub async fn batch_start_environments_by_uuid(
        env_uuids: Vec<String>,
        launch_paths: LaunchPaths,
        status_emitter: Option<KernelStatusEmitter>,
        display_ids_by_env_uuid: Option<std::collections::HashMap<String, String>>,
    ) -> Result<Vec<BatchLaunchResult>> {
        let app = get_app_handle()?;
        // 一个环境准备失败（比如前置节点没开）只影响它自己，其他的照常启动
        let prepared = join_all(env_uuids.into_iter().map(|env_uuid| {
            let display_id =
                display_ids_by_env_uuid.as_ref().and_then(|items| items.get(&env_uuid).cloned());
            let request = Self::build_launch_request(
                app.clone(),
                env_uuid.clone(),
                &launch_paths,
                status_emitter.clone(),
                display_id,
            );
            async move { request.await.map_err(|error| BatchLaunchResult::failure(env_uuid, &error)) }
        }))
        .await;
        let mut requests = Vec::with_capacity(prepared.len());
        let mut results = Vec::new();
        for item in prepared {
            match item {
                Ok(request) => requests.push(request),
                Err(failure) => results.push(failure),
            }
        }
        if !requests.is_empty() {
            results.extend(KernelService::batch_launch_environments(app, requests, status_emitter).await?);
        }
        Ok(results)
    }

    /// 环境的代理设置改了：让正在运行的浏览器按保存的设置切换
    pub async fn refresh_environment_proxy(env_uuid: String) -> Result<()> {
        let app = get_app_handle()?;
        let detail = get_environment_launch_detail(&env_uuid).await?;
        let has_proxy = detail.environment.as_ref().is_some_and(|env| env.proxy_uuid.is_some());
        let resolved = resolve_environment_proxy(&app, &env_uuid, detail.proxy).await?;
        if resolved.is_none() && has_proxy {
            return Err(missing_proxy());
        }
        proxy_chain::apply_to_running(&app, env_uuid, resolved).await
    }

    /// 检测“前置节点 + 代理 IP”整条链路，返回最终出口
    pub async fn test_chained_proxy(
        app: &AppHandle,
        exit: ProxyConfig,
        front: FrontSelection,
    ) -> std::result::Result<crate::infrastructure::proxy::IpInfo, String> {
        let front = resolve_front(app, &front).await?;
        proxy_chain::test_chain(app, proxy::chain(front, Some(exit))?).await
    }

    async fn build_launch_request(
        app: AppHandle,
        env_uuid: String,
        launch_paths: &LaunchPaths,
        status_emitter: Option<KernelStatusEmitter>,
        display_id: Option<String>,
    ) -> Result<BatchLaunchRequest> {
        let detail = get_environment_launch_detail(&env_uuid).await?;
        let env = detail
            .environment
            .as_ref()
            .ok_or("Environment detail is missing environment uuid.")?;

        // Resolve policy before downloads or process creation. Broken bindings
        // must never be interpreted as an explicit choice to use direct access.
        let resolved = resolve_environment_proxy(&app, &env.uuid, detail.proxy.clone()).await?;
        if resolved.is_none() && env.proxy_uuid.is_some() {
            return Err(missing_proxy());
        }
        let proxy = resolved.as_ref().map(|resolved| resolved.config.clone());
        // 用到本地节点或前置节点的环境，不管语言时区怎么设置，连不上就不打开浏览器
        let guarded = resolved.as_ref().filter(|resolved| resolved.first_hop.is_some());
        if let Some(hop) = guarded.and_then(|resolved| resolved.first_hop.as_ref()) {
            proxy_chain::ensure_first_hop(&app, hop).await?;
        }

        // 出口检测（语言/时区/定位“基于 IP”时要用）只依赖代理和指纹配置，和内核无关：
        // 跟内核校验（算 chrome.dll 哈希，必要时下载）同时做，不再排在它后面
        let probe_config = build_fingerprint_config(detail.config.as_ref());
        let (resolved_kernel, exit_probe) = tokio::join!(
            resolve_kernel_launch(
                app.clone(),
                &detail,
                &launch_paths.profiles_path,
                status_emitter.clone(),
            ),
            async {
                if let Some(resolved) = guarded {
                    Some(proxy_chain::check_exit(resolved).await)
                } else if crate::services::environment::kernel::network_fingerprint::needs_exit_probe(&probe_config) {
                    Some(
                        crate::services::environment::kernel::network_fingerprint::prefetch_exit(proxy.as_ref())
                            .await,
                    )
                } else {
                    None
                }
            }
        );
        let resolved_kernel = resolved_kernel?;
        if let (Some(_), Some(Err(problem))) = (guarded, &exit_probe) {
            return Err(Error::EnvironmentProxyBlocked(problem.clone()));
        }

        let mut fingerprint_config = build_fingerprint_config(detail.config.as_ref());
        if let (Some(user_agent), Some(major)) =
            (fingerprint_config.user_agent.as_mut(), resolved_kernel.major_version)
        {
            *user_agent = match resolved_kernel.engine {
                KernelEngine::Chromium => kernel::align_user_agent_major(user_agent, major),
                KernelEngine::Gecko => kernel::firefox_user_agent(user_agent, major),
            };
        }
        // Client Hints 的完整版本号：环境创建时定下的那个（business::services::chrome_releases）。
        // 这个功能之前建的环境、或者内核换成了别的主版本时还没有合适的，这里挑一个存回去，以后不再变。
        if let (KernelEngine::Chromium, Some(major)) = (resolved_kernel.engine, resolved_kernel.major_version) {
            use business::services::chrome_releases;
            let stored = fingerprint_config
                .original_chrome_version
                .take()
                .filter(|version| chrome_releases::is_full_release_of(version, major));
            fingerprint_config.original_chrome_version = match stored {
                Some(version) => Some(version),
                None => {
                    let picked = chrome_releases::pick_random(major);
                    if let (Some(version), Ok(uuid)) = (&picked, uuid::Uuid::parse_str(&env_uuid)) {
                        let context = app.state::<business::svc_ctx::SvcCtx>();
                        if let Err(error) = business::models::set_window_info_string(
                            &context.db,
                            uuid,
                            chrome_releases::FULL_VERSION_KEY,
                            version,
                        )
                        .await
                        {
                            log::warn!("failed to save the Client Hints version for {env_uuid}: {error}");
                        }
                    }
                    picked
                }
            };
        }
        fingerprint_config.env_id = display_id;
        fingerprint_config.env_name = Some(
            env.name
                .clone()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| "Unnamed Environment".to_string()),
        );

        Ok(BatchLaunchRequest {
            exe_path: resolved_kernel.exe_path,
            engine: resolved_kernel.engine,
            env_uuid: env.uuid.clone(),
            cache_path: launch_paths.cache_path.clone(),
            cookies: normalize_cookies(detail.cookies),
            urls: normalize_urls(detail.urls),
            proxy,
            fingerprint_config: Some(fingerprint_config),
            accounts: normalize_accounts(detail.accounts),
            extensions: normalize_extensions(detail.extensions),
            exit_probe,
        })
    }
}

fn missing_proxy() -> Error {
    Error::EnvironmentProxyBlocked("环境绑定的代理已不存在或不可访问，已阻止无代理启动".into())
}

/// 环境要用的代理：绑了本地节点就用节点；否则用代理 IP，选了前置节点就接在前面。
/// 任何数据缺失或损坏都报错，只有两种都没设置才是直连（返回 None）
async fn resolve_environment_proxy(
    app: &AppHandle,
    env_uuid: &str,
    remote_proxy: Option<EnvironmentProxyLike>,
) -> Result<Option<ResolvedProxy>> {
    resolve_from_store(app, env_uuid, remote_proxy).await.map_err(Error::EnvironmentProxyBlocked)
}

async fn resolve_from_store(
    app: &AppHandle,
    env_uuid: &str,
    remote_proxy: Option<EnvironmentProxyLike>,
) -> std::result::Result<Option<ResolvedProxy>, String> {
    let read = |key| tauri_store::get_store_key_checked(app, key);
    let local_bindings = read(ENVIRONMENT_LOCAL_PROXY_BINDINGS_STORE_KEY)?;
    let lost = proxy::lost_binding(local_bindings.as_ref());
    if let Some(node) = proxy::local_binding(env_uuid, local_bindings)? {
        return proxy::local_node(&node, read(MIHOMO_LOCAL_PROXIES_STORE_KEY)?).map(Some);
    }
    let front = proxy::front_binding(env_uuid, read(ENVIRONMENT_FRONT_PROXY_BINDINGS_STORE_KEY)?)?;
    let exit = remote_proxy.map(proxy::remote_proxy).transpose()?;
    match front {
        Some(front) => proxy::chain(resolve_front(app, &front).await?, exit).map(Some),
        None => {
            if let (None, Some(lost)) = (&exit, lost) {
                refuse_lost_binding(app, env_uuid, &lost).await?;
            }
            Ok(exit.map(|config| ResolvedProxy { config, first_hop: None }))
        }
    }
}

/// 环境马上要直连：先确认它不是 0.0.3 之前丢了本地代理绑定的那一个
async fn refuse_lost_binding(
    app: &AppHandle,
    env_uuid: &str,
    lost: &proxy::LostBinding,
) -> std::result::Result<(), String> {
    let uuid = uuid::Uuid::parse_str(env_uuid).map_err(|_| "环境 UUID 无效".to_string())?;
    let context = app.state::<business::svc_ctx::SvcCtx>();
    let environment =
        business::services::environments::get_environment_service(&context, uuid).await?;
    if lost.may_belong_to(env_uuid, environment.created_at) {
        return Err(format!(
            "旧版本没有存上这个环境创建时选的本地代理（可能是“{}”），已阻止启动，避免暴露真实 IP；请重新选择代理。确实不用代理的话，打开“编辑环境”保存一次即可",
            lost.node_name
        ));
    }
    Ok(())
}

async fn resolve_front(
    app: &AppHandle,
    front: &FrontSelection,
) -> std::result::Result<ResolvedProxy, String> {
    match front.source {
        FrontSource::Local => proxy::local_node(
            &front.key,
            tauri_store::get_store_key_checked(app, MIHOMO_LOCAL_PROXIES_STORE_KEY)?,
        ),
        FrontSource::Remote => {
            let gone = || "选的前置节点已从代理列表里删除，已阻止启动；请重新选择".to_string();
            let uuid = uuid::Uuid::parse_str(&front.key).map_err(|_| gone())?;
            let context = app.state::<business::svc_ctx::SvcCtx>();
            let proxy = business::services::proxies::get_proxy_service(&context, uuid)
                .await
                .map_err(|_| gone())?;
            proxy::remote_front(
                proxy.name,
                EnvironmentProxyLike {
                    host: Some(proxy.host),
                    port: u16::try_from(proxy.port).ok(),
                    proxy_type: Some(proxy.proxy_type),
                    username: proxy.username,
                    password: proxy.password,
                },
            )
        }
    }
}

/// 环境流量的第一跳（没用本地节点和前置节点的返回 None），给运行中监测用
pub(super) async fn first_hop_of(
    app: &AppHandle,
    env_uuid: &str,
) -> std::result::Result<Option<FirstHop>, String> {
    let read = |key| tauri_store::get_store_key_checked(app, key);
    if let Some(node) = proxy::local_binding(env_uuid, read(ENVIRONMENT_LOCAL_PROXY_BINDINGS_STORE_KEY)?)? {
        return Ok(proxy::local_node(&node, read(MIHOMO_LOCAL_PROXIES_STORE_KEY)?)?.first_hop);
    }
    let Some(front) = proxy::front_binding(env_uuid, read(ENVIRONMENT_FRONT_PROXY_BINDINGS_STORE_KEY)?)? else {
        return Ok(None);
    };
    let hop = resolve_front(app, &front).await?.first_hop;
    Ok(hop.map(|hop| FirstHop { chained: true, ..hop }))
}

fn normalize_accounts(accounts: Option<Vec<AccountInfo>>) -> Option<Vec<AccountInfo>> {
    accounts.filter(|items| !items.is_empty())
}

fn normalize_extensions(extensions: Option<Vec<ExtensionInfo>>) -> Option<Vec<ExtensionInfo>> {
    extensions.filter(|items| !items.is_empty())
}

fn normalize_cookies(
    cookies: Option<Vec<self::types::EnvironmentCookieLike>>,
) -> Option<Vec<CookieGroup>> {
    let cookies = cookies?
        .into_iter()
        .map(|item| CookieGroup {
            site: item.site.trim().to_string(),
            cookie_text: item.cookie_text.trim().to_string(),
        })
        .filter(|item| !item.site.is_empty() && !item.cookie_text.is_empty())
        .collect::<Vec<_>>();

    if cookies.is_empty() {
        None
    } else {
        Some(cookies)
    }
}

fn normalize_urls(urls: Option<Vec<self::types::EnvironmentUrlLike>>) -> Option<Vec<String>> {
    let urls = urls?
        .into_iter()
        .map(|item| item.url)
        .map(|url| url.trim().to_string())
        .filter(|url| !url.is_empty())
        .collect::<Vec<_>>();

    if urls.is_empty() { None } else { Some(urls) }
}
