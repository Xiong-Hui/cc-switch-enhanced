/** 在独立 worktree 应用增强源码，当前开发目录和运行程序均不受影响。 */
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { checkIntegration, git, projectRoot } from "./check-integration.mjs";
import { exportOverlay } from "./export-overlay.mjs";
import { externalNewDirectory } from "./output-path.mjs";

export function prepareUpgrade(revision, output, root = projectRoot) {
  if (!revision || revision.startsWith("-"))
    throw new Error("请指定已获取的官方标签或提交");
  if (!output) throw new Error("请指定新的升级工作目录");
  const target = externalNewDirectory(output, root);
  const resolved = git(root, [
    "rev-parse",
    "--verify",
    revision + "^{commit}",
  ]).trim();
  const bundle = exportOverlay(target + "-source", root);
  git(root, ["worktree", "add", "--detach", target, resolved]);
  try {
    // 三方合并保留官方改动。冲突时 Git 留下明确状态，绝不退回整文件覆盖。
    git(target, ["apply", "--3way", path.join(bundle, "integration.patch")]);
  } catch (error) {
    throw new Error(
      "官方接入点存在冲突。原项目未修改，补丁与增强源码保留在 " +
        bundle +
        "，请在 " +
        target +
        " 处理冲突后复制 overlay。" +
        error.message,
    );
  }
  fs.cpSync(path.join(bundle, "overlay"), target, { recursive: true });
  const manifestFile = path.join(
    target,
    "enhancement/integration-manifest.json",
  );
  const manifest = JSON.parse(fs.readFileSync(manifestFile, "utf8"));
  manifest.baseRevision = resolved;
  fs.writeFileSync(
    manifestFile,
    JSON.stringify(manifest, null, 2) + "\n",
    "utf8",
  );
  const checked = checkIntegration(target);
  if (!checked.ok)
    throw new Error(
      "升级源码已保留，但接入检查未通过 " + checked.errors.join("\n"),
    );
  return { target, bundle, baseRevision: resolved };
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href
) {
  try {
    const argument = (name) =>
      process.argv.includes(name)
        ? process.argv[process.argv.indexOf(name) + 1]
        : undefined;
    console.log(
      JSON.stringify(
        prepareUpgrade(argument("--revision"), argument("--output")),
        null,
        2,
      ),
    );
  } catch (error) {
    console.error("升级准备未完成 " + error.message);
    process.exitCode = 1;
  }
}
