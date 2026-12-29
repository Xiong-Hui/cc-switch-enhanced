import { invoke } from "@tauri-apps/api/core";
/** 命令只传供应商 ID，任何页面均不接收供应商密钥。 */
export const call = <T = unknown>(
  action: string,
  args: Record<string, unknown> = {},
) => invoke<T>("enhancement", { action, args });
export interface Policy {
  enabled: boolean;
  worker: boolean;
  model: string;
  effort: string;
  maxWorkers: number;
  allowWrite: boolean;
  taskTimeout: number;
  folding: boolean;
  targetRuns: number;
  keepRecent: number;
  minimumGain: number;
  foldWorkers: boolean;
  maxRequests: number;
  reserved: number;
  queueTimeout: number;
}
export interface Settings {
  enabled: boolean;
  appServer: boolean;
  executable: string;
  maxWorkers: number;
  maxInstances: number;
  perInstance: number;
  idleMinutes: number;
  startTimeout: number;
  workspaces: string[];
}
export interface Config {
  defaults: Policy;
  config: {
    settings: Settings;
    providers: Record<string, Policy>;
  };
  providers: {
    id: string;
    name: string;
    model: string;
    models: string[];
    enabled: boolean;
  }[];
  port: number;
  registered: boolean;
  codex?: { available: boolean; path: string | null };
}
