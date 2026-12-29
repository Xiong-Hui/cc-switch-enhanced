# 原生子对话实现与验证

## 执行流程

1. 主 Codex 传入实际模型和推理强度。目录优先使用本次调用参数及元数据，参数省略时按本次线程 ID 只读读取当前 Codex 会话目录。
2. CC Switch 校验供应商功能开关和模型，直接使用目录，不创建授权白名单。
3. 短生命周期 App Server 与 Desktop 共享会话目录，通过 thread/start 创建空白原生线程并命名。
4. 校验返回的供应商、目录和沙箱设置后退出准备进程，全程不调用 turn/start。
5. MCP 返回真实 thread_id、started=false 和宿主发送消息参数。
6. 主 Codex 通过 send_message_to_thread 开始执行，使用 wait_threads 和 read_thread 回收结果。
7. 用户在原生子对话中继续回复、查看输出和调整设置。

不直接修改 Desktop 数据库、会话记录或应用包，不重启 Desktop，不回退后台执行器。

## 目录和权限

目录在运行时从本次主对话读取。显式 cwd 省略时，解析 MCP 元数据的 threadId，再精确查询 Codex 状态库的 threads.cwd。状态库位置复用官方定位代码，支持用户当前 CODEX_HOME、sqlite_home 及标准配置目录，不写死任何机器路径，不扫描最近活跃会话。确实没有本次会话信息时提示 Codex 自动补齐当前目录，不创建错误目录下的任务。相对路径及整个磁盘仍拒绝。允许项目级 .codex/config.toml，按 Desktop 正常配置处理。

CC Switch 的重复子代理任务页已删除，用户直接在 Codex 操作。供应商功能区与页面共用“保存”，草稿校验成功后先保存供应商，再保存增强数据库中的功能策略。第二步失败会明确提示部分保存并保留编辑页供重试。用户取消编辑时不保存草稿。功能区尚未加载且未被编辑时，保存主配置会保留原功能策略。

新建会话使用 Codex 内置 :workspace 工作区权限，阅读检查任务使用 :read-only。通过 thread/settings/update 持久化内置权限，审批模式为 on-request，审核人为 user，需要额外权限时在 Codex 等待用户批准。增强版不创建自定义权限，不自动批准，不额外改写临时目录等内置边界。准备阶段不执行业务操作，原生执行阶段的审批、停止与后续权限调整由 Desktop 管理。工作区锁不再由增强模块提供，多条可写对话需要分工避免同时改同一文件。

## 供应商隔离

每个供应商分配 cc_switch_native_ 前缀的本机供应商配置，专属 URL 绑定 CC Switch 供应商 ID。真实密钥留在代理内，临时本机凭据在入口校验后剥离。原生对话切换模型仅允许该供应商已配置模型。

仅添加增强模块拥有的 model_providers 表，不创建 permissions 表，不补写默认权限。清理旧增强版的 cc_switch_project 配置，已有默认值如指向它则改为内置 :workspace。其他默认权限、模型和认证保持原样，同名用户供应商表冲突会拒绝覆盖。初次修改备份为增强数据目录中的 native-config-before-first-sync.toml。

## 验证记录

早期能力探测已确认空白原生线程可以由 Desktop 接手并执行，且保留只读上下文。外部 App Server 自己执行的实时事件不能可靠映射到 Desktop，因此正式流程严禁在准备进程执行业务。

本轮实际通过增强版 MCP 创建三个原生线程，再由 Desktop 并行执行，三条任务开始时间相同，各自返回独立验证码。模型全部使用 gpt-6.1-sol，工作目录与主对话一致，无首次目录确认。

本轮线程 A 为 01a2c140-b9a0-7631-87ca-de17ff43a28b，B 为 01a2c140-bc22-7293-972d-c57d16390079，C 为 01a2c140-be78-74f2-be8e-d1102d3d8a73。三个任务的开始时间均为 1798538586，分别在 3 至 4 秒后完成。

会话元数据确认保存了 cc_switch_native_ 专属模型供应商标识。单独本机模拟测试还验证了切换全局供应商后，专属路由仍命中固定供应商。原生运行状态由 Desktop 返回，不由 CC Switch 推测。

当前供应商仅验证 gpt-6.1-sol，不能据此声称其他模型可用。Desktop 界面手工停止和用户切换其他可用模型需另行验证。

## 自动化回归

- 配置合并保留用户内容，重复同步幂等，冲突不覆盖。
- 首次目录不需授权，允许项目配置，拒绝非法目录和权限越界参数。
- 本机模拟验证专属供应商路由、凭据剥离、功能关闭与模型限制。
- 原有折叠样本验证 80、81、95、96、160 段及重复历史。
- 原生准备不发送业务请求，交接响应不宣称执行已开始。
- 前端没有项目授权、后台创建或回复入口。

本机测试与构建日志独立保存，不属于程序运行依赖。

## 本轮发现并修正的问题

真实 Codex 配置存在多个 MCP 时，CLI 的带引号点路径会被当成服务器名称而报 invalid transport。准备进程改用 mcp_servers={} 的整表临时覆盖，用户原配置不变。已使用真实配置完成原生创建验证，并添加含 MCP 配置的独立回归样本。

独立 Windows 沙箱测试确认只读模式拒绝目录内外写入，workspace-write 允许目录内并拒绝目录外。本机脚本最初继承 Desktop 的内部 Core 环境变量导致包身份错误，改用与产品代码相同的环境白名单后解决。该早期结果仅覆盖独立沙箱实现。后续具名项目权限方案及跨进程恢复验收见本文末尾，覆盖了原先的只读准备限制。

安装包交付形式为可直接运行的 Windows x64 EXE，不需要开发服务器或额外 Node.js 代理。升级前备份 EXE、独立 SQLite 与 Codex 配置，不重启 Desktop。

## Codex 侧栏展示

当前 Desktop 的普通对话列表会过滤不同于主配置的模型供应商标识。原生线程虽然能执行和读取，但不会自动进入普通列表。已验证通过 codex_app.set_thread_pinned 固定后，三个原生子对话均出现在侧栏置顶区，并关联到主对话项目。

MCP 现在返回 visibility_action 和 next_action。主对话须先执行置顶动作，再发送任务。创建成功仍只代表准备完成，不代表任务已启动。不要将该实现描述成已改变 Desktop 的普通列表筛选行为。

为确保现有环境重启后继续使用用户确认可用的模型，部署时把星驰供应商默认模型从 gpt-6.3-astra 同步为 gpt-6.1-sol。真实 Key、API 地址和代理设置未修改，主会话原本使用的 Sol 与 high 设置保留。

## 最终交付复核

2026 年 12 月 29 日上一轮已替换并启动仓库根目录的 CC-Switch-Enhanced.exe，未重启 Codex Desktop。该轮发布文件与运行文件的 SHA256 均为 4B39D607498F387B5EEDE1591781F41AC1D0EE0677168BA932059576D82FE129。

新版服务实际返回 visibility_action 和 next_action，随后完成侧栏置顶和原生发送。最终验收对话为 01a2c151-9700-7c41-b710-0a083ec48aca，使用 gpt-6.1-sol，在主对话目录中返回 CCSE-FINAL-DELIVERY-OK。该次验收未调用项目工具，也未修改项目文件。

最终源码通过 11 项 Rust 单元测试，并单独通过原先忽略的本机模拟端到端测试，包含六组折叠出站核验。部署前后 Codex 配置与供应商配置比较一致。此前 24 项前端测试和 TypeScript 检查通过，本次侧栏交接修改仅涉及 Rust 和说明文档。

该轮备份目录名为 native-conversations-backup-20261229-182056。验收证据为 native-delivery-acceptance.json、native-config-preservation.json 和 native-e2e-delivery.log，与备份分别保存在本机测试目录中，不要求其他电脑保留相同目录。

仍只验证 Sol 模型。Desktop 重启后的恢复和界面停止按钮尚未手动验收。该历史版本使用只读准备。后续版本的自动项目授权方案见本文末尾。

## 目录自动读取及统一保存复核

2026 年 12 月 29 日本轮使用新版 MCP 省略 cwd 参数创建原生子对话，成功精确跟随当前主对话目录。验收线程为 01a2c169-77e3-7301-94db-eca896881e3a，模型为 gpt-6.1-sol，最终返回 CCSE-AUTO-CWD-OK，全程没有项目工具调用或文件修改。记录在 context-save-native-acceptance.json。

已删除 CC Switch 的重复子代理任务页，供应商功能草稿接入供应商页面的保存入口。75 项前端测试、12 项 Rust 单元测试、独立端到端折叠回归及 TypeScript 类型检查通过。实际页面测试确认修改参数仅更新草稿，数据库值未变。随后窗口工具连续报告 failed to activate captured window，停止界面操作并重启增强版丢弃草稿，因此本轮未完成真实点击保存的界面验收。统一保存、取消与部分失败行为已由自动化测试覆盖。

以 native-conversations-backup-20261229-184710 为本轮基准，确认 Codex 配置、供应商配置、功能策略及网络设置保持一致。测试折叠收益最终仍为 6。本轮部署文件与发布文件哈希一致，运行端口为 15722，未重启 Codex Desktop。配置复核记录在 context-save-config-preservation.json。

构建脚本移除了固定的本机工具目录及工具版本，使用仓库相对位置、用户环境变量与本机工具安装信息解析目录。运行时路径继续动态获取。仅复制 EXE 到含空格的新目录并使用该目录启动后，程序与本地代理均正常启动，随后恢复从原位置运行，记录在 context-save-portable-smoke.json。此测试未复制源码、node_modules 或开发工具。尚未在另一台实体电脑做迁移验收，不能将本机通过描述为跨机器实测通过。

新构建脚本以相对路径参数完成 Release 构建，并已部署运行，最终发布文件与运行文件的 SHA256 均为 5CD1F4099261F51A24FA54D931D1EDE8752AF5A76C11437D50FE7429A215F3F7。最终 EXE 再次通过单文件换目录启动验证。使用该版本省略 cwd 创建的线程 01a2c177-1fff-7911-8c96-ef61db801004 在 Codex 完成执行并返回 CCSE-PORTABLE-FINAL-OK，记录在 context-save-final-native-acceptance.json。

## 虚拟子代理技能入口验收

2026 年 12 月 29 日新增 cc-switch-workers 用户技能，菜单中文名称为“虚拟子代理”，通过 $cc-switch-workers 显式调用。技能默认保留自动发现能力，创建入口固定使用增强版 MCP，随后按交接响应置顶并发送原生子对话。技能不包含固定工作区、端口、密钥或本机 Token。

技能源文件位于 enhancement/skills/cc-switch-workers，随 EXE 编译。MCP 注册和已注册环境的启动维护均会检查安装，使用当前 CODEX_HOME 或既有 Codex 目录设置。安装记录保存文件摘要，只更新未被用户修改的托管文件，同名自定义技能和用户修改均保留。技能安装冲突不会阻断 MCP 和模型请求。

本轮发现仅在注册 MCP 时安装会遗漏已有注册的升级环境，已修复启动补装并增加重试测试。最终程序在真实用户目录自动安装后，独立 Codex App Server 的 skills/list 返回该技能 enabled=true、scope=user，以及正确的中文界面信息与依赖。该验证只读取技能列表，没有创建新业务对话或发送模型请求。未自动点击 Codex Desktop 的技能菜单，也未重启 Desktop。

本轮本机旧 xingchi_workers 在 Codex 配置和 CC Switch 数据库中的 Codex 开关已停用，旧脚本与其他应用开关保留。迁移仅作用于本机，不会在其他电脑自动停用同名用户 MCP。初次配置和数据库备份目录名为 worker-skill-backup-1798543673779，最终部署前备份目录名为 worker-skill-final-backup-1798544115986。

最终通过 17 项 Rust 单元测试、独立端到端折叠回归、4 项隔离迁移验证及技能 YAML 校验。新版 MCP 的 tools/list 返回原生子对话说明，cwd 为可选，支持 current_model，并且不再发布旧的 close_worker 工具。已打开的旧聊天可能仍保留之前加载的工具说明，文件更新不代表能够强制替换正在进行的聊天上下文。

最终部署 EXE 与 Release 文件的 SHA256 均为 9FEADC21227BE3EB12133AB6125CB424CD053B72B772F44BDAD8FD3C3C6B2C50。本轮复核确认供应商配置、认证、网络设置和功能策略没有发生非预期变化。证据为 worker-skill-discovery.json、worker-skill-live-mcp.json、worker-skill-final-verification.json、worker-skill-rust-tests.log、worker-skill-e2e.log 和 worker-skill-release-build.log，均独立保存在本机测试目录。
## 历史验收记录（自动项目权限已移除）

2026 年 12 月 29 日，自动项目权限改用独立具名配置 cc_switch_project。使用本机 Codex Desktop 内置 CLI 0.180.0-alpha.5.1 生成的实验协议 Schema 核对 permissionProfile/list、thread/start 的 permissions 和 thread/settings/update。准备进程启用 experimentalApi，选择并校验允许的权限，命名后持久化设置并退订，全程不启动业务 Turn。

模板继承工作区权限，关闭命令网络访问，并将系统临时目录标记为只读。隔离测试在第二个 App Server 进程中不传权限覆盖地恢复线程，确认仍为 workspaceWrite、approvalPolicy=never。实际命令验证项目内写入成功，项目外写入被拒绝。显式只读线程恢复后仍不能在项目内外写入。测试没有读取认证或调用模型。回归入口为 enhancement/scripts/test-native-permissions.mjs，运行时通过 --codex 和 --temp-root 指定测试环境，不固定机器路径。

真实交接使用已部署新版 MCP 创建隔离测试线程 01a2c1c4-8ef3-7663-92a2-6101f582e5f0，再由 Codex 宿主发送任务。gpt-6.1-sol 成功创建并读回 permission-check.txt，内容为 CCSE-AUTO-PERMISSIONS-OK。第二轮只执行一次项目外写入尝试，返回 OUTSIDE-DENIED，外部测试文件不存在，期间没有人工审批。验收结束后已取消置顶并归档该测试对话。未修改真实项目文件，未重启 Codex Desktop。

供应商文件权限行和随页面保存说明已删除。运行界面的可访问性快照确认两处均不存在，原供应商保存入口和虚拟子代理参数仍在。统一保存、取消不落库与失败重试行为未改动。

通过 TypeScript 类型检查、196 项相关前端测试、21 项 Rust 单元测试、独立本机端到端测试及 8 项升级工具测试。新版 EXE 已替换并启动，根目录、release 目录与构建产物 SHA256 均为 CC7FF79957888CD1DB09A19D8BF7E59E151DDE76CDA64DE99291417973903EE5。部署前后供应商配置、功能策略及现有 Codex 配置一致，仅添加具名项目权限。备份目录名为 auto-permissions-deploy-20261229-202629，包含旧 EXE、数据库一致备份、原 Codex 配置和核验报告。

自动权限适用于新建子对话，不批量修改用户已有对话的设置。继续已有对话时不重新设置权限。该权限接口仍属于本机版本的实验能力，其他 Codex 版本或托管策略需要重新验证，不支持时明确失败，不使用全盘访问回退。
