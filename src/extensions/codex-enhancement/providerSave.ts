import { call, type Policy } from "./api";
import { toast } from "@/lib/toast";

/** 主配置保存成功后再关联功能配置，任何一步失败都由调用方保留编辑页面。 */
export async function saveProviderFeatures(
  saveProvider: () => Promise<void>,
  policy: Policy | undefined,
  providerId: string,
) {
  await saveProvider();
  if (!policy) return;
  try {
    await call("save_provider_policy", { id: providerId, policy });
  } catch (error) {
    // 两个数据库分开存储，明确提示部分保存，允许用户重试，避免误报全部成功。
    toast.error("供应商已保存，功能配置保存失败，请保留页面并重试。", {
      description: String(error),
    });
    throw error;
  }
}
