//! 供应商配置的单一命令边界，任务执行和回复由 Codex 原生对话管理。
use super::*;
#[tauri::command]
pub(crate) async fn enhancement(
    state: tauri::State<'_, AppState>,
    action: String,
    args: Value,
) -> Result<Value, String> {
    dispatch(&state, &action, &args)
        .await
        .map_err(|e| e.to_string())
}
async fn dispatch(state: &AppState, action: &str, args: &Value) -> Result<Value> {
    let h = hub()?;
    let id = args["id"].as_str().unwrap_or_default();
    let model = args["model"].as_str().unwrap_or_default();
    let settings = h.config.read().unwrap().settings.clone();
    let port = state.db.get_proxy_client_endpoint_sync().1;
    h.port.store(port, Ordering::SeqCst);
    match action {
        "get_settings" => {
            let mut config = h.config.read().unwrap().clone();
            config.settings.enabled = h.enabled();
            let path = app_server::executable(&settings).ok();
            Ok(
                json!({"config":config,"defaults":Policy::default(),"providers":h.providers()?,"port":port,"registered":mcp::registered(h,state)?,"codex":{"available":path.is_some(),"path":path}}),
            )
        }
        "get_provider_policy" | "resolve_policy" => Ok(json!(h.policy(id, model))),
        "save_provider_policy" => {
            ensure!(!id.trim().is_empty(), "请先保存供应商");
            let mut p: Policy = serde_json::from_value(args["policy"].clone())?;
            p.model = p.model.trim().into();
            p.enabled = p.worker || p.folding;
            p.validate()?;
            ensure!(
                h.official
                    .get_provider_by_id(id, &AppType::Codex)?
                    .is_some(),
                "供应商不存在"
            );
            let mut cfg = h.config.write().unwrap();
            h.db.lock().unwrap().execute(
                "INSERT OR REPLACE INTO provider_policies VALUES(?,?)",
                params![id, serde_json::to_string(&p)?],
            )?;
            cfg.providers.insert(id.into(), p);
            cfg.refresh_runtime();
            drop(cfg);
            h.emit("instance-status", json!({"providerPolicyChanged":id}));
            Ok(json!(true))
        }
        "clear_fold_state" => {
            h.db.lock()
                .unwrap()
                .execute("DELETE FROM fold_states WHERE provider=?1 OR ?1=''", [id])?;
            Ok(json!(true))
        }
        "spawn_worker" | "resume_worker" => {
            anyhow::bail!("请在 Codex 主对话中创建或继续子任务，任务内容和回复由 Codex 管理")
        }
        _ => anyhow::bail!("不支持的增强操作"),
    }
}
