use std::borrow::Cow;

use rmcp::{
    handler::server::router::tool::{AsyncTool, ToolBase, ToolRoute, ToolRouter},
    schemars::JsonSchema,
};
use serde::{Deserialize, Serialize};

use crate::{
    domain::environment::EnvironmentStatus,
    local_api::entitys::{
        LocalApiEnvironmentGroup, LocalApiEnvironmentProxy, LocalApiEnvironmentTag,
    },
    mcp::{
        bridge::{LocalApiEnvironmentListFilters, LocalApiListEnvironmentsRequest},
        error::McpToolError,
        server::McpServer,
    },
    services::environment::BatchLaunchResult,
};

pub fn routes() -> Vec<ToolRoute<McpServer>> {
    ToolRouter::new()
        .with_async_tool::<ListEnvironmentsTool>()
        .with_async_tool::<GetEnvironmentTool>()
        .with_async_tool::<StartEnvironmentTool>()
        .with_async_tool::<StopEnvironmentTool>()
        .with_async_tool::<BatchStartEnvironmentsTool>()
        .with_async_tool::<BatchStopEnvironmentsTool>()
        .with_async_tool::<BatchCreateEnvironmentsTool>()
        .with_async_tool::<GetEnvironmentStatusTool>()
        .with_async_tool::<GetEnvironmentCdpEndpointTool>()
        .into_iter()
        .collect()
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct ListEnvironmentsInput {
    pub page: Option<i64>,
    pub page_size: Option<i64>,
    pub keyword: Option<String>,
    pub group_uuid: Option<String>,
    pub tag_uuids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ListEnvironmentsOutput {
    pub items: Vec<EnvironmentSummary>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct EnvironmentIdentityInput {
    pub env_uuid: String,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct BatchEnvironmentIdentityInput {
    pub env_uuids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct EnvironmentSummary {
    pub uuid: String,
    pub name: String,
    pub description: Option<String>,
    pub status: String,
    pub last_opened_at: Option<String>,
    pub group: Option<GroupSummary>,
    pub proxy: Option<ProxySummary>,
    pub tags: Vec<TagSummary>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct GroupSummary {
    pub uuid: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ProxySummary {
    pub uuid: String,
    pub name: String,
    pub host: String,
    pub port: i32,
    pub proxy_type: String,
    pub username: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct TagSummary {
    pub uuid: String,
    pub name: String,
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct EnvironmentActionOutput {
    pub env_uuid: String,
    pub success: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BatchEnvironmentActionOutput {
    pub items: Vec<BatchEnvironmentActionItem>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct BatchEnvironmentActionItem {
    pub env_uuid: String,
    pub success: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct EnvironmentStatusOutput {
    pub env_uuid: String,
    pub status: Option<String>,
    pub running: bool,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct EnvironmentCdpEndpointOutput {
    pub env_uuid: String,
    pub available: bool,
    pub version_url: Option<String>,
    pub list_url: Option<String>,
    pub browser_ws_url: Option<String>,
}

pub(crate) struct ListEnvironmentsTool;
pub(crate) struct GetEnvironmentTool;
pub(crate) struct StartEnvironmentTool;
pub(crate) struct StopEnvironmentTool;
pub(crate) struct BatchStartEnvironmentsTool;
pub(crate) struct BatchStopEnvironmentsTool;
pub(crate) struct GetEnvironmentStatusTool;
pub(crate) struct GetEnvironmentCdpEndpointTool;
pub(crate) struct BatchCreateEnvironmentsTool;

impl ToolBase for ListEnvironmentsTool {
    type Parameter = ListEnvironmentsInput;
    type Output = ListEnvironmentsOutput;
    type Error = McpToolError;

    fn name() -> Cow<'static, str> {
        "mz_list_environments".into()
    }

    fn description() -> Option<Cow<'static, str>> {
        Some("List MZ指纹浏览器 environments with optional filters.".into())
    }
}

impl AsyncTool<McpServer> for ListEnvironmentsTool {
    async fn invoke(
        service: &McpServer,
        param: Self::Parameter,
    ) -> Result<Self::Output, Self::Error> {
        service.require_manage().await?;
        let filters = if param.keyword.is_some()
            || param.group_uuid.is_some()
            || param.tag_uuids.is_some()
        {
            Some(LocalApiEnvironmentListFilters {
                keyword: param.keyword.map(normalize_non_empty),
                group_uuid: param.group_uuid.map(normalize_non_empty),
                tag_uuids: param.tag_uuids.map(|values| {
                    values.into_iter().map(normalize_non_empty).filter(|v| !v.is_empty()).collect()
                }),
            })
        } else {
            None
        };

        let response = service
            .bridge()
            .list_environments(LocalApiListEnvironmentsRequest {
                page: param.page.unwrap_or(1),
                page_size: param.page_size.unwrap_or(20),
                filters,
            })
            .await?;

        Ok(ListEnvironmentsOutput {
            items: response.items.into_iter().map(map_environment_detail).collect(),
            total: response.total,
            page: response.page,
            page_size: response.page_size,
        })
    }
}

impl ToolBase for GetEnvironmentTool {
    type Parameter = EnvironmentIdentityInput;
    type Output = EnvironmentSummary;
    type Error = McpToolError;

    fn name() -> Cow<'static, str> {
        "mz_get_environment".into()
    }

    fn description() -> Option<Cow<'static, str>> {
        Some("Get a MZ指纹浏览器 environment by UUID.".into())
    }
}

impl AsyncTool<McpServer> for GetEnvironmentTool {
    async fn invoke(
        service: &McpServer,
        param: Self::Parameter,
    ) -> Result<Self::Output, Self::Error> {
        service.require_manage().await?;
        if param.env_uuid.trim().is_empty() {
            return Err(McpToolError::invalid_params("env_uuid is required"));
        }

        let detail = service.bridge().get_environment(param.env_uuid.trim()).await?;
        Ok(map_environment_detail(detail))
    }
}

impl ToolBase for StartEnvironmentTool {
    type Parameter = EnvironmentIdentityInput;
    type Output = EnvironmentActionOutput;
    type Error = McpToolError;

    fn name() -> Cow<'static, str> {
        "mz_start_environment".into()
    }

    fn description() -> Option<Cow<'static, str>> {
        Some("Start a MZ指纹浏览器 environment by UUID.".into())
    }
}

impl AsyncTool<McpServer> for StartEnvironmentTool {
    async fn invoke(
        service: &McpServer,
        param: Self::Parameter,
    ) -> Result<Self::Output, Self::Error> {
        service.require_manage().await?;
        let env_uuid = require_env_uuid(&param.env_uuid)?;
        let result = service.bridge().start_environment(&env_uuid).await?;
        Ok(EnvironmentActionOutput {
            env_uuid: result.env_uuid,
            success: result.success,
        })
    }
}

impl ToolBase for StopEnvironmentTool {
    type Parameter = EnvironmentIdentityInput;
    type Output = EnvironmentActionOutput;
    type Error = McpToolError;

    fn name() -> Cow<'static, str> {
        "mz_stop_environment".into()
    }

    fn description() -> Option<Cow<'static, str>> {
        Some("Stop a MZ指纹浏览器 environment by UUID.".into())
    }
}

impl AsyncTool<McpServer> for StopEnvironmentTool {
    async fn invoke(
        service: &McpServer,
        param: Self::Parameter,
    ) -> Result<Self::Output, Self::Error> {
        service.require_manage().await?;
        let env_uuid = require_env_uuid(&param.env_uuid)?;
        let result = service.bridge().stop_environment(&env_uuid).await?;
        Ok(EnvironmentActionOutput {
            env_uuid: result.env_uuid,
            success: result.success,
        })
    }
}

impl ToolBase for BatchStartEnvironmentsTool {
    type Parameter = BatchEnvironmentIdentityInput;
    type Output = BatchEnvironmentActionOutput;
    type Error = McpToolError;

    fn name() -> Cow<'static, str> {
        "mz_batch_start_environments".into()
    }

    fn description() -> Option<Cow<'static, str>> {
        Some("Start multiple MZ指纹浏览器 environments by UUID.".into())
    }
}

impl AsyncTool<McpServer> for BatchStartEnvironmentsTool {
    async fn invoke(
        service: &McpServer,
        param: Self::Parameter,
    ) -> Result<Self::Output, Self::Error> {
        service.require_manage().await?;
        let env_uuids = require_env_uuids(param.env_uuids)?;
        let items = service
            .bridge()
            .batch_start_environments(env_uuids)
            .await?
            .into_iter()
            .map(map_batch_result)
            .collect();

        Ok(BatchEnvironmentActionOutput { items })
    }
}

impl ToolBase for BatchStopEnvironmentsTool {
    type Parameter = BatchEnvironmentIdentityInput;
    type Output = BatchEnvironmentActionOutput;
    type Error = McpToolError;

    fn name() -> Cow<'static, str> {
        "mz_batch_stop_environments".into()
    }

    fn description() -> Option<Cow<'static, str>> {
        Some("Stop multiple MZ指纹浏览器 environments by UUID.".into())
    }
}

impl AsyncTool<McpServer> for BatchStopEnvironmentsTool {
    async fn invoke(
        service: &McpServer,
        param: Self::Parameter,
    ) -> Result<Self::Output, Self::Error> {
        service.require_manage().await?;
        let env_uuids = require_env_uuids(param.env_uuids)?;
        let items = service
            .bridge()
            .batch_stop_environments(env_uuids)
            .await?
            .into_iter()
            .map(map_batch_result)
            .collect();

        Ok(BatchEnvironmentActionOutput { items })
    }
}

impl ToolBase for GetEnvironmentStatusTool {
    type Parameter = EnvironmentIdentityInput;
    type Output = EnvironmentStatusOutput;
    type Error = McpToolError;

    fn name() -> Cow<'static, str> {
        "mz_get_environment_status".into()
    }

    fn description() -> Option<Cow<'static, str>> {
        Some("Get the runtime status of a MZ指纹浏览器 environment.".into())
    }
}

impl AsyncTool<McpServer> for GetEnvironmentStatusTool {
    async fn invoke(
        service: &McpServer,
        param: Self::Parameter,
    ) -> Result<Self::Output, Self::Error> {
        service.require_manage().await?;
        let env_uuid = require_env_uuid(&param.env_uuid)?;
        let status = service.bridge().get_environment_status(&env_uuid).await?;

        Ok(EnvironmentStatusOutput {
            env_uuid,
            running: matches!(status, Some(EnvironmentStatus::Running)),
            status: status.map(environment_status_to_string),
        })
    }
}

impl ToolBase for GetEnvironmentCdpEndpointTool {
    type Parameter = EnvironmentIdentityInput;
    type Output = EnvironmentCdpEndpointOutput;
    type Error = McpToolError;

    fn name() -> Cow<'static, str> {
        "mz_get_environment_cdp_endpoint".into()
    }

    fn description() -> Option<Cow<'static, str>> {
        Some("Get the CDP endpoint of a running, authorized MZ指纹浏览器 environment. Needs full page access: the endpoint gives complete control of the browser.".into())
    }
}

impl AsyncTool<McpServer> for GetEnvironmentCdpEndpointTool {
    async fn invoke(
        service: &McpServer,
        param: Self::Parameter,
    ) -> Result<Self::Output, Self::Error> {
        service.require_manage().await?;
        service.require_full_access().await?;
        let env_uuid = require_env_uuid(&param.env_uuid)?;
        service.require_environment(&env_uuid).await?;
        let endpoint = service.bridge().get_environment_cdp_endpoint(&env_uuid).await?;

        Ok(EnvironmentCdpEndpointOutput {
            env_uuid,
            available: endpoint.is_some(),
            version_url: endpoint.as_ref().map(|item| item.version_url.clone()),
            list_url: endpoint.as_ref().map(|item| item.list_url.clone()),
            browser_ws_url: endpoint.and_then(|item| item.browser_ws_url),
        })
    }
}

fn map_environment_detail(
    detail: crate::local_api::entitys::LocalApiEnvironmentDetailResponse,
) -> EnvironmentSummary {
    EnvironmentSummary {
        uuid: detail.environment.uuid,
        name: detail.environment.name,
        description: detail.environment.description,
        status: detail.environment.status,
        last_opened_at: detail.environment.last_opened_at,
        group: detail.group.map(map_group),
        proxy: detail.proxy.map(map_proxy),
        tags: detail.tags.into_iter().map(map_tag).collect(),
    }
}

fn map_group(group: LocalApiEnvironmentGroup) -> GroupSummary {
    GroupSummary {
        uuid: group.uuid,
        name: group.name,
    }
}

fn map_proxy(proxy: LocalApiEnvironmentProxy) -> ProxySummary {
    ProxySummary {
        uuid: proxy.uuid,
        name: proxy.name,
        host: proxy.host,
        port: proxy.port,
        proxy_type: proxy.proxy_type,
        username: proxy.username,
    }
}

fn map_tag(tag: LocalApiEnvironmentTag) -> TagSummary {
    TagSummary {
        uuid: tag.uuid,
        name: tag.name,
        color: tag.color,
    }
}

fn map_batch_result(result: BatchLaunchResult) -> BatchEnvironmentActionItem {
    BatchEnvironmentActionItem {
        env_uuid: result.env_uuid,
        success: result.success,
        error: result.error,
    }
}

fn environment_status_to_string(status: EnvironmentStatus) -> String {
    match status {
        EnvironmentStatus::Verifying => "verifying",
        EnvironmentStatus::Downloading => "downloading",
        EnvironmentStatus::Extracting => "extracting",
        EnvironmentStatus::Ready => "ready",
        EnvironmentStatus::Initializing => "initializing",
        EnvironmentStatus::Starting => "starting",
        EnvironmentStatus::Running => "running",
        EnvironmentStatus::Stopping => "stopping",
        EnvironmentStatus::Stopped => "stopped",
        EnvironmentStatus::Error => "error",
    }
    .to_string()
}

fn require_env_uuid(value: &str) -> Result<String, McpToolError> {
    let env_uuid = value.trim();
    if env_uuid.is_empty() {
        Err(McpToolError::invalid_params("env_uuid is required"))
    } else {
        Ok(env_uuid.to_string())
    }
}

fn require_env_uuids(values: Vec<String>) -> Result<Vec<String>, McpToolError> {
    let env_uuids = values
        .into_iter()
        .map(normalize_non_empty)
        .filter(|item| !item.is_empty())
        .collect::<Vec<_>>();

    if env_uuids.is_empty() {
        Err(McpToolError::invalid_params(
            "env_uuids must contain at least one item",
        ))
    } else {
        Ok(env_uuids)
    }
}

fn normalize_non_empty(value: String) -> String {
    value.trim().to_string()
}

/// 一次最多创建的环境数，和新建页的数量选择器一致
pub(crate) const MAX_BATCH_CREATE: u32 = 25;

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct BatchCreateEnvironmentsInput {
    /// How many environments to create, 1 to 25. Each one gets its own randomly drawn device fingerprint
    /// (GPU, cores, memory, screen, fonts), so the environments of one batch do not share a fingerprint.
    pub count: u32,
    /// Name prefix. With more than one environment the names become prefix_1, prefix_2, ...
    pub name_prefix: Option<String>,
    pub group_uuid: Option<String>,
    pub tag_uuids: Option<Vec<String>>,
    /// Proxies assigned in order, one per environment.
    pub proxy_uuids: Option<Vec<String>>,
    /// Create even if there are fewer proxies than environments; the extra environments get no proxy.
    /// Without it such a request is refused.
    #[serde(default)]
    pub allow_fewer_proxies: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BatchCreatedEnvironment {
    pub uuid: String,
    pub name: String,
    pub proxy_uuid: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct BatchCreateEnvironmentsOutput {
    pub items: Vec<BatchCreatedEnvironment>,
}

fn validate_batch_create(input: &BatchCreateEnvironmentsInput) -> Result<(), McpToolError> {
    if input.count == 0 || input.count > MAX_BATCH_CREATE {
        return Err(McpToolError::invalid_params(format!(
            "count must be from 1 to {MAX_BATCH_CREATE}"
        )));
    }
    let proxies = input.proxy_uuids.as_ref().map_or(0, Vec::len) as u32;
    if proxies > 0 && proxies < input.count && !input.allow_fewer_proxies {
        return Err(McpToolError::invalid_params(format!(
            "Only {proxies} proxies for {} environments; {} would have no proxy. Pass allow_fewer_proxies=true to create them anyway, or provide more proxies.",
            input.count,
            input.count - proxies
        )));
    }
    Ok(())
}

impl ToolBase for BatchCreateEnvironmentsTool {
    type Parameter = BatchCreateEnvironmentsInput;
    type Output = BatchCreateEnvironmentsOutput;
    type Error = McpToolError;

    fn name() -> Cow<'static, str> {
        "mz_batch_create_environments".into()
    }

    fn description() -> Option<Cow<'static, str>> {
        Some("Create up to 25 environments at once with default settings. Each environment gets its own random device fingerprint; proxies are assigned in order, one per environment. They are authorized for the HTTP API automatically.".into())
    }
}

impl AsyncTool<McpServer> for BatchCreateEnvironmentsTool {
    async fn invoke(
        service: &McpServer,
        param: Self::Parameter,
    ) -> Result<Self::Output, Self::Error> {
        service.require_manage().await?;
        validate_batch_create(&param)?;
        // 设备指纹在前端生成（设备样本库、字体、UA），所以交给主窗口创建
        let reply = crate::mcp::rpa_bridge::call(
            "createEnvironments",
            serde_json::json!({
                "count": param.count,
                "namePrefix": param.name_prefix,
                "groupUuid": param.group_uuid,
                "tagUuids": param.tag_uuids,
                "proxyUuids": param.proxy_uuids,
                "allowFewerProxies": param.allow_fewer_proxies,
            }),
        )
        .await?;
        let output: BatchCreateEnvironmentsOutput = serde_json::from_value(reply)
            .map_err(|error| McpToolError::internal(format!("Unexpected reply from the app: {error}")))?;
        let created: Vec<String> = output.items.iter().map(|item| item.uuid.clone()).collect();
        service.authorize_created(&created);
        Ok(output)
    }
}

#[cfg(test)]
mod batch_create_tests {
    use super::*;

    fn input(count: u32, proxies: usize, allow: bool) -> BatchCreateEnvironmentsInput {
        BatchCreateEnvironmentsInput {
            count,
            proxy_uuids: (proxies > 0).then(|| (0..proxies).map(|i| format!("p{i}")).collect()),
            allow_fewer_proxies: allow,
            ..Default::default()
        }
    }

    #[test]
    fn count_must_be_within_the_batch_limit() {
        assert!(validate_batch_create(&input(0, 0, false)).is_err());
        assert!(validate_batch_create(&input(26, 0, false)).is_err());
        assert!(validate_batch_create(&input(1, 0, false)).is_ok());
        assert!(validate_batch_create(&input(25, 0, false)).is_ok());
    }

    #[test]
    fn fewer_proxies_than_environments_needs_explicit_consent() {
        let refused = validate_batch_create(&input(5, 2, false)).unwrap_err();
        assert!(matches!(refused, McpToolError::InvalidParams(ref m) if m.contains("3 would have no proxy")));
        assert!(validate_batch_create(&input(5, 2, true)).is_ok());
        // 没选代理、代理够用都不算缺
        assert!(validate_batch_create(&input(5, 0, false)).is_ok());
        assert!(validate_batch_create(&input(5, 5, false)).is_ok());
        assert!(validate_batch_create(&input(5, 7, false)).is_ok());
    }
}
