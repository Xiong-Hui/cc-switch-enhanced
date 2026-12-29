//! 快照用于恢复状态，任务表按轮次保留历史；重启后绝不自动重做写入。
use super::*;
impl Hub {
    pub(super) fn open(
        root: PathBuf,
        app: Option<tauri::AppHandle>,
        official: Arc<Database>,
    ) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&root)?;
        let mut db = Connection::open(root.join("enhancement.db"))?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch(include_str!("schema.sql"))?;
        let mut cfg = Policies::default();
        let setting: Option<String> = db
            .query_row(
                "SELECT data FROM enhancement_settings WHERE id=1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(s) = setting {
            cfg.settings = serde_json::from_str(&s)?;
        }
        // 旧版独立引擎开关保留存储兼容，执行引擎现由任务按需管理。
        cfg.settings.app_server = true;
        let mut tasks = HashMap::new();
        // 旧版模板和模型覆盖仅保留在数据库中，当前版本不再加载或应用。
        for table in ["provider_policies", "worker_sessions"] {
            let mut stmt = db.prepare(&format!("SELECT id,data FROM {table}"))?;
            for row in
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            {
                let (id, data) = row?;
                match table {
                    "provider_policies" => {
                        // 单条策略损坏只停用该供应商增强，不能让其他供应商失效或触发并发计算异常。
                        match Policy::from_stored_json(&data).and_then(|p| {
                            p.validate()?;
                            Ok(p)
                        }) {
                            Ok(policy) => {
                                cfg.providers.insert(id, policy);
                            }
                            Err(error) => log::warn!("已跳过损坏的供应商功能配置 {id} {error}"),
                        }
                    }
                    _ => {
                        let mut t: Task = match serde_json::from_str(&data) {
                            Ok(task) => task,
                            Err(error) => {
                                log::warn!("已跳过损坏的子对话交接记录 {id} {error}");
                                continue;
                            }
                        };
                        if t.status == "awaiting_workspace" || t.status == "native_preparing" {
                            // 升级不自动执行历史待确认任务，新任务直接使用主对话目录。
                            t.status = "cancelled".into();
                            t.error = "任务尚未开始，请在 Codex 中重新发起，无需目录授权".into();
                        } else if t.live() {
                            t.status = "interrupted".into();
                            t.error = "上次运行中断，请核对文件后手动继续".into();
                        }
                        tasks.insert(id, t);
                    }
                }
            }
        }
        // 只迁移一次，保留旧版实际启用状态，避免移除总开关后意外开启功能。
        let migrated: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=2)",
            [],
            |r| r.get(0),
        )?;
        if !migrated {
            let backup = serde_json::to_string(&cfg)?;
            for p in cfg.providers.values_mut() {
                p.worker &= cfg.settings.enabled && p.enabled;
                p.folding &= cfg.settings.enabled && p.enabled;
                p.enabled = p.worker || p.folding;
            }
            let tx = db.transaction()?;
            tx.execute(
                "INSERT OR IGNORE INTO enhancement_migration_backups VALUES(2,?)",
                [backup],
            )?;
            for (id, p) in &cfg.providers {
                tx.execute(
                    "UPDATE provider_policies SET data=? WHERE id=?",
                    params![serde_json::to_string(p)?, id],
                )?;
            }
            tx.execute("INSERT INTO schema_migrations VALUES(2)", [])?;
            tx.commit()?;
        }
        // 全局资源上限由程序管理，供应商配置不再被旧的隐藏总并发覆盖。
        cfg.refresh_runtime();
        let port = official.get_proxy_client_endpoint_sync().1;
        let h = Arc::new(Self {
            app,
            root,
            official,
            db: Mutex::new(db),
            config: RwLock::new(cfg),
            tasks: Mutex::new(tasks),
            gate: Default::default(),
            port: std::sync::atomic::AtomicU16::new(port),
            seq: AtomicU64::new(1),
            token: Mutex::new(mcp::read_token()),
            native_prepare: Default::default(),
        });
        for t in h
            .tasks
            .lock()
            .unwrap()
            .values()
            .filter(|t| matches!(t.status.as_str(), "interrupted" | "cancelled"))
        {
            h.persist(t)?;
        }
        h.cleanup()?;
        Ok(h)
    }
    pub(super) fn cleanup(&self) -> Result<()> {
        let cutoff = now() - 30 * 86400;
        let mut tasks = self.tasks.lock().unwrap();
        let mut conn = self.db.lock().unwrap();
        let tx = conn.transaction()?;
        let expired = tasks
            .values()
            .filter(|t| !t.live() && t.updated < cutoff && t.status != "interrupted" && !t.native())
            .map(|t| t.worker_id.clone())
            .collect::<Vec<_>>();
        for id in &expired {
            tx.execute("DELETE FROM worker_sessions WHERE id=?", [id])?;
            tx.execute("DELETE FROM worker_tasks WHERE worker=?", [id])?;
        }
        tx.execute_batch("DELETE FROM fold_states WHERE expires<unixepoch(); DELETE FROM fold_records WHERE created<unixepoch()-2592000; DELETE FROM worker_results WHERE task NOT IN(SELECT id FROM worker_tasks);DELETE FROM worker_events WHERE task NOT IN(SELECT id FROM worker_tasks);DELETE FROM approval_records WHERE task NOT IN(SELECT id FROM worker_tasks);")?;
        tx.commit()?;
        for id in expired {
            tasks.remove(&id);
        }
        Ok(())
    }
    pub(super) fn persist(&self, t: &Task) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let s = serde_json::to_string(t)?;
        tx.execute(
            "INSERT OR REPLACE INTO worker_sessions(id,data) VALUES(?,?)",
            params![t.worker_id, s],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO worker_tasks(id,worker,data) VALUES(?,?,?)",
            params![t.id, t.worker_id, s],
        )?;
        if t.status == "completed" {
            tx.execute(
                "INSERT OR REPLACE INTO worker_results(task,data) VALUES(?,?)",
                params![t.id, t.result],
            )?;
        }
        if t.write && matches!(t.status.as_str(), "queued" | "rejected") {
            tx.execute(
                "INSERT OR IGNORE INTO approval_records(task,decision) VALUES(?,?)",
                params![t.id, t.status],
            )?;
        }
        tx.execute(
            "INSERT INTO worker_events(task,kind,data) VALUES(?,'status',?)",
            params![t.id, t.status],
        )?;
        tx.commit()?;
        self.emit(
            match t.status.as_str() {
                "awaiting_approval" => "approval-required",
                "completed" => "worker-completed",
                _ => "worker-status",
            },
            json!({"worker_id":t.worker_id,"status":t.status}),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 损坏的数据保留在独立库供排查，其余供应商的两项功能仍正常加载。
    #[test]
    fn corrupted_rows_do_not_disable_other_providers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Connection::open(dir.path().join("enhancement.db"))?;
        db.execute_batch(include_str!("schema.sql"))?;
        db.execute("INSERT INTO schema_migrations VALUES(2)", [])?;
        let valid = Policy {
            enabled: true,
            worker: true,
            folding: true,
            ..Default::default()
        };
        let mut invalid = json!(valid);
        invalid["maxRequests"] = json!(1);
        invalid["reserved"] = json!(2);
        for (id, data) in [
            ("valid", json!(valid).to_string()),
            ("invalid", invalid.to_string()),
            ("broken", "{".into()),
        ] {
            db.execute(
                "INSERT INTO provider_policies VALUES(?,?)",
                params![id, data],
            )?;
        }
        db.execute(
            "INSERT INTO worker_sessions(id,data) VALUES('broken','{')",
            [],
        )?;
        drop(db);
        let h = Hub::open(dir.path().into(), None, Arc::new(Database::memory()?))?;
        assert!(h.policy("valid", "").worker && h.policy("valid", "").folding);
        assert!(!h.policy("invalid", "").enabled && !h.policy("broken", "").enabled);
        assert_eq!(
            h.db.lock()
                .unwrap()
                .query_row("SELECT count(*) FROM provider_policies", [], |r| r
                    .get::<_, usize>(0))?,
            3
        );
        Ok(())
    }
    /// 移除总开关时保持旧版有效关闭状态，后续启用只由供应商开关决定。
    #[test]
    fn provider_switch_migration_preserves_disabled_features() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Connection::open(dir.path().join("enhancement.db"))?;
        db.execute_batch(include_str!("schema.sql"))?;
        db.execute(
            "INSERT INTO enhancement_settings VALUES(1,?)",
            [serde_json::to_string(&Settings::default())?],
        )?;
        let original = Policy {
            enabled: true,
            worker: true,
            folding: true,
            model: "fixed".into(),
            ..Default::default()
        };
        db.execute(
            "INSERT INTO provider_policies VALUES('p',?)",
            [serde_json::to_string(&original)?],
        )?;
        drop(db);
        let h = Hub::open(dir.path().into(), None, Arc::new(Database::memory()?))?;
        let p = h.policy("p", "");
        assert!(!p.enabled && !p.worker && !p.folding);
        assert_eq!(p.model, "fixed");
        assert!(!h.enabled());
        assert!(!h.worker_service_needed());
        let mut enabled = p;
        enabled.worker = true;
        h.db.lock().unwrap().execute(
            "UPDATE provider_policies SET data=? WHERE id='p'",
            [serde_json::to_string(&enabled)?],
        )?;
        let backups: usize = h.db.lock().unwrap().query_row(
            "SELECT count(*) FROM enhancement_migration_backups",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(backups, 1);
        drop(h);
        let h = Hub::open(dir.path().into(), None, Arc::new(Database::memory()?))?;
        assert!(h.policy("p", "").worker);
        assert!(h.enabled() && h.worker_service_needed());
        // 仅开启折叠不需要注册 Worker MCP。
        let mut cfg = h.config.write().unwrap();
        let p = cfg.providers.get_mut("p").unwrap();
        p.worker = false;
        p.folding = true;
        drop(cfg);
        assert!(h.enabled());
        assert!(!h.worker_service_needed());
        Ok(())
    }

    /// 升级后旧模式和模型覆盖不再参与执行，供应商配置及历史数据仍可保留。
    #[test]
    fn legacy_options_do_not_override_provider_settings() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let db = Connection::open(dir.path().join("enhancement.db"))?;
        db.execute_batch(include_str!("schema.sql"))?;
        let settings = Settings {
            enabled: true,
            app_server: false,
            max_workers: 2,
            ..Default::default()
        };
        let mut stored = json!(Policy {
            enabled: true,
            worker: true,
            folding: true,
            max_workers: 5,
            ..Default::default()
        });
        stored["compatible"] = json!(true);
        db.execute(
            "INSERT INTO enhancement_settings VALUES(1,?)",
            [serde_json::to_string(&settings)?],
        )?;
        db.execute(
            "INSERT INTO provider_policies VALUES('provider',?)",
            [stored.to_string()],
        )?;
        db.execute(
            "INSERT INTO model_policies VALUES('provider','model-a',?)",
            [json!({"worker":false,"folding":false,"allowWrite":true}).to_string()],
        )?;
        db.execute(
            "INSERT INTO policy_templates VALUES('old-template','legacy-data')",
            [],
        )?;
        drop(db);

        let h = Hub::open(dir.path().into(), None, Arc::new(Database::memory()?))?;
        let a = h.policy("provider", "model-a");
        let b = h.policy("provider", "model-b");
        assert!(a.enabled && a.worker && a.folding);
        assert!(!a.allow_write);
        assert_eq!(a.max_workers, 5);
        assert_eq!(json!(a), json!(b));
        assert!(json!(a).get("compatible").is_none());
        let config = json!(*h.config.read().unwrap());
        assert!(config.get("models").is_none());
        assert!(config.get("templates").is_none());
        let count: usize =
            h.db.lock()
                .unwrap()
                .query_row("SELECT count(*) FROM model_policies", [], |r| r.get(0))?;
        assert_eq!(count, 1);
        Ok(())
    }
}
