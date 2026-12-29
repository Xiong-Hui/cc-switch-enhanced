/** 解析尚未创建的输出目录，防止大小写或目录链接把升级产物写回当前源码。 */
import fs from "node:fs";
import path from "node:path";

export function externalNewDirectory(output, root) {
  if (!output) throw new Error("请指定一个不存在的输出目录");
  const requested = path.resolve(output);
  if (fs.existsSync(requested))
    throw new Error("输出目录已存在，未覆盖任何文件");
  let ancestor = requested;
  const missing = [];
  while (!fs.existsSync(ancestor)) {
    missing.unshift(path.basename(ancestor));
    const parent = path.dirname(ancestor);
    if (parent === ancestor) throw new Error("无法解析输出目录所在的磁盘");
    ancestor = parent;
  }
  // 真实父目录消除 junction 和符号链接别名，path.relative 沿用当前平台大小写规则。
  const target = path.resolve(fs.realpathSync.native(ancestor), ...missing);
  const source = fs.realpathSync.native(root);
  const relative = path.relative(source, target);
  if (
    relative === "" ||
    (relative !== ".." &&
      !relative.startsWith(".." + path.sep) &&
      !path.isAbsolute(relative))
  )
    throw new Error("输出目录应位于源码仓库之外");
  return target;
}
