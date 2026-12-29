//! Windows 独立版使用专属配置目录，避免升级或改写正在运行的官方版本。
use crate::Database;

/// 在初始化配置缓存及后台线程前指定独立目录，只对本进程及子进程生效。
pub(crate) fn isolate_profile() {
    let base = dirs::data_local_dir().expect("无法定位当前用户的本地应用数据目录");
    std::env::set_var("CC_SWITCH_TEST_HOME", base.join("CCSwitchEnhanced"));
}

/// 只在创建全新数据库时选择独立端口，之后始终保留用户保存的设置。
pub(crate) fn init_proxy(db: &Database) -> anyhow::Result<()> {
    tauri::async_runtime::block_on(async {
        let mut config = db.get_global_proxy_config().await?;
        config.listen_port = 15722;
        config.proxy_enabled = false;
        db.update_global_proxy_config(config).await?;
        Ok(())
    })
}
