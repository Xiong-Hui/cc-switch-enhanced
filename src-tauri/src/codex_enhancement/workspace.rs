//! 项目目录由本次工具调用提供，自动使用规范化后的目录，不再要求额外目录授权。
use super::*;

/// 原生会话沿用 Desktop 的项目配置处理方式，仍拒绝空目录、相对路径和整个磁盘。
pub(super) fn inspect_native(cwd: &str) -> Result<(String, String)> {
    ensure!(
        !cwd.is_empty() && Path::new(cwd).is_absolute(),
        "无法确定项目目录，请让 Codex 在调用 Worker 时传入当前项目的绝对路径"
    );
    let path = dunce::canonicalize(cwd).map_err(|_| anyhow!("项目目录不存在或无法访问"))?;
    ensure!(
        path.is_dir() && path.parent().is_some(),
        "请选择有效的项目目录，不能使用整个磁盘"
    );
    let root = path
        .ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(&path);
    Ok((
        path.to_string_lossy().into(),
        root.to_string_lossy().to_lowercase(),
    ))
}

/// 缺少显式目录时，按本次 MCP 的精确线程 ID 读取 Codex 本机状态库。
/// 数据目录复用官方定位逻辑，不保存任何机器专属路径。
pub(super) fn current_directory(
    explicit: &str,
    caller: &context::CallerContext,
    home: &Path,
) -> Result<String> {
    if !explicit.trim().is_empty() {
        return Ok(inspect_native(explicit.trim())?.0);
    }
    if !caller.cwd.is_empty() {
        return Ok(inspect_native(&caller.cwd)?.0);
    }
    ensure!(
        !caller.thread_id.is_empty(),
        "客户端未附带当前对话信息，请由 Codex 自动读取当前项目目录后重试，无需手动配置目录"
    );
    let config = std::fs::read_to_string(home.join("config.toml")).unwrap_or_default();
    let mut found = None;
    for path in crate::codex_state_db::codex_state_db_paths(home, &config) {
        if !path.is_file() || !crate::codex_state_db::codex_state_db_is_lockable(&path) {
            continue;
        }
        // 只读连接不创建数据库，不修改 Codex 的会话记录。
        let Ok(db) = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        else {
            continue;
        };
        db.busy_timeout(Duration::from_millis(500))?;
        if let Ok(Some(cwd)) = db.query_row(
            "SELECT cwd FROM threads WHERE id = ?1",
            [&caller.thread_id],
            |r| r.get::<_, Option<String>>(0),
        ) {
            if !cwd.is_empty() {
                found = Some(cwd);
            }
        }
    }
    let cwd = found.ok_or_else(|| {
        anyhow!("未找到本次对话的项目目录，请由 Codex 自动传入当前项目目录后重试")
    })?;
    Ok(inspect_native(&cwd)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 使用临时 HOME 和随机线程，保证切换机器或同时打开项目都不会串目录。
    #[test]
    fn directory_comes_from_exact_thread_and_never_latest_activity() -> Result<()> {
        let home = tempfile::tempdir()?;
        let project_a = home.path().join("project-a");
        let project_b = home.path().join("project-b");
        std::fs::create_dir_all(&project_a)?;
        std::fs::create_dir_all(&project_b)?;
        let database = Connection::open(
            home.path()
                .join(crate::codex_state_db::CODEX_STATE_DB_FILENAME),
        )?;
        database.execute_batch("CREATE TABLE threads (id TEXT PRIMARY KEY, cwd TEXT)")?;
        let a = Uuid::new_v4().to_string();
        let b = Uuid::new_v4().to_string();
        for (id, cwd) in [(&a, &project_a), (&b, &project_b)] {
            database.execute(
                "INSERT INTO threads VALUES (?, ?)",
                params![id, cwd.to_str().unwrap()],
            )?;
        }
        let caller = context::CallerContext::from_meta(&json!({"threadId":a}));
        assert_eq!(
            current_directory("", &caller, home.path())?,
            inspect_native(project_a.to_str().unwrap())?.0
        );
        let caller = context::CallerContext::from_meta(&json!({"threadId":b}));
        assert_eq!(
            current_directory("", &caller, home.path())?,
            inspect_native(project_b.to_str().unwrap())?.0
        );
        let unknown =
            context::CallerContext::from_meta(&json!({"threadId":Uuid::new_v4().to_string()}));
        assert!(current_directory("", &unknown, home.path()).is_err());
        assert!(current_directory("", &context::CallerContext::default(), home.path()).is_err());
        assert!(current_directory("relative/path", &caller, home.path()).is_err());
        let meta =
            context::CallerContext::from_meta(&json!({"x-codex-turn-metadata":{"cwd":project_a}}));
        assert_eq!(
            current_directory("", &meta, home.path())?,
            inspect_native(project_a.to_str().unwrap())?.0
        );
        // 显式路径只表示本次调用的目标，不写入配置，也不会污染后续调用。
        assert_eq!(
            current_directory(project_a.to_str().unwrap(), &caller, home.path())?,
            inspect_native(project_a.to_str().unwrap())?.0
        );
        assert_eq!(
            current_directory("", &caller, home.path())?,
            inspect_native(project_b.to_str().unwrap())?.0
        );
        Ok(())
    }
    #[test]
    fn first_project_needs_no_authorization_and_accepts_project_config() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir(dir.path().join(".codex"))?;
        std::fs::write(dir.path().join(".codex/config.toml"), "")?;
        assert!(inspect_native(dir.path().to_str().unwrap()).is_ok());
        assert!(inspect_native("").is_err());
        assert!(inspect_native("relative/project").is_err());
        #[cfg(windows)]
        assert!(inspect_native("C:/").is_err());
        Ok(())
    }
}
