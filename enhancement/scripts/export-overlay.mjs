/** 导出增强源码及最小官方补丁，供新版本独立检出后迁移。不会修改当前工作区。 */
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { externalNewDirectory } from "./output-path.mjs";
import {
  checkIntegration,
  readManifest,
  git,
  projectRoot,
} from "./check-integration.mjs";

export function exportOverlay(output, root = projectRoot) {
  if (!output) throw new Error("请通过 --output 指定一个不存在的导出目录");
  const target = externalNewDirectory(output, root);
  const result = checkIntegration(root);
  if (!result.ok) throw new Error(result.errors.join("\n"));
  const manifest = readManifest(root);
  fs.mkdirSync(target, { recursive: true });
  const patch = git(root, [
    "diff",
    "--binary",
    manifest.baseRevision,
    "--",
    ...manifest.integrations.map((item) => item.file),
  ]);
  fs.writeFileSync(path.join(target, "integration.patch"), patch, "utf8");
  for (const dir of manifest.ownedDirectories) {
    fs.cpSync(path.join(root, dir), path.join(target, "overlay", dir), {
      recursive: true,
      // 不跟随链接读取工作区之外的文件，防止把个人数据装入升级包。
      filter(source) {
        if (fs.lstatSync(source).isSymbolicLink())
          throw new Error("增强目录含链接，已停止导出 " + source);
        return true;
      },
    });
  }
  fs.writeFileSync(
    path.join(target, "bundle.json"),
    JSON.stringify(
      {
        baseRevision: manifest.baseRevision,
        officialFiles: manifest.integrations.map((item) => item.file),
        ownedDirectories: manifest.ownedDirectories,
      },
      null,
      2,
    ),
    "utf8",
  );
  return target;
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href
) {
  try {
    const output = process.argv[process.argv.indexOf("--output") + 1];
    if (!process.argv.includes("--output"))
      throw new Error("缺少 --output 参数");
    console.log("增强源码已导出 " + exportOverlay(output));
  } catch (error) {
    console.error("导出失败 " + error.message);
    process.exitCode = 1;
  }
}
