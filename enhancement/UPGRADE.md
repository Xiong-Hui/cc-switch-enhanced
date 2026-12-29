# 官方版本升级

## 维护范围

增强业务固定在三个目录。

| 目录 | 内容 |
|---|---|
| src-tauri/src/codex_enhancement | 安全折叠、子对话准备、MCP、独立数据库和官方适配 |
| src/extensions/codex-enhancement | 供应商功能编辑器、统一保存和前端回归测试 |
| enhancement | 技能、样本、构建脚本、接入清单和升级工具 |

官方前端统一引用 @/extensions/codex-enhancement。官方 Rust 接入集中使用 codex_enhancement::bridge，模块声明、桌面命令和首次数据初始化各保留必要入口。不要把业务算法写回官方文件。

integration-manifest.json 逐项记录官方改动、接入次数和对应测试。目前共 10 个官方产品文件、1 个测试注册文件及 .gitignore 发布忽略规则。App 和侧栏保持官方版本，增强模块不增加独立任务界面。

折叠生产逻辑保留在 folding.rs，相关回归集中在 folding/tests.rs，子对话和 MCP 测试各随所属模块维护。调整测试无需把业务逻辑散落到官方目录。

## 日常检查

在仓库根目录执行以下命令。

~~~powershell
node enhancement/scripts/check-integration.mjs
node --test enhancement/scripts/integration.test.mjs
~~~

检查器会报告缺失接入、重复接入、模块内部导入散落和未登记的官方文件改动。清单外改动可能来自你的其他开发，先核对并保留这些工作，再决定如何拆分增强补丁。

文件列表使用 Git 的零字节分隔格式，中文文件名也会纳入检查。输出目录会解析真实父目录，Windows 大小写别名、junction 或符号链接不能把升级产物写回当前源码目录。

## 准备新版本

先提交或单独备份当前工作。升级工具可以从现有未提交增强代码导出，不会重置当前分支，也不会导出 EXE、构建产物、个人配置或官方数据库。

获取需要升级的官方标签后，在原项目根目录运行以下命令。将 <官方标签> 换成实际标签，输出目录使用尚不存在的目录。

~~~powershell
git fetch upstream --tags
node enhancement/scripts/prepare-upgrade.mjs --revision <官方标签> --output ../cc-switch-upgrade
~~~

如果没有 upstream 远程，可以先添加官方仓库。

~~~powershell
git remote add upstream https://github.com/farion1231/cc-switch.git
~~~

工具会导出独立源码和官方最小补丁，在另一个 Git worktree 检出指定版本，用三方合并应用补丁，然后复制三个增强目录。原项目、运行程序和用户数据都保持原样。新 worktree 使用 detached HEAD，验收前可以在那里创建自己的升级分支。

出现冲突时，命令返回失败。冲突仅保留在升级工作区，旁边的 -source 目录保留补丁及 overlay 源码。处理冲突后，把 overlay 的内容复制到升级工作区，并将新工作区清单中的 baseRevision 更新为目标官方提交。不要用旧官方整文件覆盖新版本。

如果需要单独导出源码包，可以执行以下命令。

~~~powershell
node enhancement/scripts/export-overlay.mjs --output ../cc-switch-enhancement-source
~~~

## 升级验收

在升级工作区检查接入点，安装该官方版本锁定的前端依赖，再运行测试。

~~~powershell
node enhancement/scripts/check-integration.mjs
pnpm install --frozen-lockfile
pnpm typecheck
pnpm exec vitest run src/extensions/codex-enhancement/__tests__ tests/components/CodexFormFields.test.tsx tests/components/ProviderForm.stackModels.test.tsx tests/components/EditProviderDialog.test.tsx
node --test enhancement/scripts/integration.test.mjs
~~~

在具备 Rust、Visual Studio 和 Windows SDK 的终端进入 src-tauri 后运行后端测试。将终端 TEMP 和 TMP 指向你指定的临时目录，模拟测试只创建隔离数据。

~~~powershell
cargo test --locked --lib codex_enhancement -- --test-threads=1
cargo test --locked --lib codex_enhancement::tests::native_end_to_end -- --ignored --exact --nocapture --test-threads=1
~~~

独立端到端测试需要本机 Codex CLI，仅使用合成上游和隔离 Codex 配置，不创建真实业务子对话，不发送收费模型请求。它验证六组折叠样本、供应商固定、查询参数、压缩透传、三个并行请求、主会话预留、客户端断开回收和空白原生线程准备。

之后从项目根目录构建。

~~~powershell
./enhancement/scripts/Build-Enhanced.ps1 -BuildOnly
~~~

在独立配置环境验证新版本后，再替换日常使用的 EXE。App Server、Desktop 宿主工具或官方代理接口发生变化时，仍可能需要修改桥接层。升级工具能够集中改动和暴露冲突，无法保证未来版本自动兼容。
