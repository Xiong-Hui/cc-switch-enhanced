//! 原生会话采用先准备、后交接。CC Switch 不启动业务 Turn，执行始终由 Desktop 管理。
use super::*;
use process_wrap::tokio::{CommandWrap, KillOnDrop};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use toml_edit::{value, DocumentMut, Table};

const PROVIDER_PREFIX: &str = "cc_switch_native_";
const PROVIDER_NAME: &str = "CC Switch 原生子对话";
/// 旧版增强模块曾写入此配置，只用于清理，不再创建或选择自定义权限。
const LEGACY_PROJECT_PERMISSIONS: &str = "cc_switch_project";
static CONFIG_LOCK: Mutex<()> = Mutex::new(());

/// 本地供应商标识与官方供应商唯一 ID 对应，不随当前供应商切换。
pub(super) fn provider_key(id: &str) -> String {
    format!("{PROVIDER_PREFIX}{}", &digest(id)[..24])
}

/// 清理旧版增强权限，保留 Codex 内置权限及用户自行定义的其他配置。
pub(super) fn builtin_permissions_config(text: &str) -> Result<String> {
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|_| anyhow!("Codex 配置格式有误，未清理旧版权限"))?;
    let mut changed = false;
    if let Some(permissions) = doc
        .get_mut("permissions")
        .and_then(|item| item.as_table_mut())
    {
        changed = permissions.remove(LEGACY_PROJECT_PERMISSIONS).is_some();
        if permissions.is_empty() {
            doc.remove("permissions");
            changed = true;
        }
    }
    // 只替换指向本模块旧权限的默认值，不把任何新权限设为用户默认值。
    if doc
        .get("default_permissions")
        .and_then(|item| item.as_str())
        == Some(LEGACY_PROJECT_PERMISSIONS)
    {
        doc["default_permissions"] = value(":workspace");
        changed = true;
    }
    // 配置档案也可能由旧供应商快照带入同一引用，统一迁移以免切换后失效。
    if let Some(profiles) = doc.get_mut("profiles").and_then(|item| item.as_table_mut()) {
        for (_, profile) in profiles.iter_mut() {
            if profile
                .get("default_permissions")
                .and_then(|item| item.as_str())
                == Some(LEGACY_PROJECT_PERMISSIONS)
            {
                profile["default_permissions"] = value(":workspace");
                changed = true;
            }
        }
    }
    Ok(if changed {
        doc.to_string()
    } else {
        text.into()
    })
}

/// 清理供应商中保存的旧配置快照，防止用户保存或切换供应商时重新带回旧权限。
pub(super) fn clean_provider_permissions(db: &Database) -> Result<()> {
    for (_, mut provider) in db.get_all_providers(&AppType::Codex)? {
        let Some(text) = provider
            .settings_config
            .get("config")
            .and_then(Value::as_str)
        else {
            continue;
        };
        let next = builtin_permissions_config(text)?;
        if next != text {
            provider.settings_config["config"] = json!(next);
            db.save_provider(&AppType::Codex, &provider)?;
        }
    }
    Ok(())
}

/// 仅补充本机路由并清理旧版权限，不添加 permissions 表或修改默认审批策略。
pub(super) fn merged_config(text: &str, providers: &[String], port: u16) -> Result<String> {
    let cleaned = builtin_permissions_config(text)?;
    if providers.is_empty() {
        return Ok(cleaned);
    }
    let mut doc: DocumentMut = cleaned
        .parse()
        .map_err(|_| anyhow!("Codex 配置格式有误，未写入原生会话配置"))?;
    if !doc.contains_key("model_providers") {
        doc["model_providers"] = toml_edit::Item::Table(Table::new());
    }
    let table = doc["model_providers"]
        .as_table_mut()
        .ok_or_else(|| anyhow!("Codex model_providers 配置结构无效"))?;
    for id in providers {
        let key = provider_key(id);
        if let Some(existing) = table.get(&key) {
            ensure!(
                existing.get("name").and_then(|v| v.as_str()) == Some(PROVIDER_NAME),
                "存在用户自定义的同名原生供应商，未覆盖配置"
            );
        }
        let mut entry = Table::new();
        entry["name"] = value(PROVIDER_NAME);
        entry["base_url"] = value(format!(
            "http://127.0.0.1:{port}/_enhancement/native/{key}/v1"
        ));
        // 复用已注册 MCP 的本机凭据，真实 API Key 始终留在 CC Switch。
        entry["env_key"] = value("CC_SWITCH_MCP_TOKEN");
        entry["wire_api"] = value("responses");
        entry["requires_openai_auth"] = value(false);
        table[&key] = toml_edit::Item::Table(entry);
    }
    Ok(doc.to_string())
}

/// 采用比较后原子写，遇到并发编辑重新合并，首次变更前保存原文件。
pub(super) fn sync_config(h: &Hub, home: &Path) -> Result<()> {
    let _guard = CONFIG_LOCK.lock().unwrap();
    let providers = {
        let cfg = h.config.read().unwrap();
        let mut ids = cfg
            .providers
            .iter()
            .filter(|(_, p)| p.worker)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        // 保留历史对话的路由名称，停用后请求由策略明确拒绝。
        ids.extend(
            h.tasks
                .lock()
                .unwrap()
                .values()
                .filter(|t| t.native())
                .map(|t| t.provider_id.clone()),
        );
        ids.sort();
        ids.dedup();
        ids
    };
    let file = home.join("config.toml");
    if providers.is_empty() && !file.exists() {
        return Ok(());
    }
    for _ in 0..3 {
        let before = std::fs::read_to_string(&file)
            .map_err(|_| anyhow!("无法读取 Codex 配置，未创建原生会话"))?;
        let next = merged_config(&before, &providers, h.port.load(Ordering::Relaxed))?;
        if before == next {
            return Ok(());
        }
        ensure!(
            next.parse::<toml::Value>().is_ok(),
            "生成的原生供应商配置无效"
        );
        if std::fs::read_to_string(&file)? != before {
            continue;
        }
        let backup = h.root.join("native-config-before-first-sync.toml");
        if !backup.exists() {
            crate::config::write_text_file_private(&backup, &before)?;
        }
        crate::config::write_text_file_private(&file, &next)?;
        return Ok(());
    }
    anyhow::bail!("Codex 配置正在被其他操作修改，请稍后重试")
}

/// 一个短生命周期客户端只负责 thread/start，不连接或重启 Desktop 自身的进程。
pub(super) async fn prepare_thread(exe: &Path, home: &Path, t: &Task) -> Result<String> {
    let mut cmd = app_server::command(exe);
    cmd.args(["app-server", "--listen", "stdio://"]);
    // 整表覆盖只影响准备进程，避免 CLI 把带引号的 MCP 路径当成服务器名称。
    cmd.args(["-c", "mcp_servers={}"]);
    cmd.current_dir(&t.cwd)
        .env("CODEX_HOME", home)
        .env("CC_SWITCH_MCP_TOKEN", mcp::read_token())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut wrapped = CommandWrap::from(cmd);
    wrapped.wrap(KillOnDrop);
    #[cfg(windows)]
    {
        let mut flags = process_wrap::tokio::CreationFlags(Default::default());
        flags.0 .0 = 0x08000000;
        wrapped.wrap(flags).wrap(process_wrap::tokio::JobObject);
    }
    let mut child = wrapped.spawn()?;
    let mut input = child
        .stdin()
        .take()
        .ok_or_else(|| anyhow!("无法建立原生会话输入通道"))?;
    let mut lines = BufReader::new(
        child
            .stdout()
            .take()
            .ok_or_else(|| anyhow!("无法读取原生会话响应"))?,
    )
    .lines();
    let mut sequence = 0_u64;
    macro_rules! rpc {
        ($method:expr, $params:expr) => {{
            sequence += 1;
            input.write_all(format!("{}\n", json!({"id":sequence,"method":$method,"params":$params})).as_bytes()).await?;
            let result: Result<Value> = tokio::time::timeout(Duration::from_secs(25), async {
                loop {
                    let line = lines.next_line().await?.ok_or_else(|| anyhow!("原生会话准备进程提前退出"))?;
                    let msg: Value = serde_json::from_str(&line)?;
                    if msg.get("method").is_some() && msg.get("id").is_some() {
                        // 准备过程不应请求任何额外权限，遇到请求立即拒绝本次准备。
                        anyhow::bail!("准备原生会话时出现额外权限请求，已停止");
                    }
                    if msg["id"] == sequence {
                        ensure!(msg.get("error").is_none(), "原生会话协议 {} 失败 {}", $method, msg["error"]["code"]);
                        break Ok(msg["result"].clone());
                    }
                }
            }).await.map_err(|_| anyhow!("原生会话准备超时"))?;
            result?
        }};
    }
    let result: Result<String> = async {
        let init = rpc!("initialize", json!({"clientInfo":{"name":"cc_switch_native","title":"CC Switch 原生会话","version":"2.0.0"},"capabilities":{"experimentalApi":true}}));
        ensure!(init["userAgent"].is_string(), "Codex 原生会话握手失败");
        input.write_all(b"{\"method\":\"initialized\",\"params\":{}}\n").await?;
        let permission = if t.write { ":workspace" } else { ":read-only" };
        let profiles = rpc!("permissionProfile/list", json!({"cwd":t.cwd}));
        ensure!(profiles["data"].as_array().is_some_and(|profiles| profiles.iter().any(|profile| profile["id"] == permission && profile["allowed"] == true)), "当前 Codex 版本或管理策略不允许所需项目权限，未创建子对话");
        let info = rpc!("thread/start", json!({"model":t.model,"modelProvider":provider_key(&t.provider_id),"cwd":t.cwd,"permissions":permission,"approvalPolicy":"on-request","approvalsReviewer":"user","ephemeral":false}));
        let expected = if t.write { "workspaceWrite" } else { "readOnly" };
        ensure!(info["modelProvider"] == provider_key(&t.provider_id) && info["model"] == t.model && info["sandbox"]["type"] == expected && info["approvalPolicy"] == "on-request" && info["approvalsReviewer"] == "user", "原生会话返回的供应商、模型或权限不匹配");
        ensure!(dunce::canonicalize(info["cwd"].as_str().unwrap_or_default())? == Path::new(&t.cwd), "原生会话工作目录不匹配");
        let id = info["thread"]["id"].as_str().filter(|id| Uuid::parse_str(id).is_ok()).ok_or_else(|| anyhow!("原生会话未返回有效 ID"))?.to_string();
        let title = t.task.lines().next().unwrap_or("子任务").chars().take(50).collect::<String>();
        rpc!("thread/name/set", json!({"threadId":id,"name":format!("子任务 · {title}")}));
        // 持久化 Codex 内置权限和按需审批，后续授权及用户调整均由 Desktop 管理。
        rpc!("thread/settings/update", json!({"threadId":id,"permissions":permission,"approvalPolicy":"on-request","approvalsReviewer":"user"}));
        rpc!("thread/unsubscribe", json!({"threadId":id}));
        // 此处绝不调用 turn/start。主 Codex 后续通过宿主工具发送任务。
        Ok(id)
    }.await;
    let _ = child.start_kill();
    let _ = child.wait().await;
    result
}

/// 显式交接给宿主工具，创建会话成功不代表任务已开始。
pub(super) fn handoff(t: &Task, prompt: &str) -> Value {
    let mut args = json!({"threadId":t.thread_id,"model":t.model,"prompt":prompt});
    if !t.effort.is_empty() {
        args["thinking"] = json!(t.effort);
    }
    json!({
        "worker_id":t.worker_id,"thread_id":t.thread_id,"provider_id":t.provider_id,"model":t.model,"effort":t.effort,"cwd":t.cwd,"sandbox":if t.write{"workspace-write"}else{"read-only"},
        "engine":"codex_native","status":"requires_codex_dispatch","started":false,
        "visibility_action":{"tool":"mcp__codex_app__set_thread_pinned","arguments":{"threadId":t.thread_id,"source":"codex","pinned":true}},
        "next_action":{"tool":"mcp__codex_app__send_message_to_thread","arguments":args},
        "instructions":"原生子对话已准备，任务尚未执行。先调用 visibility_action 将子对话固定到 Codex 侧栏置顶区，再调用 next_action 指定的 Codex 宿主工具发送任务，随后使用 codex_app.wait_threads 等待、codex_app.read_thread 读取结果。用户可直接在子对话查看输出、回复和调整模型。若当前客户端没有所需的 codex_app 工具，明确报告未执行，不得改用后台 Worker 或再次创建同一任务。使用 Codex 内置工作区或只读权限，需要额外权限时由 Codex 展示审批，等待用户批准，不得自动批准或改用其他执行路径绕过审批。继续已有对话时保留用户后续调整的权限。"
    })
}

impl Hub {
    pub(super) async fn spawn_native(&self, a: &Value, meta: &Value) -> Result<Value> {
        // 串行准备避免全局配置竞争，不限制 Desktop 中的业务并行。
        let _guard = self.native_prepare.lock().await;
        let mut args = a.clone();
        let caller = context::CallerContext::from_meta(meta);
        let home = crate::codex_config::get_codex_config_dir();
        args["cwd"] = json!(workspace::current_directory(
            a["cwd"].as_str().unwrap_or_default(),
            &caller,
            &home
        )?);
        let response = self.plan_task(&args, &caller)?;
        let id = response["worker_id"].as_str().unwrap();
        let t = self.get(id)?;
        let result: Result<Value> = async {
            let home = crate::codex_config::get_codex_config_dir();
            sync_config(self, &home)?;
            let settings = self.config.read().unwrap().settings.clone();
            let exe = if settings.executable.is_empty() {
                crate::codex_config::codex_desktop_cli()
                    .map(Ok)
                    .unwrap_or_else(|| app_server::executable(&settings))?
            } else {
                app_server::executable(&settings)?
            };
            let thread = prepare_thread(&exe, &home, &t).await?;
            let next = self.update(id, |record| {
                record.thread_id = thread;
                record.status = "codex_managed".into();
                Ok(())
            })?;
            Ok(handoff(&next, &next.initial_prompt()))
        }
        .await;
        if let Err(ref error) = result {
            let _ = self.update(id, |record| {
                record.status = "failed".into();
                record.error = error.to_string();
                Ok(())
            });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_merge_preserves_user_settings_and_is_idempotent() -> Result<()> {
        let original = "# 用户说明\nmodel = \"gpt-6.1-sol\"\nmodel_provider = \"custom\"\n[model_providers.custom]\nname = \"用户供应商\"\nbase_url = \"http://127.0.0.1:1/v1\"\n";
        let ids = vec!["p".into()];
        let merged = merged_config(original, &ids, 15722)?;
        let parsed: toml::Value = toml::from_str(&merged)?;
        assert_eq!(parsed["model"].as_str(), Some("gpt-6.1-sol"));
        assert_eq!(
            parsed["model_providers"]["custom"]["name"].as_str(),
            Some("用户供应商")
        );
        assert!(merged.contains("# 用户说明"));
        assert_eq!(merged_config(&merged, &ids, 15722)?, merged);
        assert_ne!(provider_key("p"), provider_key("other"));
        let collision = format!(
            "[model_providers.{}]\nname=\"用户自建\"\n",
            provider_key("p")
        );
        assert!(merged_config(&collision, &ids, 15722).is_err());
        Ok(())
    }
    #[test]
    fn named_project_permissions_do_not_change_global_defaults() -> Result<()> {
        let text = "default_permissions=\"personal\"\nsandbox_mode=\"read-only\"\napproval_policy=\"on-request\"\n[permissions.personal]\nextends=\":read-only\"\n";
        let merged = merged_config(text, &["p".into()], 1)?;
        let config: toml::Value = toml::from_str(&merged)?;
        assert_eq!(config["sandbox_mode"].as_str(), Some("read-only"));
        assert_eq!(config["approval_policy"].as_str(), Some("on-request"));
        assert_eq!(config["default_permissions"].as_str(), Some("personal"));
        assert!(config["permissions"]
            .get(LEGACY_PROJECT_PERMISSIONS)
            .is_none());
        assert_eq!(
            config["permissions"]["personal"]["extends"].as_str(),
            Some(":read-only")
        );
        assert_eq!(merged_config(&merged, &["p".into()], 1)?, merged);
        Ok(())
    }
    /// 未配置权限时完全交由 Codex 解析默认值，不引入额外的全局权限配置。
    #[test]
    fn no_custom_permissions_or_default_are_added() -> Result<()> {
        for original in [
            "",
            "sandbox_mode=\"read-only\"\napproval_policy=\"on-request\"\n",
            "sandbox_mode=\"workspace-write\"\n",
        ] {
            let merged = merged_config(original, &["p".into()], 1)?;
            let config: toml::Value = toml::from_str(&merged)?;
            assert!(config.get("default_permissions").is_none());
            assert!(config.get("permissions").is_none());
            assert_eq!(merged_config(&merged, &["p".into()], 1)?, merged);
        }
        Ok(())
    }
    /// 用户在 Codex 中选择的默认权限属于用户配置，后台同步不得将其重置。
    #[test]
    fn explicit_default_permissions_are_preserved() -> Result<()> {
        for permission in [":read-only", ":workspace", ":danger-full-access"] {
            let original =
                format!("default_permissions=\"{permission}\"\napproval_policy=\"never\"\n");
            let merged = merged_config(&original, &["p".into()], 1)?;
            let config: toml::Value = toml::from_str(&merged)?;
            assert_eq!(config["default_permissions"].as_str(), Some(permission));
            assert_eq!(config["approval_policy"].as_str(), Some("never"));
            assert_eq!(merged_config(&merged, &["p".into()], 1)?, merged);
        }
        Ok(())
    }

    /// 清理导致冷启动失败的旧表，并将已有旧默认值转换为 Codex 内置工作区权限。
    #[test]
    fn legacy_project_permissions_are_removed_without_touching_user_profiles() -> Result<()> {
        let legacy = "[permissions.cc_switch_project]\nextends=\":workspace\"\n[permissions.cc_switch_project.network]\nenabled=false\n[permissions.cc_switch_project.filesystem]\n\":tmpdir\"=\"read\"\n\":slash_tmp\"=\"read\"\n";
        for prefix in [
            "",
            "default_permissions=\"cc_switch_project\"\n",
            "default_permissions=\":read-only\"\n",
        ] {
            let merged = merged_config(&format!("{prefix}{legacy}"), &["p".into()], 1)?;
            let config: toml::Value = toml::from_str(&merged)?;
            assert!(config.get("permissions").is_none());
            let expected = if prefix.is_empty() {
                None
            } else if prefix.contains(LEGACY_PROJECT_PERMISSIONS) {
                Some(":workspace")
            } else {
                Some(":read-only")
            };
            assert_eq!(
                config.get("default_permissions").and_then(|v| v.as_str()),
                expected
            );
            assert_eq!(merged_config(&merged, &["p".into()], 1)?, merged);
        }
        let original = format!("default_permissions=\"personal\"\n{legacy}\n[permissions.personal]\nextends=\":read-only\"\n[profiles.child]\ndefault_permissions=\"cc_switch_project\"\n");
        let merged = merged_config(&original, &["p".into()], 1)?;
        let config: toml::Value = toml::from_str(&merged)?;
        assert_eq!(config["default_permissions"].as_str(), Some("personal"));
        assert!(config["permissions"].get("personal").is_some());
        assert!(config["permissions"]
            .get(LEGACY_PROJECT_PERMISSIONS)
            .is_none());
        assert_eq!(
            config["profiles"]["child"]["default_permissions"].as_str(),
            Some(":workspace")
        );
        Ok(())
    }

    /// 持久化供应商也要同步清理，避免页面保存旧快照后再次污染 Codex 配置。
    #[test]
    fn provider_snapshots_use_builtin_permissions() -> Result<()> {
        let db = Database::memory()?;
        let provider = crate::provider::Provider::with_id(
            "p".into(),
            "测试供应商".into(),
            json!({"auth":{"OPENAI_API_KEY":"test-only"},"config":"model=\"test-model\"\ndefault_permissions=\"cc_switch_project\"\n[permissions.cc_switch_project]\nextends=\":workspace\"\n"}),
            None,
        );
        db.save_provider(&AppType::Codex, &provider)?;
        clean_provider_permissions(&db)?;
        let saved = db.get_provider_by_id("p", &AppType::Codex)?.unwrap();
        assert_eq!(
            saved.settings_config["auth"],
            provider.settings_config["auth"]
        );
        let config: toml::Value =
            toml::from_str(saved.settings_config["config"].as_str().unwrap())?;
        assert_eq!(config["default_permissions"].as_str(), Some(":workspace"));
        assert_eq!(config["model"].as_str(), Some("test-model"));
        assert!(config.get("permissions").is_none());
        clean_provider_permissions(&db)?;
        assert_eq!(
            db.get_provider_by_id("p", &AppType::Codex)?
                .unwrap()
                .settings_config,
            saved.settings_config
        );
        Ok(())
    }

    /// 交给真实 Desktop CLI 冷加载合并结果，覆盖仅显式 thread/start 无法发现的配置错误。
    #[tokio::test]
    #[ignore = "使用本机 Codex Desktop CLI，在独立配置目录冷启动"]
    async fn native_config_cold_start() -> Result<()> {
        let exe = crate::codex_config::codex_desktop_cli()
            .ok_or_else(|| anyhow!("未找到 Codex Desktop CLI"))?;
        let template = "[permissions.cc_switch_project]\nextends=\":workspace\"\n";
        let cases = [
            ("empty", "", None, "readOnly"),
            ("legacy-read", "sandbox_mode=\"read-only\"\napproval_policy=\"on-request\"\n", None, "readOnly"),
            ("legacy-write", "sandbox_mode=\"workspace-write\"\n", None, "readOnly"),
            ("missing-default", template, None, "readOnly"),
            ("personal-default", "default_permissions=\"personal\"\n[permissions.personal]\nextends=\":read-only\"\n", Some("personal"), "readOnly"),
            ("user-project-default", "default_permissions=\"cc_switch_project\"\n", Some(":workspace"), "workspaceWrite"),
        ];
        let fixtures = cases.into_iter().map(|(name, input, default, sandbox)| {
            Ok(json!({"name":name,"config":merged_config(input, &["p".into()], 15722)?,"default":default,"sandbox":sandbox}))
        }).collect::<Result<Vec<_>>>()?;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let mut child = tokio::process::Command::new("node")
            .arg(root.join("enhancement/scripts/test-native-config.mjs"))
            .arg("--codex")
            .arg(exe)
            .arg("--temp-root")
            .arg(std::env::temp_dir())
            .stdin(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        input
            .write_all(serde_json::to_string(&fixtures)?.as_bytes())
            .await?;
        input.shutdown().await?;
        drop(input);
        ensure!(child.wait().await?.success(), "Codex 配置冷启动回归失败");
        Ok(())
    }
    #[test]
    fn handoff_never_claims_a_turn_is_running() {
        let t = Task {
            engine: "codex_native".into(),
            thread_id: Uuid::new_v4().to_string(),
            model: "gpt-6.1-sol".into(),
            ..Default::default()
        };
        let response = handoff(&t, "只读分析");
        assert_eq!(response["started"], false);
        assert_eq!(
            response["visibility_action"]["tool"],
            "mcp__codex_app__set_thread_pinned"
        );
        assert_eq!(
            response["visibility_action"]["arguments"]["threadId"],
            t.thread_id
        );
        assert_eq!(
            response["next_action"]["arguments"]["threadId"],
            t.thread_id
        );
        assert!(response["next_action"]["arguments"]
            .get("thinking")
            .is_none());
    }
}
