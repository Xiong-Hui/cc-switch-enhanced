import { useRef } from "react";
import {
  act,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  Editor,
  ProviderPanel,
  type PolicyEditorActions,
} from "@/extensions/codex-enhancement/PolicyEditor";
import { saveProviderFeatures } from "@/extensions/codex-enhancement/providerSave";
import type { Config, Policy } from "@/extensions/codex-enhancement/api";

const mock = vi.hoisted(() => ({
  invoke: vi.fn(),
  save: vi.fn(),
  toast: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke: mock.invoke }));
vi.mock("@/lib/toast", () => ({ toast: { error: mock.toast } }));

const policy: Policy = {
  enabled: true,
  worker: true,
  model: "",
  effort: "",
  maxWorkers: 3,
  allowWrite: false,
  taskTimeout: 1800,
  folding: true,
  targetRuns: 80,
  keepRecent: 16,
  minimumGain: 6,
  foldWorkers: true,
  maxRequests: 10,
  reserved: 1,
  queueTimeout: 300,
};
const config: Config = {
  defaults: policy,
  config: {
    settings: {
      enabled: true,
      appServer: true,
      executable: "",
      maxWorkers: 3,
      maxInstances: 4,
      perInstance: 3,
      idleMinutes: 15,
      startTimeout: 30,
      workspaces: [],
    },
    providers: { p1: policy },
  },
  providers: [
    {
      id: "p1",
      name: "测试供应商",
      model: "test-model",
      models: ["test-model"],
      enabled: true,
    },
  ],
  port: 15722,
  registered: true,
};

/** 模拟供应商页面唯一保存入口，功能区只提供草稿。 */
function Harness({
  data = config,
  panel = false,
}: {
  data?: Config;
  panel?: boolean;
}) {
  const editor = useRef<PolicyEditorActions>(null);
  return (
    <form
      onSubmit={async (e) => {
        e.preventDefault();
        try {
          await saveProviderFeatures(
            mock.save,
            editor.current?.readPolicy(),
            "p1",
          );
        } catch {
          /* 页面保持打开，便于修正和重试。 */
        }
      }}
    >
      {panel ? (
        <ProviderPanel id="p1" actionsRef={editor} />
      ) : (
        <Editor data={data} id="p1" actionsRef={editor} />
      )}
      <button type="submit">保存</button>
    </form>
  );
}
beforeEach(() => {
  mock.invoke.mockReset();
  mock.save.mockReset();
  mock.toast.mockReset();
  mock.invoke.mockImplementation(async (_command, { action }) =>
    action === "get_settings" ? config : true,
  );
  mock.save.mockResolvedValue(undefined);
});

describe("供应商功能使用页面统一保存", () => {
  it("切换供应商后忽略旧页面较晚返回的功能配置", async () => {
    let first!: (value: Config) => void;
    let second!: (value: Config) => void;
    mock.invoke.mockReturnValueOnce(
      new Promise<Config>((resolve) => {
        first = resolve;
      }),
    );
    mock.invoke.mockReturnValueOnce(
      new Promise<Config>((resolve) => {
        second = resolve;
      }),
    );
    const view = render(<ProviderPanel id="p1" />);
    view.rerender(<ProviderPanel id="p2" />);
    const latest = {
      ...config,
      config: {
        ...config.config,
        providers: { p2: { ...policy, targetRuns: 100 } },
      },
    };
    await act(async () => second(latest));
    expect(screen.getByRole("spinbutton", { name: "触发段数" })).toHaveValue(
      100,
    );
    await act(async () => first(config));
    expect(screen.getByRole("spinbutton", { name: "触发段数" })).toHaveValue(
      100,
    );
  });
  it("保留两项平铺功能，删除独立保存和写入授权按钮", () => {
    render(<Harness />);
    expect(screen.getByRole("switch", { name: "会话折叠" })).toBeChecked();
    expect(screen.getByRole("switch", { name: "虚拟子代理" })).toBeChecked();
    expect(screen.getByRole("combobox", { name: "默认模型" })).toHaveValue("");
    expect(screen.getByRole("combobox", { name: "推理强度" })).toHaveValue("");
    expect(screen.getAllByRole("button", { name: "保存" })).toHaveLength(1);
    expect(screen.queryByRole("button", { name: "保存功能配置" })).toBeNull();
    expect(screen.queryByRole("switch", { name: "允许写入" })).toBeNull();
    expect(screen.queryByText("由 Codex 管理")).toBeNull();
    expect(screen.queryByText("文件权限")).toBeNull();
    expect(screen.queryByText(/随页面.*保存.*一起提交/)).toBeNull();
    expect(mock.invoke).not.toHaveBeenCalled();
  });
  it.each([
    [false, false],
    [true, false],
    [false, true],
    [true, true],
  ])("折叠 %s、子代理 %s 独立显示参数", (folding, worker) => {
    render(
      <Harness
        data={{
          ...config,
          config: {
            ...config.config,
            providers: { p1: { ...policy, folding, worker } },
          },
        }}
      />,
    );
    expect(!!screen.queryByRole("spinbutton", { name: "触发段数" })).toBe(
      folding,
    );
    expect(!!screen.queryByLabelText("默认模型")).toBe(worker);
  });
  it("只编辑然后取消不持久化", () => {
    const view = render(<Harness />);
    fireEvent.click(screen.getByRole("switch", { name: "虚拟子代理" }));
    fireEvent.change(screen.getByRole("spinbutton", { name: "触发段数" }), {
      target: { value: "90" },
    });
    view.unmount();
    expect(mock.invoke).not.toHaveBeenCalled();
    expect(mock.save).not.toHaveBeenCalled();
  });
  it("页面保存同时提交功能开关，并保留隐藏配置", async () => {
    const custom = {
      ...policy,
      model: "custom-model",
      effort: "high",
      maxRequests: 17,
      reserved: 2,
    };
    render(
      <Harness
        data={{
          ...config,
          config: { ...config.config, providers: { p1: custom } },
        }}
      />,
    );
    fireEvent.click(screen.getByRole("switch", { name: "会话折叠" }));
    fireEvent.click(screen.getByRole("switch", { name: "虚拟子代理" }));
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() =>
      expect(mock.invoke).toHaveBeenCalledWith("enhancement", {
        action: "save_provider_policy",
        args: {
          id: "p1",
          policy: { ...custom, enabled: false, folding: false, worker: false },
        },
      }),
    );
    expect(mock.save.mock.invocationCallOrder[0]).toBeLessThan(
      mock.invoke.mock.invocationCallOrder[0],
    );
  });
  it("手动模型和强度在统一保存时规范化", async () => {
    render(<Harness />);
    fireEvent.change(screen.getByLabelText("默认模型"), {
      target: { value: "__manual__" },
    });
    fireEvent.change(screen.getByLabelText("模型名称"), {
      target: { value: " custom-model " },
    });
    fireEvent.change(screen.getByLabelText("推理强度"), {
      target: { value: "high" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() =>
      expect(mock.invoke).toHaveBeenCalledWith("enhancement", {
        action: "save_provider_policy",
        args: {
          id: "p1",
          policy: { ...policy, model: "custom-model", effort: "high" },
        },
      }),
    );
  });
  it("非法折叠参数阻止供应商与功能保存", async () => {
    render(<Harness />);
    fireEvent.change(screen.getByRole("spinbutton", { name: "触发段数" }), {
      target: { value: "16" },
    });
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    expect(await screen.findByText("功能配置未保存")).toBeVisible();
    expect(mock.save).not.toHaveBeenCalled();
    expect(mock.invoke).not.toHaveBeenCalled();
  });
  it("供应商保存失败时不提交功能配置", async () => {
    mock.save.mockRejectedValueOnce(new Error("主配置失败"));
    render(<Harness />);
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(mock.save).toHaveBeenCalledOnce());
    expect(mock.invoke).not.toHaveBeenCalled();
  });
  it("功能保存失败明确提示部分保存，可在原页面重试", async () => {
    mock.invoke.mockRejectedValueOnce(new Error("功能数据库失败"));
    render(<Harness />);
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() =>
      expect(mock.toast).toHaveBeenCalledWith(
        expect.stringContaining("供应商已保存"),
        expect.anything(),
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(mock.invoke).toHaveBeenCalledTimes(2));
  });
  it("功能尚未加载且未编辑时只保存主配置，不覆盖既有功能", async () => {
    let resolve!: (value: Config) => void;
    mock.invoke.mockReturnValueOnce(
      new Promise<Config>((r) => {
        resolve = r;
      }),
    );
    render(<Harness panel />);
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(mock.save).toHaveBeenCalledOnce());
    expect(mock.invoke).toHaveBeenCalledTimes(1);
    await act(async () => resolve(config));
    fireEvent.click(screen.getByRole("button", { name: "保存" }));
    await waitFor(() => expect(mock.save).toHaveBeenCalledTimes(2));
    expect(mock.invoke).toHaveBeenCalledWith("enhancement", {
      action: "save_provider_policy",
      args: { id: "p1", policy },
    });
  });
});
