//! 为原生子对话准备初始设置并保存交接记录，业务执行和权限管理由 Codex 接手。
use super::*;
#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct Task {
    /// 执行归属固定为 Codex 原生会话，CC Switch 不维护业务执行状态。
    #[serde(default)]
    pub engine: String,
    pub id: String,
    pub worker_id: String,
    pub provider_id: String,
    pub model: String,
    pub effort: String,
    pub cwd: String,
    pub root: String,
    pub write: bool,
    pub task: String,
    /// 共用项目背景独立保存，首次发送放在具体任务之前，续聊不重复发送。
    #[serde(default)]
    pub context: String,
    pub thread_id: String,
    pub turn_id: String,
    pub profile: String,
    pub status: String,
    pub result: String,
    pub error: String,
    pub changed_files: Vec<String>,
    pub usage: Value,
    pub created: i64,
    pub updated: i64,
    pub queued: i64,
}
impl Task {
    /// 固定背景置于前面，避免具体子任务不同而过早打断可复用前缀。
    pub(super) fn initial_prompt(&self) -> String {
        if self.context.is_empty() {
            self.task.clone()
        } else {
            format!("{}\n\n{}", self.context, self.task)
        }
    }
    pub(super) fn native(&self) -> bool {
        self.engine == "codex_native"
    }
    pub fn live(&self) -> bool {
        self.status == "native_preparing"
    }
}
fn str_arg<'a>(a: &'a Value, k: &str) -> &'a str {
    a[k].as_str().unwrap_or_default().trim()
}
/// 仅允许已配置模型，不接受任意客户端地址或任意供应商鉴权信息。
impl Hub {
    pub fn providers(&self) -> Result<Vec<Value>> {
        let cfg = self.config.read().unwrap();
        let mut result = vec![];
        for (id, p) in self.official.get_all_providers(&AppType::Codex)? {
            if providers::is_codex_official_provider(&p) {
                continue;
            }
            let policy = cfg.resolve(&id, "");
            let mut models: Vec<String> = p
                .settings_config
                .pointer("/modelCatalog/models")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|m| m["model"].as_str().map(String::from))
                .collect();
            let default = if !policy.model.is_empty() {
                policy.model.clone()
            } else {
                providers::codex_provider_upstream_model(&p).unwrap_or_default()
            };
            if !default.is_empty() {
                models.push(default.clone())
            }
            models.sort();
            models.dedup();
            result.push(json!({"id":id,"name":p.name,"model":default,"models":models,"enabled":policy.enabled&&policy.worker}));
        }
        // 工具查询结果保持稳定顺序，避免相同配置因为 HashMap 遍历顺序不同而变化。
        result.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        Ok(result)
    }
    /// 统一校验策略，原生会话只建立交接记录，绝不进入后台执行队列。
    pub(super) fn plan_task(&self, a: &Value, caller: &context::CallerContext) -> Result<Value> {
        ensure!(self.enabled(), "Worker 功能未开启");
        let provider = str_arg(a, "provider_id");
        let model = str_arg(a, "model");
        let options = self
            .providers()?
            .into_iter()
            .filter(|v| {
                v["enabled"] == true
                    && (provider.is_empty() || v["id"] == provider)
                    && (model.is_empty()
                        || v["models"].as_array().unwrap().iter().any(|m| m == model))
            })
            .collect::<Vec<_>>();
        ensure!(options.len()==1,"无法唯一确定供应商或模型，请调用 list_worker_providers 并指定 provider_id 和已配置模型");
        let provider = str_arg(&options[0], "id");
        let p = self.policy(provider, model);
        let mut caller = context::CallerContext {
            model: caller.model.clone(),
            effort: caller.effort.clone(),
            thread_id: caller.thread_id.clone(),
            cwd: caller.cwd.clone(),
        };
        // 客户端未附带模型元数据时，允许主对话显式传递自身模型名称。
        if caller.model.is_empty() {
            caller.model = str_arg(a, "current_model").into();
        }
        let model = context::resolve_model(model, &p, &caller, None)?;
        ensure!(
            options[0]["models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m == &model),
            "此供应商未配置所选模型，请在供应商模型列表或默认模型中配置后再创建任务"
        );
        ensure!(p.worker && p.enabled, "此供应商未允许 Worker");
        let (cwd, root) = workspace::inspect_native(str_arg(a, "cwd"))?;
        ensure!(
            matches!(str_arg(a, "sandbox"), "" | "read-only" | "workspace-write"),
            "只支持只读和工作区写入"
        );
        // 使用 Codex 内置项目权限，额外权限仍由用户在 Codex 中批准。
        let write = str_arg(a, "sandbox") != "read-only";
        let task = str_arg(a, "task");
        ensure!(
            !task.is_empty() && task.len() + str_arg(a, "context").len() <= 64000,
            "请提供长度合适的任务描述"
        );
        let effort = context::resolve_effort(str_arg(a, "effort"), &p, &caller, None)?;
        let missing_effort = effort.is_empty();
        let t = Task {
            engine: "codex_native".into(),
            id: uid(),
            worker_id: uid(),
            provider_id: provider.into(),
            model: model.into(),
            effort,
            cwd,
            root,
            write,
            task: task.into(),
            context: str_arg(a, "context").into(),
            // 主对话传入目录后直接使用，不再建立目录白名单或等待首次审批。
            status: "native_preparing".into(),
            created: now(),
            updated: now(),
            queued: chrono::Utc::now().timestamp_micros(),
            ..Default::default()
        };
        let mut tasks = self.tasks.lock().unwrap();
        ensure!(
            tasks.values().filter(|t| t.live()).count() < 128,
            "队列已满"
        );
        self.persist(&t)?;
        let response = json!({"worker_id":t.worker_id,"provider_id":t.provider_id,"model":t.model,"effort":t.effort,"status":t.status,"task_id":t.id,"cwd":t.cwd,"warnings":if missing_effort {vec!["未获取到当前对话推理强度，本轮使用模型默认强度。可显式传入 effort 或在供应商中选择档位。"]} else {vec![]},"message":"正在准备 Codex 原生子对话"});
        tasks.insert(t.worker_id.clone(), t);
        drop(tasks);
        self.emit("worker-status", response.clone());
        Ok(response)
    }
    pub fn get(&self, id: &str) -> Result<Task> {
        self.tasks
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("Worker 不存在"))
    }
    pub(super) fn update(&self, id: &str, f: impl FnOnce(&mut Task) -> Result<()>) -> Result<Task> {
        let mut tasks = self.tasks.lock().unwrap();
        let t = tasks.get_mut(id).ok_or_else(|| anyhow!("Worker 不存在"))?;
        let mut next = t.clone();
        f(&mut next)?;
        next.updated = now();
        self.persist(&next)?;
        *t = next.clone();
        Ok(next)
    }
}
