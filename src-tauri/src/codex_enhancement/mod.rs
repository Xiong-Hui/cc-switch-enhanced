//! CC Switch 的独立增强模块。官方代码只提供代理、生命周期、命令和页面入口。
use crate::proxy::providers;
use crate::{AppState, AppType, Database};
use anyhow::{anyhow, ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock, RwLock,
    },
    time::Duration,
};
use tauri::Emitter;
use uuid::Uuid;
mod app_server;
#[cfg(windows)]
pub(crate) mod bootstrap;
pub(crate) mod bridge;
pub(crate) mod commands;
mod context;
mod folding;
mod mcp;
mod native;
mod persistence;
mod skill;
mod worker;
mod workspace;
use worker::Task;
static HUB: OnceLock<Arc<Hub>> = OnceLock::new();
fn uid() -> String {
    Uuid::new_v4().simple().to_string()
}
fn digest<T: Serialize + ?Sized>(v: &T) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(v).expect("摘要输入可序列化"))
    )
}
fn now() -> i64 {
    chrono::Utc::now().timestamp()
}
fn hub() -> Result<&'static Arc<Hub>> {
    HUB.get()
        .ok_or_else(|| anyhow!("增强数据库未初始化，请检查数据目录权限"))
}
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Policy {
    enabled: bool,
    worker: bool,
    model: String,
    effort: String,
    max_workers: usize,
    allow_write: bool,
    task_timeout: u64,
    folding: bool,
    target_runs: usize,
    keep_recent: usize,
    minimum_gain: usize,
    fold_workers: bool,
    max_requests: usize,
    reserved: usize,
    queue_timeout: u64,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: false,
            worker: false,
            model: String::new(),
            // 空值由本次 MCP 调用继承主对话强度，不固定为中等档位。
            effort: String::new(),
            max_workers: 3,
            allow_write: false,
            task_timeout: 1800,
            folding: false,
            target_runs: 80,
            keep_recent: 16,
            minimum_gain: 6,
            fold_workers: true,
            max_requests: 10,
            reserved: 1,
            queue_timeout: 300,
        }
    }
}
impl Policy {
    /// 读取旧版供应商配置时忽略已移除的模式字段，其余设置保持原值。
    fn from_stored_json(data: &str) -> Result<Self> {
        let mut value: Value = serde_json::from_str(data)?;
        if let Some(fields) = value.as_object_mut() {
            fields.remove("compatible");
        }
        Ok(serde_json::from_value(value)?)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            (1..=64).contains(&self.max_workers)
                && (1..=128).contains(&self.max_requests)
                && self.reserved < self.max_requests
                && (1..=86400).contains(&self.task_timeout)
                && (1..=3600).contains(&self.queue_timeout),
            "并发、预留名额或超时时间不合法"
        );
        ensure!(
            self.target_runs > self.keep_recent
                && self.keep_recent > 0
                && self.minimum_gain > 0
                && self.target_runs <= 100000,
            "折叠阈值必须大于保留轮次，最小收益必须为正数"
        );
        ensure!(
            matches!(
                self.effort.as_str(),
                "" | "none" | "minimal" | "low" | "medium" | "high" | "xhigh"
            ) && self.model.len() < 256,
            "模型或推理强度无效"
        );
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Settings {
    enabled: bool,
    app_server: bool,
    executable: String,
    max_workers: usize,
    max_instances: usize,
    per_instance: usize,
    idle_minutes: u64,
    start_timeout: u64,
    workspaces: Vec<String>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            app_server: true,
            executable: String::new(),
            max_workers: 3,
            max_instances: 4,
            per_instance: 3,
            idle_minutes: 15,
            start_timeout: 30,
            workspaces: vec![],
        }
    }
}
#[derive(Default, Clone, Serialize)]
struct Policies {
    settings: Settings,
    providers: HashMap<String, Policy>,
}
impl Policies {
    /// 根据供应商并发自动分配只读线程容量，不保留用户看不到的第二重任务限制。
    fn refresh_runtime(&mut self) {
        self.settings.enabled = self.providers.values().any(|p| p.worker || p.folding);
        self.settings.max_workers = 64;
        self.settings.per_instance = self
            .providers
            .values()
            .filter(|p| p.worker)
            .map(|p| p.max_workers)
            .max()
            .unwrap_or(3)
            .clamp(3, 64);
    }
    /// 功能仅由供应商的两个开关决定，旧总开关字段只保留存储兼容。
    fn resolve(&self, id: &str, _model: &str) -> Policy {
        let mut p = self.providers.get(id).cloned().unwrap_or_default();
        p.enabled = p.worker || p.folding;
        p
    }
}
struct Hub {
    app: Option<tauri::AppHandle>,
    root: PathBuf,
    official: Arc<Database>,
    db: Mutex<Connection>,
    config: RwLock<Policies>,
    tasks: Mutex<HashMap<String, Task>>,
    gate: Mutex<HashMap<String, (usize, usize)>>,
    port: std::sync::atomic::AtomicU16,
    seq: AtomicU64,
    token: Mutex<String>,
    native_prepare: tokio::sync::Mutex<()>,
}
impl Hub {
    fn emit(&self, name: &str, mut data: Value) {
        if let Some(app) = &self.app {
            data["seq"] = json!(self.seq.fetch_add(1, Ordering::Relaxed));
            let _ = app.emit(&format!("enhancement://{name}"), data);
        }
    }
    fn policy(&self, id: &str, model: &str) -> Policy {
        self.config.read().unwrap().resolve(id, model)
    }
    fn enabled(&self) -> bool {
        let c = self.config.read().unwrap();
        c.providers.values().any(|p| p.worker || p.folding)
    }
    /// 停用供应商后已有执行安全收尾，执行期间保留控制通道和本机路由。
    fn worker_service_needed(&self) -> bool {
        if self
            .config
            .read()
            .unwrap()
            .providers
            .values()
            .any(|p| p.worker)
        {
            return true;
        }
        self.tasks.lock().unwrap().values().any(|t| t.live())
    }
}
#[cfg(test)]
mod tests;
