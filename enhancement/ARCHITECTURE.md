# 原生子对话架构

## 当前执行链路

主 Codex 通过增强 MCP 提交任务、当前目录及模型设置。Rust 只校验配置并通过短生命周期 App Server 创建空白原生线程，不启动业务执行轮次。

MCP 返回 visibility_action 和 next_action。主 Codex 先调用宿主置顶工具让对话显示在侧栏，再通过宿主发送消息工具开始执行。等待和结果读取也使用 Codex 宿主接口。缺少所需接口时明确报告未执行，不回退后台 Worker。

每条子对话的模型供应商标识绑定 CC Switch 供应商，走专属本机 Responses 路由。真实上游认证与网络设置由官方代理处理。供应商开关、请求并发和会话折叠由增强桥接层处理。

## 模块边界

- native.rs 负责配置合并、短生命周期准备及宿主交接信息。
- app_server.rs 负责可执行文件检测及受控进程环境。
- worker.rs 负责初始模型、强度、目录及项目权限记录。
- mcp.rs 负责本机认证、工具发现和结构化交接。
- bridge/proxy.rs 集中负责路由注册、认证、响应流租约、供应商绑定、请求并发和折叠接入。
- bridge/lifecycle.rs 集中负责启动、退出、MCP 后台同步和升级保护。
- folding.rs 保留独立的安全折叠，folding/tests.rs 集中维护缓存、完整性与状态恢复回归。
- persistence.rs 和 schema.sql 负责独立增强数据库。
- commands.rs 和前端扩展只提供供应商功能配置，保留折叠状态清理接口。旧管理页面、重复任务接口和未使用组件已删除。

旧后台调度、执行、目录授权及桌面内的重复聊天表单已移除。历史数据库记录保留，旧记录不会重新执行。

## 原生界面的实际约束

当前 Desktop 普通列表会过滤专属模型供应商标识，故新增子对话自动固定到侧栏置顶区。没有修改 Desktop 的列表过滤逻辑、内部数据库或应用包。

子对话使用 Codex 内置权限，写入选择 :workspace，只读选择 :read-only。thread/settings/update 持久化相同选择，approvalPolicy 为 on-request，approvalsReviewer 为 user。需要额外权限时在 Codex 审批，不自动批准。内置工作区权限的临时目录及其他边界由 Codex 定义，增强模块不添加自定义限制或权限表。已有 cc_switch_project 配置仅用于清理迁移。被管理策略禁止或返回权限不匹配时明确失败，不回退全盘权限。增强模块不提供跨原生会话文件锁，多条可写对话需避免同时修改同一文件。

配置表中的并发控制的是 HTTP 模型请求，任务状态 codex_managed 只表示由 Codex 管理，不表示运行中或已完成。CC Switch 不保存或推测原生执行结果及内部推理内容。

## 升级维护

官方产品接入仅涉及 10 个文件，另有 1 个测试模拟接口注册文件。App 和侧栏没有增强改动。业务代码位于三个独立目录，前端公开入口为 index.ts，后端适配入口为 bridge 模块。integration-manifest.json 记录全部接入次数及测试。

check-integration.mjs 校验缺失、重复和清单外改动，export-overlay.mjs 导出增强目录与最小官方补丁。prepare-upgrade.mjs 在独立 worktree 三方应用补丁并执行接入检查，不覆盖当前项目。使用步骤见 UPGRADE.md。

升级后执行 Rust 单元测试、独立模拟上游测试、前端测试、类型检查，再验证当前 Desktop 的准备、置顶、发送、续聊及供应商固定行为。真实模型联调当前仅验证 gpt-6.1-sol。
