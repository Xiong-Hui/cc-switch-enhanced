//! 无状态 Streamable HTTP。只有本机持有已注册凭据的 Codex 客户端可调用。
use super::*;
use axum::{
    body::to_bytes,
    extract::Request,
    response::{IntoResponse, Response},
    Json,
};
use http::StatusCode;
use subtle::ConstantTimeEq;
const ID: &str = "cc_switch_workers";
const ENV: &str = "CC_SWITCH_MCP_TOKEN";
const TAG: &str = "cc-switch-codex-enhancement";
/// 同时核对归属、Codex 启用状态和端口，避免只检查同名条目就误报连接正常。
pub(super) fn registered(h: &Hub, state: &AppState) -> Result<bool> {
    let servers = crate::services::McpService::get_all_servers(state)?;
    let url = format!(
        "http://127.0.0.1:{}/_enhancement/mcp",
        state.db.get_proxy_client_endpoint_sync().1
    );
    Ok(!h.token.lock().unwrap().is_empty()
        && servers.get(ID).is_some_and(|s| {
            s.tags.iter().any(|t| t == TAG)
                && s.apps.codex
                && s.server["url"] == url
                && s.server["bearer_token_env_var"] == ENV
        }))
}
#[cfg(windows)]
fn environment() -> std::io::Result<winreg::RegKey> {
    use winreg::{enums::*, RegKey};
    RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)
}
pub(super) fn read_token() -> String {
    #[cfg(windows)]
    {
        environment()
            .and_then(|key| key.get_value(ENV))
            .unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}
/// 只维护本模块创建的条目，用户自行定义的同名 MCP 不会被覆盖。
pub(super) fn register(h: &Hub, state: &AppState, enable: bool) -> Result<()> {
    use crate::services::McpService;
    let servers = McpService::get_all_servers(state)?;
    let old = servers.get(ID);
    if old.is_some_and(|v| !v.tags.iter().any(|x| x == TAG)) {
        ensure!(!enable, "已有用户管理的同名 MCP，请先改名");
        return Ok(());
    }
    if !enable {
        if old.is_some() {
            McpService::delete_server(state, ID)?;
        }
        h.token.lock().unwrap().clear();
        return Ok(());
    }
    ensure!(h.worker_service_needed(), "请在供应商配置中开启虚拟子代理");
    let port = state.db.get_proxy_client_endpoint_sync().1;
    h.port.store(port, Ordering::SeqCst);
    let mut token = read_token();
    if token.is_empty() {
        token = uid() + &uid();
        #[cfg(windows)]
        environment()?.set_value(ENV, &token)?;
        #[cfg(not(windows))]
        anyhow::bail!("自动注册仅支持 Windows");
    }
    ensure!(
        token.len() == 64 && token.bytes().all(|c| c.is_ascii_hexdigit()),
        "用户环境中存在同名变量，拒绝覆盖"
    );
    let server = crate::McpServer {
        id: ID.into(),
        name: "CC Switch 原生子对话".into(),
        server: json!({"type":"http","url":format!("http://127.0.0.1:{port}/_enhancement/mcp"),"bearer_token_env_var":ENV}),
        apps: crate::McpApps {
            codex: true,
            ..Default::default()
        },
        description: Some("由 CC Switch 增强模块管理".into()),
        homepage: None,
        docs: None,
        tags: vec![TAG.into()],
    };
    McpService::upsert_server(state, server)?;
    *h.token.lock().unwrap() = token;
    // 技能作为可选择的中文入口随增强版安装，文件冲突不影响原有 MCP 请求链路。
    if let Err(error) = skill::install(&skill::current_home()) {
        log::warn!("虚拟子代理技能未自动安装 {error}");
    }
    Ok(())
}
fn tools() -> Vec<Value> {
    let mut list = vec![];
    let text = json!({"type":"string"});
    for (name, desc, properties, required) in [
        (
            "spawn_worker",
            "准备 Codex 原生独立子对话。仅在用户要求创建或使用子对话执行任务时调用。目录自动读取本次调用所属对话，不需要用户配置机器路径。缺少会话信息时由 Codex 自动传入 cwd、current_model 和实际 effort，无需目录授权。返回后先执行 visibility_action 固定到侧栏置顶区，再使用 next_action 指定的 codex_app 宿主接口发送任务，业务执行、等待、结果及回复都由 Codex 管理。客户端缺少宿主接口时报告未执行，禁止后台回退。",
            json!({"provider_id":text,"task":text,"context":{"type":"string","description":"仅提供本任务必要的项目背景。服务会将共用背景放在具体任务前，后续回复不重复发送完整历史"},"model":text,"current_model":{"type":"string","description":"本次主对话的实际模型名称，用于自动继承，不得填供应商默认模型或猜测值"},"cwd":{"type":"string","description":"通常省略，从本次对话元数据读取目录。客户端未提供元数据时由 Codex 自动填写当前目录，禁止硬编码或借用其他对话目录"},"effort":{"type":"string","enum":["none","minimal","low","medium","high","xhigh"],"description":"通常省略以继承当前对话元数据，客户端未传元数据时可自动填写当前对话的实际强度"},"sandbox":{"type":"string","enum":["read-only","workspace-write"],"description":"默认使用 Codex 内置工作区权限，额外权限由用户在 Codex 批准。阅读检查任务可传 read-only 使用内置只读权限"}}),
            vec!["task"],
        ),
        (
            "wait_worker",
            "返回 Codex 宿主等待接口的调用参数，调用方必须继续执行 next_action",
            json!({"worker_id":text,"worker_ids":{"type":"array","items":text},"wait_all":{"type":"boolean"},"timeout_sec":{"type":"integer","minimum":1,"maximum":120}}),
            vec![],
        ),
        (
            "get_worker_result",
            "返回 Codex 原生对话读取入口，调用方必须继续执行 next_action 才能取得实际结果",
            json!({"worker_id":text,"max_chars":{"type":"integer"}}),
            vec!["worker_id"],
        ),
        ("list_workers", "列出已准备的原生子对话入口，CC Switch 不推测 Codex 实时执行状态", json!({}), vec![]),
        (
            "send_worker_input",
            "生成向原生子对话发送消息的宿主交接参数，仅在用户要求时调用",
            json!({"worker_id":text,"input":text}),
            vec!["worker_id", "input"],
        ),
        (
            "resume_worker",
            "生成继续原生子对话的宿主交接参数，仅在用户要求时调用",
            json!({"worker_id":text,"task":text}),
            vec!["worker_id", "task"],
        ),
        (
            "list_worker_providers",
            "列出已授权供应商和可选模型",
            json!({}),
            vec![],
        ),
    ] {
        list.push(json!({"name":name,"description":desc,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}}))
    }
    list
}
#[cfg(test)]
pub(super) async fn call(h: &Hub, name: &str, a: &Value) -> Result<Value> {
    call_with_meta(h, name, a, &Value::Null).await
}
async fn call_with_meta(h: &Hub, name: &str, a: &Value, meta: &Value) -> Result<Value> {
    ensure!(h.worker_service_needed(), "没有供应商开启虚拟子代理");
    let id = a["worker_id"].as_str().unwrap_or_default();
    match name {
        "list_worker_providers" => Ok(json!(h
            .providers()?
            .into_iter()
            .filter(|v| v["enabled"] == true)
            .collect::<Vec<_>>())),
        "spawn_worker" => h.spawn_native(a, meta).await,
        "resume_worker" | "send_worker_input" => {
            let t = h.get(id)?;
            ensure!(
                t.native() && !t.thread_id.is_empty(),
                "此记录没有可继续的原生对话"
            );
            let policy = h.policy(&t.provider_id, &t.model);
            ensure!(policy.worker, "供应商的虚拟子代理已关闭");
            let prompt = a[if name == "resume_worker" {
                "task"
            } else {
                "input"
            }]
            .as_str()
            .unwrap_or_default()
            .trim();
            ensure!(
                !prompt.is_empty() && prompt.len() <= 64000,
                "请提供长度合适的消息"
            );
            let mut response = native::handoff(&t, prompt);
            // 继续对话时保留用户在原生子对话中调整后的模型和强度。
            if let Some(args) = response["next_action"]["arguments"].as_object_mut() {
                args.remove("model");
                args.remove("thinking");
            }
            Ok(response)
        }
        "get_worker_result" => {
            let t = h.get(id)?;
            ensure!(t.native() && !t.thread_id.is_empty(), "此记录没有原生对话");
            Ok(
                json!({"worker_id":id,"thread_id":t.thread_id,"status":"codex_managed","next_action":{"tool":"mcp__codex_app__read_thread","arguments":{"threadId":t.thread_id,"includeTurns":true,"includeOutputs":true}},"instructions":"继续调用 next_action 读取实际输出。CC Switch 不保存或推测原生对话的执行结果。"}),
            )
        }
        "wait_worker" | "list_workers" => {
            let mut ids = a["worker_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            if !id.is_empty() {
                ids.push(id);
            }
            let tasks = h.tasks.lock().unwrap();
            ensure!(
                ids.iter().all(|k| tasks.contains_key(*k)),
                "子对话记录不存在"
            );
            let mut selected = tasks
                .values()
                .filter(|t| t.native() && (ids.is_empty() || ids.contains(&t.worker_id.as_str())))
                .collect::<Vec<_>>();
            // 按持久化创建顺序排列，重启或 HashMap 扩容不能改变同一批工具结果的顺序。
            selected.sort_by(|a, b| {
                (a.created, a.queued, &a.worker_id).cmp(&(b.created, b.queued, &b.worker_id))
            });
            let rows = selected.iter().map(|t| json!({"worker_id":t.worker_id,"thread_id":t.thread_id,"status":t.status,"provider_id":t.provider_id,"model":t.model,"cwd":t.cwd})).collect::<Vec<_>>();
            if name == "list_workers" {
                return Ok(
                    json!({"workers":rows,"instructions":"业务状态、模型后续变更和回复请在对应 Codex 原生子对话查看。"}),
                );
            }
            let targets = selected
                .iter()
                .filter(|t| !t.thread_id.is_empty())
                .map(|t| json!({"threadId":t.thread_id}))
                .collect::<Vec<_>>();
            ensure!(!targets.is_empty(), "没有可等待的原生子对话");
            Ok(
                json!({"workers":rows,"next_action":{"tool":"mcp__codex_app__wait_threads","arguments":{"targets":targets,"timeoutMs":a["timeout_sec"].as_u64().unwrap_or(25).clamp(1,120)*1000}},"instructions":"必须继续调用 next_action 等待实际任务。返回后使用 codex_app.read_thread 逐个读取并汇总，不能把会话准备完成当作任务完成。"}),
            )
        }
        _ => anyhow::bail!("未知 Worker 工具"),
    }
}
pub(super) async fn handle(r: Request) -> Response {
    let Ok(h) = hub() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let ok = {
        let token = h.token.lock().unwrap();
        !token.is_empty()
            && bridge::bearer(&r).is_some_and(|v| bool::from(v.as_bytes().ct_eq(token.as_bytes())))
    };
    if !ok || !h.worker_service_needed() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(msg) = to_bytes(r.into_body(), 262144)
        .await
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(id) = msg.get("id") else {
        return StatusCode::ACCEPTED.into_response();
    };
    let p = &msg["params"];
    let result = match msg["method"].as_str() {
        Some("initialize") => {
            let version = match p["protocolVersion"].as_str() {
                Some(v @ ("2025-03-26" | "2025-06-18" | "2025-11-25")) => v,
                _ => "2025-06-18",
            };
            json!({"protocolVersion":version,"serverInfo":{"name":ID,"version":"1.0.0"},"capabilities":{"tools":{"listChanged":false}}})
        }
        Some("ping") => json!({}),
        Some("tools/list") => json!({"tools":tools()}),
        Some("tools/call") => {
            let result = call_with_meta(
                h,
                p["name"].as_str().unwrap_or_default(),
                &p["arguments"],
                &p["_meta"],
            )
            .await;
            let failed = result.is_err();
            let text = match result {
                Ok(v) => v.to_string(),
                Err(e) => e.to_string(),
            };
            json!({"content":[{"type":"text","text":text}],"isError":failed})
        }
        _ => {
            return Json(
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"未提供此方法"}}),
            )
            .into_response()
        }
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 同一批子对话查询及等待时顺序一致，避免随机遍历使工具结果无意义地变化。
    #[tokio::test]
    async fn worker_lists_and_wait_targets_have_a_stable_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let h = Hub::open(dir.path().into(), None, Arc::new(Database::memory()?))?;
        h.config.write().unwrap().providers.insert(
            "p".into(),
            Policy {
                worker: true,
                ..Default::default()
            },
        );
        for i in (0..12).rev() {
            let t = Task {
                engine: "codex_native".into(),
                worker_id: format!("w{i:02}"),
                thread_id: format!("t{i:02}"),
                created: i / 4,
                queued: i / 2,
                status: "codex_managed".into(),
                ..Default::default()
            };
            h.tasks.lock().unwrap().insert(t.worker_id.clone(), t);
        }
        let listed = call(&h, "list_workers", &json!({})).await?;
        let waited = call(&h, "wait_worker", &json!({})).await?;
        assert_eq!(listed["workers"], waited["workers"]);
        let rows = listed["workers"].as_array().unwrap();
        let targets = waited["next_action"]["arguments"]["targets"]
            .as_array()
            .unwrap();
        for (i, (row, target)) in rows.iter().zip(targets).enumerate() {
            assert_eq!(row["worker_id"], format!("w{i:02}"));
            assert_eq!(target["threadId"], format!("t{i:02}"));
        }
        Ok(())
    }
}
