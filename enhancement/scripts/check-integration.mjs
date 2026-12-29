/** 校验官方接入点及目录边界。仅读取源码，不改动用户配置和 Git 工作区。 */
import fs from "node:fs";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { fileURLToPath, pathToFileURL } from "node:url";

export const projectRoot = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../..",
);

export function readManifest(root = projectRoot) {
  return JSON.parse(
    fs.readFileSync(
      path.join(root, "enhancement/integration-manifest.json"),
      "utf8",
    ),
  );
}

export function git(root, args) {
  return execFileSync("git", ["-C", root, ...args], {
    encoding: "utf8",
    windowsHide: true,
  });
}

/** 同时检查少接、重复接入和业务导入散落到清单外的情况。 */
export function checkIntegration(root = projectRoot) {
  const manifest = readManifest(root);
  const errors = [];
  const allowed = new Set(manifest.integrations.map((item) => item.file));
  const owned = (file) =>
    manifest.ownedDirectories.some((dir) => file.startsWith(dir + "/"));
  const changed = git(root, [
    "diff",
    "--name-only",
    "-z",
    manifest.baseRevision,
    "--",
  ])
    .split("\0")
    .filter(Boolean);
  for (const file of changed) {
    if (!owned(file) && !allowed.has(file))
      errors.push("出现清单外改动，请核对是否与增强功能有关 " + file);
  }
  for (const item of manifest.integrations) {
    const filename = path.join(root, item.file);
    if (!fs.existsSync(filename)) {
      errors.push("接入文件不存在 " + item.file);
      continue;
    }
    const text = fs.readFileSync(filename, "utf8");
    for (const hook of item.hooks ?? []) {
      const count = [...text.matchAll(new RegExp(hook.pattern, "g"))].length;
      if (count !== hook.count)
        errors.push(
          item.file +
            " 接入次数不符 " +
            hook.pattern +
            "，期望 " +
            hook.count +
            "，实际 " +
            count,
        );
    }
    for (const test of item.tests ?? []) {
      if (!fs.existsSync(path.join(root, test)))
        errors.push("回归测试不存在 " + test);
    }
  }
  const files = git(root, [
    "ls-files",
    "-z",
    "--cached",
    "--others",
    "--exclude-standard",
  ]).split("\0");
  for (const file of files) {
    if (
      owned(file) ||
      !/\.(rs|tsx?)$/.test(file) ||
      !fs.existsSync(path.join(root, file))
    )
      continue;
    const text = fs.readFileSync(path.join(root, file), "utf8");
    if (
      /(?:crate::|mod |\b)codex_enhancement|@\/extensions\/codex-enhancement/.test(
        text,
      ) &&
      !allowed.has(file)
    )
      errors.push("增强接入未登记 " + file);
    if (
      file.startsWith("src/") &&
      /@\/extensions\/codex-enhancement\//.test(text)
    )
      errors.push("官方前端应只引用增强模块公开入口 " + file);
  }
  return {
    ok: errors.length === 0,
    errors,
    officialFiles: allowed.size,
    ownedDirectories: manifest.ownedDirectories,
  };
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href
) {
  try {
    const result = checkIntegration();
    console.log(JSON.stringify(result, null, 2));
    if (!result.ok) process.exitCode = 1;
  } catch (error) {
    console.error("增强接入检查失败 " + error.message);
    process.exitCode = 1;
  }
}
