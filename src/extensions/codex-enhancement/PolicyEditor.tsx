import {
  useCallback,
  useEffect,
  useId,
  useState,
  useRef,
  useImperativeHandle,
  type Ref,
} from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Notice } from "@/components/ui/notice";
import {
  SettingsCard,
  SettingsRow,
  SettingsSwitchRow,
} from "@/components/settings/SettingsLayout";
import { call, type Config, type Policy } from "./api";
import { Select } from "./components";

/** 外层供应商保存前读取并校验当前草稿，编辑过程不写入数据库。 */
export interface PolicyEditorActions {
  readPolicy: () => Policy | undefined;
}

/** 两项功能独立启停，隐藏的运行参数保留原值，避免简化界面时覆盖已有配置。 */
export function Editor({
  data,
  id,
  actionsRef,
}: {
  data: Config;
  id: string;
  actionsRef?: Ref<PolicyEditorActions>;
}) {
  const base = data.config.providers[id] ?? data.defaults;
  const [p, set] = useState(base);
  const busy = false;
  const [error, setError] = useState("");
  const [manualModel, setManualModel] = useState(false);
  const listId = useId();
  useEffect(() => {
    set(base);
    setManualModel(false);
  }, [base]);
  const items = data.providers.find((v) => v.id === id)?.models ?? [];
  const models = [...new Set([...items, ...(p.model ? [p.model] : [])])];
  const numeric = (
    key: keyof Policy,
    label: string,
    help: string,
    max: number,
  ) => (
    <SettingsRow
      label={label}
      help={{ title: label, body: help }}
      control={
        <Input
          aria-label={label}
          type="number"
          min={1}
          max={max}
          disabled={busy}
          className="w-28"
          value={Number.isNaN(Number(p[key])) ? "" : Number(p[key])}
          onChange={(e) => set({ ...p, [key]: e.target.valueAsNumber })}
        />
      }
    />
  );
  function readPolicy(): Policy {
    const valid =
      Number.isInteger(p.targetRuns) &&
      Number.isInteger(p.keepRecent) &&
      p.targetRuns > p.keepRecent &&
      p.keepRecent > 0 &&
      p.targetRuns <= 100000 &&
      Number.isInteger(p.minimumGain) &&
      p.minimumGain > 0 &&
      Number.isInteger(p.maxWorkers) &&
      p.maxWorkers >= 1 &&
      p.maxWorkers <= 64 &&
      Number.isInteger(p.queueTimeout) &&
      p.queueTimeout >= 1 &&
      p.queueTimeout <= 3600 &&
      p.model.trim().length < 256 &&
      (!manualModel || !!p.model.trim());
    if (!valid) {
      const message =
        "请检查功能配置，触发段数必须大于保留最近轮次，手动模型名称不能为空，数值必须在允许范围内。";
      setError(message);
      throw new Error(message);
    }
    setError("");
    return { ...p, model: p.model.trim(), enabled: p.worker || p.folding };
  }
  useImperativeHandle(actionsRef, () => ({ readPolicy }));
  return (
    <div className="space-y-4">
      <SettingsCard>
        <SettingsSwitchRow
          label="会话折叠"
          checked={p.folding}
          disabled={busy}
          onCheckedChange={(folding) => set({ ...p, folding })}
          description="整理历史工具调用并复用已折叠前缀，不修改本地对话。发生新折叠时可能影响部分缓存。"
        />
        {p.folding && (
          <>
            {numeric(
              "targetRuns",
              "触发段数",
              "历史工具调用段数超过该值时尝试折叠，默认 80。",
              100000,
            )}
            {numeric(
              "keepRecent",
              "保留最近轮次",
              "最近这些完整工具轮次保持原样，默认 16。",
              99999,
            )}
            {numeric(
              "minimumGain",
              "最小折叠收益",
              "至少减少指定段数才执行折叠，默认 6，不代表 Token 或费用减少量。",
              100000,
            )}
            <SettingsSwitchRow
              label="应用于虚拟子代理"
              checked={p.foldWorkers}
              disabled={busy}
              onCheckedChange={(foldWorkers) => set({ ...p, foldWorkers })}
              help={{
                title: "子代理请求折叠",
                body: "虚拟子代理开启后，同时处理该供应商下子代理的完整历史请求。",
              }}
            />
          </>
        )}
      </SettingsCard>
      <SettingsCard>
        <SettingsSwitchRow
          label="虚拟子代理"
          checked={p.worker}
          disabled={busy}
          onCheckedChange={(worker) => set({ ...p, worker })}
          description="在 Codex 中创建独立原生子对话，目录自动跟随当前项目。"
        />
        {p.worker && (
          <>
            <SettingsRow
              label="默认模型"
              help={{
                title: "自动跟随当前对话",
                body: "创建任务时继承本次对话模型，也可选择或手动填写其他模型。无法取得当前模型时明确提示，不会静默换用供应商默认模型。",
              }}
              control={
                <Select
                  aria-label="默认模型"
                  disabled={busy}
                  className="w-60 max-w-[40vw]"
                  value={manualModel ? "__manual__" : p.model}
                  onChange={(e) => {
                    const manual = e.target.value === "__manual__";
                    setManualModel(manual);
                    if (!manual) set({ ...p, model: e.target.value });
                  }}
                >
                  <option value="">自动 · 跟随当前对话</option>
                  {models.map((model) => (
                    <option key={model} value={model}>
                      {model}
                    </option>
                  ))}
                  <option value="__manual__">手动填写模型名称…</option>
                </Select>
              }
            >
              {manualModel && (
                <Input
                  id={listId}
                  aria-label="模型名称"
                  disabled={busy}
                  value={p.model}
                  placeholder="填写供应商支持的模型名称"
                  onChange={(e) => set({ ...p, model: e.target.value })}
                />
              )}
            </SettingsRow>
            <SettingsRow
              label="推理强度"
              help={{
                title: "自动跟随当前对话",
                body: "创建或继续任务时继承本次对话强度，也可固定档位。自动继承失败时会提示，不强制设为中。",
              }}
              control={
                <Select
                  aria-label="推理强度"
                  disabled={busy}
                  className="w-60 max-w-[40vw]"
                  value={p.effort}
                  onChange={(e) => set({ ...p, effort: e.target.value })}
                >
                  {[
                    ["", "自动 · 跟随当前对话"],
                    ["none", "关闭推理 · none"],
                    ["minimal", "最低 · minimal"],
                    ["low", "低 · low"],
                    ["medium", "中 · medium"],
                    ["high", "高 · high"],
                    ["xhigh", "极高 · xhigh"],
                  ].map(([value, label]) => (
                    <option key={value} value={value}>
                      {label}
                    </option>
                  ))}
                </Select>
              }
            />
            {numeric(
              "maxWorkers",
              "子对话请求并发",
              "此供应商同时处理的子对话模型请求数，默认 3。超出后排队，不限制原生对话总数。文件并发修改由 Codex 和用户协调。",
              64,
            )}
            {numeric(
              "queueTimeout",
              "排队超时（秒）",
              "等待执行资源的最长时间，默认 300 秒。",
              3600,
            )}
          </>
        )}
      </SettingsCard>
      {error && (
        <Notice tone="danger" title="功能配置未保存">
          {error}
        </Notice>
      )}
    </div>
  );
}

/** 与供应商原有高级选项同级，不再增加总开关或嵌套折叠层级。 */
export function ProviderPanel({
  id,
  actionsRef,
}: {
  id?: string;
  actionsRef?: Ref<PolicyEditorActions>;
}) {
  const editor = useRef<PolicyEditorActions>(null);
  const [data, setData] = useState<Config>();
  const [error, setError] = useState("");
  const loadGeneration = useRef(0);
  const reload = useCallback(() => {
    if (!id) return;
    const generation = ++loadGeneration.current;
    void call<Config>("get_settings")
      .then((v) => {
        // 切换供应商或重试后，旧请求不能覆盖新页面的草稿来源。
        if (generation !== loadGeneration.current) return;
        setData(v);
        setError("");
      })
      .catch((e) => {
        if (generation === loadGeneration.current) setError(String(e));
      });
  }, [id]);
  useEffect(() => {
    setData(undefined);
    setError("");
    reload();
    return () => {
      loadGeneration.current += 1;
    };
  }, [reload]);
  useImperativeHandle(actionsRef, () => ({
    readPolicy: () => {
      if (!id) return undefined;
      // 功能区尚未加载时无法编辑，主配置仍可保存，既有功能策略保持原样。
      if (!data || !editor.current) return undefined;
      return editor.current.readPolicy();
    },
  }));
  if (!id)
    return (
      <div className="space-y-3">
        <SettingsCard>
          <SettingsSwitchRow
            label="会话折叠"
            checked={false}
            disabled
            onCheckedChange={() => {}}
          />
        </SettingsCard>
        <SettingsCard>
          <SettingsSwitchRow
            label="虚拟子代理"
            checked={false}
            disabled
            onCheckedChange={() => {}}
          />
        </SettingsCard>
        <p className="text-caption text-fg-3">
          请先保存新供应商，再配置这两项功能。
        </p>
      </div>
    );
  if (error)
    return (
      <Notice
        tone="danger"
        title="加载供应商功能配置失败"
        actions={
          <Button
            type="button"
            variant="neutral"
            size="compact"
            onClick={reload}
          >
            重试
          </Button>
        }
      >
        {error}
      </Notice>
    );
  return data ? (
    <Editor key={id} id={id} data={data} actionsRef={editor} />
  ) : (
    <p className="text-caption text-fg-3">正在加载供应商功能配置…</p>
  );
}
