import { http, HttpResponse } from "msw";
import type { Config } from "@/extensions/codex-enhancement/api";

/** 供应商表单会直接读取两项功能，通用测试默认全部关闭且不产生任务。 */
const config: Config = {
  defaults: {
    enabled: false,
    worker: false,
    model: "",
    effort: "",
    maxWorkers: 3,
    allowWrite: false,
    taskTimeout: 1800,
    folding: false,
    targetRuns: 80,
    keepRecent: 16,
    minimumGain: 6,
    foldWorkers: true,
    maxRequests: 10,
    reserved: 1,
    queueTimeout: 300,
  },
  config: {
    settings: {
      enabled: false,
      appServer: true,
      executable: "",
      maxWorkers: 64,
      maxInstances: 4,
      perInstance: 3,
      idleMinutes: 15,
      startTimeout: 30,
      workspaces: [],
    },
    providers: {},
  },
  providers: [],
  port: 15722,
  registered: false,
};
export const enhancementHandlers = [
  http.post("http://tauri.local/enhancement", async ({ request }) => {
    const { action } = (await request.json()) as { action?: string };
    return action === "get_settings"
      ? HttpResponse.json(config)
      : HttpResponse.json("此测试未配置增强操作", { status: 400 });
  }),
];
