import { describe, expect, it } from "vitest";
import { parseView, readStoredView, VIEW_STORAGE_KEY } from "@/lib/navigation";

describe("移除重复子代理任务页", () => {
  it("旧导航记录自动回到供应商页", () => {
    const previous = localStorage.getItem(VIEW_STORAGE_KEY);
    try {
      expect(parseView("codexEnhancement")).toBeNull();
      localStorage.setItem(VIEW_STORAGE_KEY, "codexEnhancement");
      expect(readStoredView()).toBe("providers");
    } finally {
      if (previous === null) localStorage.removeItem(VIEW_STORAGE_KEY);
      else localStorage.setItem(VIEW_STORAGE_KEY, previous);
    }
  });
});
