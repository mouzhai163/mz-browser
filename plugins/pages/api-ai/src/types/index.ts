export interface McpConfigSnapshot {
  enabled: boolean;
  running: boolean;
  endpoint: string;
  healthUrl: string;
  authenticationRequired: boolean;
  allowedEnvironmentUuids: string[];
  /** 通过 HTTP 接口创建的环境，自动授权 */
  createdEnvironmentUuids: string[];
  pageToolsEnabled: boolean;
  manageToolsEnabled: boolean;
  actToolsEnabled: boolean;
  fullPageAccessEnabled: boolean;
  autoStart: boolean;
}

export interface UpdateMcpConfigRequest {
  enabled?: boolean;
  allowedEnvironmentUuids?: string[];
  revokedCreatedEnvironmentUuids?: string[];
  pageToolsEnabled?: boolean;
  manageToolsEnabled?: boolean;
  actToolsEnabled?: boolean;
  fullPageAccessEnabled?: boolean;
  autoStart?: boolean;
}
