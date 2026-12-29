//! 将随程序发布的技能安装到当前 Codex 用户目录，供输入框直接选择。
use super::*;
use std::collections::BTreeMap;

const OWNER: &str = "cc-switch-codex-enhancement";
const NAME: &str = "cc-switch-workers";
const MANIFEST: &str = ".cc-switch-managed.json";
const ASSETS: [(&str, &str); 2] = [
    (
        "SKILL.md",
        include_str!("../../../enhancement/skills/cc-switch-workers/SKILL.md"),
    ),
    (
        "agents/openai.yaml",
        include_str!("../../../enhancement/skills/cc-switch-workers/agents/openai.yaml"),
    ),
];
static INSTALL_LOCK: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    managed_by: String,
    files: BTreeMap<String, String>,
}

/// 只接收运行时解析的 Codex 用户目录，技能中不持久化该机器的实际位置。
pub(super) fn install(home: &Path) -> Result<bool> {
    let _guard = INSTALL_LOCK.lock().unwrap();
    let directory = home.join("skills").join(NAME);
    // 用户自行链接的同名技能属于用户管理，不能通过自动更新写入它的目标目录。
    for path in [directory.clone(), directory.join("agents")] {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            ensure!(
                !meta.file_type().is_symlink(),
                "同名技能由链接管理，已保留用户的虚拟子代理技能"
            );
        }
    }
    let marker = directory.join(MANIFEST);
    if let Ok(meta) = std::fs::symlink_metadata(&marker) {
        ensure!(
            meta.is_file() && !meta.file_type().is_symlink(),
            "技能归属文件无法安全更新，已保留现有文件"
        );
    }
    let previous = match std::fs::read_to_string(&marker) {
        Ok(text) => {
            let manifest: Manifest = serde_json::from_str(&text)
                .map_err(|_| anyhow!("技能归属记录损坏，已保留现有虚拟子代理技能"))?;
            ensure!(
                manifest.managed_by == OWNER,
                "同名技能不属于增强版，未覆盖用户技能"
            );
            Some(manifest)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let mut writes = Vec::new();
    let mut hashes = BTreeMap::new();
    for (relative, desired) in ASSETS {
        let path = directory.join(relative);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            ensure!(
                meta.is_file() && !meta.file_type().is_symlink(),
                "同名技能文件无法安全更新，已保留用户文件"
            );
        }
        let current = match std::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        if let Some(ref text) = current {
            // 更新前核对上次安装摘要，保留用户后续修改，不靠文件名判断归属。
            let unchanged =
                previous.as_ref().and_then(|m| m.files.get(relative)) == Some(&digest(text));
            ensure!(
                text == desired || unchanged,
                "虚拟子代理技能存在用户修改或同名文件，未自动覆盖"
            );
        }
        hashes.insert(relative.to_string(), digest(desired));
        if current.as_deref() != Some(desired) {
            writes.push((path, current, desired));
        }
    }
    let manifest = serde_json::to_string_pretty(&Manifest {
        managed_by: OWNER.into(),
        files: hashes,
    })?;
    let marker_changed =
        std::fs::read_to_string(&marker).ok().as_deref() != Some(manifest.as_str());
    let changed = !writes.is_empty() || marker_changed;
    for (path, before, desired) in writes {
        ensure!(
            std::fs::read_to_string(&path).ok() == before,
            "技能正在被其他操作修改，请稍后重试"
        );
        crate::config::write_text_file_private(&path, desired)?;
    }
    // 最后提交摘要，部分写入后可按实际内容继续安装，不把半成品标记为完整安装。
    if marker_changed {
        crate::config::write_text_file_private(&marker, &manifest)?;
    }
    Ok(changed)
}

/// 优先遵循本进程 CODEX_HOME，未指定时复用 CC Switch 已有的 Codex 目录设置。
pub(super) fn current_home() -> PathBuf {
    std::env::var_os("CODEX_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(crate::codex_config::get_codex_config_dir)
}

/// 已注册 MCP 的升级环境同样需要安装技能，每个用户目录在本次启动成功同步一次。
pub(super) fn sync_once(home: PathBuf, installed_home: &mut Option<PathBuf>) -> Result<bool> {
    if installed_home.as_ref() == Some(&home) {
        return Ok(false);
    }
    let changed = install(&home)?;
    *installed_home = Some(home);
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 补装与 MCP 注册状态无关，目录改变时重新同步，安装失败后仍可重试。
    #[test]
    fn startup_sync_installs_existing_mcp_profiles_and_can_retry_conflicts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let a = temp.path().join("已有 MCP 配置");
        let b = temp.path().join("另一个用户目录");
        let mut installed = None;
        assert!(sync_once(a.clone(), &mut installed)?);
        assert!(!sync_once(a.clone(), &mut installed)?);
        assert!(sync_once(b.clone(), &mut installed)?);
        let conflict = temp.path().join("冲突目录");
        let file = conflict.join("skills").join(NAME).join("SKILL.md");
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(&file, "用户技能")?;
        assert!(sync_once(conflict.clone(), &mut installed).is_err());
        assert_eq!(installed, Some(b));
        std::fs::write(file, ASSETS[0].1)?;
        assert!(sync_once(conflict.clone(), &mut installed)?);
        assert_eq!(installed, Some(conflict));
        Ok(())
    }

    /// 同一程序在不同电脑或用户目录安装，不需要修改技能文件中的路径。
    #[test]
    fn installs_in_requested_home_and_repeated_sync_is_idempotent() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let a = temp.path().join("用户 A");
        let b = temp.path().join("用户 B");
        assert!(install(&a)?);
        assert!(!install(&a)?);
        assert!(install(&b)?);
        for (relative, expected) in ASSETS {
            assert_eq!(
                std::fs::read_to_string(a.join("skills").join(NAME).join(relative))?,
                expected
            );
            assert_eq!(
                std::fs::read_to_string(b.join("skills").join(NAME).join(relative))?,
                expected
            );
            assert!(!expected.contains(temp.path().to_str().unwrap()));
        }
        Ok(())
    }

    /// 同名用户技能不被替换，自动安装失败也不删除已有文件。
    #[test]
    fn preserves_unmanaged_and_user_modified_skills() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("skills").join(NAME).join("SKILL.md");
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(&file, "用户自定义技能")?;
        assert!(install(temp.path()).is_err());
        assert_eq!(std::fs::read_to_string(&file)?, "用户自定义技能");
        let managed = tempfile::tempdir()?;
        install(managed.path())?;
        let yaml = managed
            .path()
            .join("skills")
            .join(NAME)
            .join("agents/openai.yaml");
        std::fs::write(&yaml, "用户调整后的界面")?;
        assert!(install(managed.path()).is_err());
        assert_eq!(std::fs::read_to_string(yaml)?, "用户调整后的界面");
        Ok(())
    }

    /// 上一版本未被用户修改的文件可以更新，重试时能补齐尚未完成的文件。
    #[test]
    fn upgrades_owned_files_and_recovers_partial_install() -> Result<()> {
        let temp = tempfile::tempdir()?;
        install(temp.path())?;
        let root = temp.path().join("skills").join(NAME);
        std::fs::write(root.join("SKILL.md"), "旧版随包技能")?;
        let marker = root.join(MANIFEST);
        let mut previous: Manifest = serde_json::from_str(&std::fs::read_to_string(&marker)?)?;
        previous
            .files
            .insert("SKILL.md".into(), digest("旧版随包技能"));
        std::fs::write(&marker, serde_json::to_string(&previous)?)?;
        std::fs::remove_file(root.join("agents/openai.yaml"))?;
        assert!(install(temp.path())?);
        assert!(!install(temp.path())?);
        assert_eq!(std::fs::read_to_string(root.join("SKILL.md"))?, ASSETS[0].1);
        Ok(())
    }

    /// 菜单使用中文名称，依赖只声明服务器标识，不固定本机 URL。
    #[test]
    fn skill_metadata_is_valid_and_bound_to_expected_servers() -> Result<()> {
        let yaml: serde_yaml::Value = serde_yaml::from_str(ASSETS[1].1)?;
        assert_eq!(
            yaml["interface"]["display_name"].as_str(),
            Some("虚拟子代理")
        );
        assert!(yaml["interface"]["default_prompt"]
            .as_str()
            .unwrap()
            .contains("$cc-switch-workers"));
        let dependencies = yaml["dependencies"]["tools"].as_sequence().unwrap();
        for expected in ["cc_switch_workers", "codex_app"] {
            assert!(dependencies
                .iter()
                .any(|d| d["value"].as_str() == Some(expected)));
        }
        assert!(dependencies.iter().all(|d| d.get("url").is_none()));
        let frontmatter = ASSETS[0]
            .1
            .strip_prefix("---\n")
            .unwrap()
            .split_once("\n---")
            .unwrap()
            .0;
        let meta: serde_yaml::Value = serde_yaml::from_str(frontmatter)?;
        assert_eq!(meta["name"].as_str(), Some(NAME));
        assert!(!meta["description"].as_str().unwrap().is_empty());
        Ok(())
    }
}
