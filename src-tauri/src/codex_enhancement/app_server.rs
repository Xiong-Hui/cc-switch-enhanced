//! 定位 Codex 可执行文件并构造原生线程准备进程，业务执行交给 Desktop。
use super::*;
use tokio::process::Command;
/// 优先解析 npm 的真实二进制，避免用命令解释器拼接用户输入。
pub(super) fn executable(s: &Settings) -> Result<PathBuf> {
    if !s.executable.trim().is_empty() {
        let p = dunce::canonicalize(s.executable.trim())?;
        ensure!(
            p.is_file()
                && p.file_name()
                    .and_then(|v| v.to_str())
                    .is_some_and(|v| v.eq_ignore_ascii_case("codex.exe")),
            "请选择 codex.exe"
        );
        return Ok(p);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .collect::<Vec<_>>();
    for sub in ["node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe","codex.exe"]{for d in &dirs{let p=d.join(sub);if p.is_file(){return Ok(p)}}}
    anyhow::bail!("未找到独立 Codex，请手动选择 codex.exe")
}
pub(super) fn command(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.env_clear();
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "COMSPEC",
        "PATHEXT",
        "ProgramFiles",
        "ProgramData",
        "SystemDrive",
    ] {
        if let Some(v) = std::env::var_os(key) {
            cmd.env(key, v);
        }
    }
    cmd.kill_on_drop(true);
    cmd
}
