/** 用隔离 Git 仓库验证升级工具，避免把检查脚本本身当作正确性的证明。 */
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { checkIntegration, git, projectRoot } from "./check-integration.mjs";
import { exportOverlay } from "./export-overlay.mjs";
import { prepareUpgrade } from "./prepare-upgrade.mjs";

function fixture() {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "ccse-upgrade-"));
  const root = path.join(folder, "source");
  fs.mkdirSync(path.join(root, "enhancement"), { recursive: true });
  fs.mkdirSync(path.join(root, "src"));
  fs.writeFileSync(
    path.join(root, "src/official.ts"),
    "export const value = 1;\n",
  );
  git(root, ["init", "--quiet"]);
  git(root, ["add", "."]);
  git(root, [
    "-c",
    "user.name=测试",
    "-c",
    "user.email=test@example.invalid",
    "commit",
    "--quiet",
    "-m",
    "测试基线",
  ]);
  const baseRevision = git(root, ["rev-parse", "HEAD"]).trim();
  const manifest = {
    baseRevision,
    ownedDirectories: ["enhancement"],
    integrations: [
      {
        file: "src/official.ts",
        hooks: [{ pattern: "featureHook", count: 1 }],
        tests: ["enhancement/regression.ts"],
      },
    ],
  };
  fs.writeFileSync(
    path.join(root, "enhancement/integration-manifest.json"),
    JSON.stringify(manifest),
  );
  fs.writeFileSync(
    path.join(root, "enhancement/regression.ts"),
    "// 隔离回归样本\n",
  );
  fs.writeFileSync(
    path.join(root, "src/official.ts"),
    "export const value = featureHook();\n",
  );
  return { folder, root, baseRevision };
}

test("源码发布只忽略本地产物和敏感文件，保留源码、样本及配置模板", () => {
  const { root } = fixture();
  fs.copyFileSync(
    path.join(projectRoot, ".gitignore"),
    path.join(root, ".gitignore"),
  );
  const excluded = [
    ".vs/workspace.suo",
    "CC-Switch-Enhanced.exe",
    "node_modules/package/index.js",
    "src-tauri/target/release/cc-switch.exe",
    "release/CC-Switch-Enhanced.exe",
    "dist/index.html",
    "coverage/index.html",
    "test-results/results.json",
    "playwright-report/index.html",
    "enhancement.db-wal",
    "sessions.sqlite3",
    "config.toml.bak",
    ".env.production",
    "client.key",
    "certificate.pfx",
    "auth.json",
    "credentials.json",
    "enhancement/runtime/config.toml",
  ];
  // 隔离仓库复用实际忽略规则，同时补上官方 Rust 子目录的既有构建规则。
  fs.mkdirSync(path.join(root, "src-tauri"));
  fs.copyFileSync(
    path.join(projectRoot, "src-tauri/.gitignore"),
    path.join(root, "src-tauri/.gitignore"),
  );
  for (const file of excluded) {
    assert.equal(git(root, ["check-ignore", "--no-index", file]).trim(), file);
  }
  for (const file of [
    "src/feature.ts",
    "enhancement/fixtures/fold-cases.json",
    ".env.example",
    ".env.sample",
    ".env.template",
  ]) {
    assert.throws(
      () => git(root, ["check-ignore", "--no-index", file]),
      undefined,
      file,
    );
  }
});

test("完整的最小接入能够导出并在干净基线重放", () => {
  const { folder, root, baseRevision } = fixture();
  assert.equal(checkIntegration(root).ok, true);
  const bundle = exportOverlay(path.join(folder, "bundle"), root);
  const target = path.join(folder, "new-version");
  git(root, ["clone", "--quiet", "--no-hardlinks", root, target]);
  git(target, ["checkout", "--quiet", baseRevision]);
  git(target, ["apply", "--check", path.join(bundle, "integration.patch")]);
  git(target, ["apply", path.join(bundle, "integration.patch")]);
  fs.cpSync(path.join(bundle, "overlay"), target, { recursive: true });
  assert.equal(checkIntegration(target).ok, true);
  const normalized = (file) =>
    fs.readFileSync(file, "utf8").replace(/\r\n/g, "\n");
  assert.equal(
    normalized(path.join(root, "src/official.ts")),
    normalized(path.join(target, "src/official.ts")),
  );
});

for (const [name, text] of [
  ["遗漏接入", "export const value = 1;"],
  ["重复接入", "featureHook(); featureHook();"],
]) {
  test(name + "能够被检查发现", () => {
    const { root } = fixture();
    fs.writeFileSync(path.join(root, "src/official.ts"), text);
    const result = checkIntegration(root);
    assert.equal(result.ok, false);
    assert.ok(result.errors.some((error) => error.includes("接入次数不符")));
  });
}

test("清单外官方改动阻止打包，避免带入无关功能", () => {
  const { folder, root } = fixture();
  fs.writeFileSync(
    path.join(root, "src/unrelated.ts"),
    "export const other = 1;\n",
  );
  git(root, ["add", "src/unrelated.ts"]);
  assert.equal(checkIntegration(root).ok, false);
  assert.throws(
    () => exportOverlay(path.join(folder, "bundle"), root),
    /清单外改动/,
  );
});

test("已有导出文件不会被覆盖", () => {
  const { folder, root } = fixture();
  const output = path.join(folder, "existing");
  fs.mkdirSync(output);
  fs.writeFileSync(path.join(output, "keep.txt"), "保留");
  assert.throws(() => exportOverlay(output, root), /已存在/);
  assert.equal(fs.readFileSync(path.join(output, "keep.txt"), "utf8"), "保留");
});

test("接入清单指向不存在的测试时检查失败", () => {
  const { root } = fixture();
  fs.unlinkSync(path.join(root, "enhancement/regression.ts"));
  assert.ok(
    checkIntegration(root).errors.some((error) =>
      error.includes("回归测试不存在"),
    ),
  );
});

test("升级工作区能够从基线独立创建并通过接入检查", () => {
  const { folder, root, baseRevision } = fixture();
  const before = fs.readFileSync(path.join(root, "src/official.ts"), "utf8");
  const result = prepareUpgrade(
    baseRevision,
    path.join(folder, "upgrade"),
    root,
  );
  assert.equal(checkIntegration(result.target).ok, true);
  assert.equal(
    fs.readFileSync(path.join(root, "src/official.ts"), "utf8"),
    before,
  );
});

test("上游冲突只留在升级工作区，不覆盖当前源码", () => {
  const { folder, root, baseRevision } = fixture();
  const upstream = path.join(folder, "upstream");
  git(root, ["worktree", "add", "--detach", upstream, baseRevision]);
  fs.writeFileSync(
    path.join(upstream, "src/official.ts"),
    "export const value = 2;\n",
  );
  git(upstream, ["add", "."]);
  git(upstream, [
    "-c",
    "user.name=测试",
    "-c",
    "user.email=test@example.invalid",
    "commit",
    "--quiet",
    "-m",
    "模拟上游更改",
  ]);
  const revision = git(upstream, ["rev-parse", "HEAD"]).trim();
  const before = fs.readFileSync(path.join(root, "src/official.ts"), "utf8");
  const output = path.join(folder, "upgrade");
  assert.throws(() => prepareUpgrade(revision, output, root), /冲突/);
  assert.equal(
    fs.readFileSync(path.join(root, "src/official.ts"), "utf8"),
    before,
  );
  assert.ok(fs.existsSync(path.join(output + "-source", "integration.patch")));
  assert.ok(git(output, ["status", "--short"]).includes("UU"));
});

test("中文文件名中的清单外增强接入也会被发现", () => {
  const { root } = fixture();
  fs.writeFileSync(
    path.join(root, "src/遗漏接入.ts"),
    'import { x } from "@/extensions/codex-enhancement";\n',
  );
  assert.ok(
    checkIntegration(root).errors.some(
      (error) =>
        error.includes("增强接入未登记") && error.includes("遗漏接入.ts"),
    ),
  );
});

test("通过目录链接导出到源码内部时提前拒绝", () => {
  const { folder, root } = fixture();
  const alias = path.join(folder, "source-alias");
  fs.symlinkSync(
    root,
    alias,
    process.platform === "win32" ? "junction" : "dir",
  );
  const output = path.join(alias, "unexpected-bundle");
  assert.throws(() => exportOverlay(output, root), /仓库之外/);
  assert.equal(fs.existsSync(output), false);
});

test(
  "Windows 路径大小写变化不能绕过源码目录保护",
  { skip: process.platform !== "win32" },
  () => {
    const { root } = fixture();
    const output = path.join(root.toUpperCase(), "unexpected-bundle");
    assert.throws(() => exportOverlay(output, root), /仓库之外/);
    assert.equal(fs.existsSync(output), false);
  },
);
