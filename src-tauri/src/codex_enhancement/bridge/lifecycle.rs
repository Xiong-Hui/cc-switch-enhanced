//! 初始化和 MCP 维护统一放在桥接层，避免官方生命周期包含增强业务。
use super::*;
use tauri::Manager;
/// 保留官方版本检查，升级通过合并源码后重新构建完成。
pub(crate) fn allows_self_update() -> bool {
    false
}
/// 手动更新和后台安装使用相同保护，防止覆盖增强路由。
pub(crate) fn ensure_manual_update() -> std::result::Result<(), String> {
    if allows_self_update() {
        Ok(())
    } else {
        Err("请合并官方稳定版并重新构建增强版，避免覆盖本地扩展".into())
    }
}

#[cfg(test)]
mod tests {
    /// 手动安装与后台安装必须同时被保护，避免其中一个入口覆盖增强源码。
    #[test]
    fn upstream_install_is_guarded_for_custom_build() {
        assert!(!super::allows_self_update());
        assert!(super::ensure_manual_update().is_err());
    }
}
/// 增强模块初始化失败时保留官方代理功能。
pub(crate) fn init(app: tauri::AppHandle, db: Arc<Database>) {
    match Hub::open(
        crate::config::get_app_config_dir().join("codex-enhancement"),
        Some(app.clone()),
        db,
    ) {
        Ok(h) => {
            // 旧配置快照也必须清理，避免切换供应商后重新触发 Codex 冷启动报错。
            if let Err(error) = native::clean_provider_permissions(&h.official) {
                log::warn!("旧版增强权限快照清理失败 {error}");
            }
            if let Err(error) =
                native::sync_config(&h, &crate::codex_config::get_codex_config_dir())
            {
                log::warn!("Codex 原生权限配置清理失败 {error}");
            }
            let _ = HUB.set(h.clone());
            tauri::async_runtime::spawn(maintain_mcp(app.clone(), h.clone()));
        }
        Err(e) => log::error!("Codex 增强初始化失败 {e}"),
    }
}
pub(crate) fn shutdown() {
    if let Some(h) = HUB.get() {
        // 原生业务进程由 Desktop 管理，退出增强版时只注销本机接入。
        h.token.lock().unwrap().clear();
    }
}

/// 等待官方代理可用后同步本模块的 MCP，避免要求用户按固定顺序启动。
pub(super) async fn maintain_mcp(app: tauri::AppHandle, h: Arc<Hub>) {
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    let mut warned = String::new();
    let mut skill_home = None;
    let mut skill_warning = String::new();
    loop {
        tick.tick().await;
        let Some(state) = app.try_state::<AppState>() else {
            continue;
        };
        let proxy_running = state.proxy_service.is_running().await;
        // 已完成 MCP 注册的老版本升级也要补装技能，技能冲突不能阻塞模型请求。
        if h.worker_service_needed() && proxy_running {
            if let Err(error) = skill::sync_once(skill::current_home(), &mut skill_home) {
                let message = error.to_string();
                if message != skill_warning {
                    log::warn!("虚拟子代理技能未自动安装 {message}");
                    skill_warning = message;
                }
            } else {
                skill_warning.clear();
            }
        }
        let result = (|| -> Result<()> {
            let needed = h.worker_service_needed();
            if !needed {
                if mcp::registered(&h, &state)? {
                    mcp::register(&h, &state, false)?;
                    h.emit("instance-status", json!({"mcpSynced":false}));
                }
            } else if proxy_running && !mcp::registered(&h, &state)? {
                mcp::register(&h, &state, true)?;
                h.emit("instance-status", json!({"mcpSynced":true}));
            }
            if needed && proxy_running {
                native::sync_config(&h, &crate::codex_config::get_codex_config_dir())?;
            }
            Ok(())
        })();
        if let Err(e) = result {
            let message = e.to_string();
            if message != warned {
                log::warn!("Worker MCP 自动同步失败 {message}");
                warned = message;
            }
        } else {
            warned.clear();
        }
    }
}
