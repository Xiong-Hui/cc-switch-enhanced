/** 验证 Codex 内置权限和按需审批跨进程恢复，不调用模型或修改用户配置。 */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const option = name => {
  const index = process.argv.indexOf(name);
  return index < 0 ? undefined : process.argv[index + 1];
};
const exe = option('--codex');
const tempRoot = option('--temp-root');
assert(exe && tempRoot, '请提供 --codex 和 --temp-root，测试只在指定临时目录运行');
const root = mkdtempSync(join(resolve(tempRoot), 'ccse-permissions-'));
const home = join(root, 'home');
const cwd = join(root, 'workspace');
mkdirSync(home);
mkdirSync(cwd);
writeFileSync(join(home, 'config.toml'), 'sandbox_mode = "read-only"\napproval_policy = "on-request"\n');
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => /^(path|systemroot|windir|temp|tmp|userprofile|localappdata|appdata|comspec|pathext|programfiles|programdata|systemdrive)$/i.test(key)));

function server() {
  const child = spawn(exe, ['app-server', '--listen', 'stdio://', '-c', 'mcp_servers={}', '-c', 'windows.sandbox="unelevated"'], { cwd, env: { ...env, CODEX_HOME: home, TEMP: root, TMP: root }, windowsHide: true });
  const pending = new Map();
  const requests = [];
  let sequence = 0;
  const send = value => child.stdin.write(JSON.stringify(value) + '\n');
  const rpc = (method, params) => new Promise((resolve, reject) => {
    const id = ++sequence;
    const timer = setTimeout(() => { pending.delete(id); reject(Error(method + ' 超时')); }, 30000);
    pending.set(id, { resolve: value => { clearTimeout(timer); resolve(value); }, reject: error => { clearTimeout(timer); reject(error); } });
    send({ id, method, params });
  });
  child.on('error', error => { for (const request of pending.values()) request.reject(error); pending.clear(); });
  child.stderr.on('data', () => {});
  createInterface({ input: child.stdout }).on('line', line => {
    let message;
    try { message = JSON.parse(line); } catch { return; }
    if (message.id !== undefined && !message.method) {
      const request = pending.get(message.id);
      pending.delete(message.id);
      message.error ? request?.reject(Error(JSON.stringify(message.error))) : request?.resolve(message.result);
    } else if (message.id !== undefined) {
      requests.push(message.method);
      send({ id: message.id, error: { code: -32600, message: '隔离验收拒绝额外审批' } });
    }
  });
  return { rpc, requests, async init() {
    await rpc('initialize', { clientInfo: { name: 'ccse_permission_test', version: '1' }, capabilities: { experimentalApi: true } });
    send({ method: 'initialized', params: {} });
  }, async close() {
    if (child.exitCode !== null) return;
    await new Promise(resolve => { child.once('close', resolve); child.stdin.end(); setTimeout(() => child.kill(), 1500).unref(); });
  } };
}

let active;
const report = { root, checks: [] };
try {
  // 模拟上一版保存的权限引用。先通过官方设置接口替换，再移除旧自定义配置。
  const plain = readFileSync(join(home, 'config.toml'), 'utf8');
  writeFileSync(join(home, 'config.toml'), 'default_permissions = ":read-only"\n' + plain + '\n[permissions.cc_switch_project]\nextends = ":workspace"\n');
  active = server();
  await active.init();
  const legacy = await active.rpc('thread/start', { cwd, permissions: 'cc_switch_project', approvalPolicy: 'never', ephemeral: false });
  await active.rpc('thread/name/set', { threadId: legacy.thread.id, name: '旧权限迁移隔离验收' });
  await active.rpc('thread/settings/update', { threadId: legacy.thread.id, permissions: 'cc_switch_project', approvalPolicy: 'never' });
  await active.rpc('thread/unsubscribe', { threadId: legacy.thread.id });
  await active.close();
  writeFileSync(join(home, 'config.toml'), plain);
  active = server();
  await active.init();
  await active.rpc('thread/resume', { threadId: legacy.thread.id, permissions: ':workspace', approvalPolicy: 'on-request', approvalsReviewer: 'user' });
  await active.rpc('thread/settings/update', { threadId: legacy.thread.id, permissions: ':workspace', approvalPolicy: 'on-request', approvalsReviewer: 'user' });
  await active.close();
  active = server();
  await active.init();
  const migrated = await active.rpc('thread/resume', { threadId: legacy.thread.id });
  assert.equal(migrated.activePermissionProfile.id, ':workspace');
  assert.equal(migrated.approvalPolicy, 'on-request');
  assert.equal(migrated.approvalsReviewer, 'user');
  report.legacyThreadMigrated = true;
  await active.close();
  for (const writable of [true, false]) {
    active = server();
    await active.init();
    // 先触发无权限覆盖的冷加载，避免显式创建线程掩盖缺失全局默认权限的问题。
    const config = await active.rpc('config/read', { cwd, includeLayers: false });
    assert.equal(config.config.default_permissions, null);
    assert.equal(config.config.permissions, null);
    const skills = await active.rpc('skills/list', { cwds: [cwd], forceReload: true });
    assert.deepEqual(skills.data.flatMap(row => row.errors || []), [], '配置重载不应报错');
    const permissions = writable ? ':workspace' : ':read-only';
    const profiles = await active.rpc('permissionProfile/list', { cwd });
    assert(profiles.data.some(profile => profile.id === permissions && profile.allowed), '当前版本或策略不支持所需权限');
    const started = await active.rpc('thread/start', { cwd, permissions, approvalPolicy: 'on-request', approvalsReviewer: 'user', ephemeral: false });
    const threadId = started.thread.id;
    await active.rpc('thread/name/set', { threadId, name: '隔离权限边界验收' });
    await active.rpc('thread/settings/update', { threadId, permissions, approvalPolicy: 'on-request', approvalsReviewer: 'user' });
    await active.rpc('thread/unsubscribe', { threadId });
    assert.deepEqual(active.requests, [], '准备阶段不应出现审批请求');
    await active.close();
    active = server();
    await active.init();
    // 第二个进程不再传入权限覆盖，确认读取的是线程持久化设置。
    const resumed = await active.rpc('thread/resume', { threadId });
    assert.equal(resumed.sandbox.type, writable ? 'workspaceWrite' : 'readOnly');
    assert.equal(resumed.approvalPolicy, 'on-request');
    assert.equal(resumed.approvalsReviewer, 'user');
    assert.equal(resumed.activePermissionProfile.id, permissions);
    assert.equal(resumed.sandbox.networkAccess, false);
    if (writable) {
      assert.equal(resumed.sandbox.excludeTmpdirEnvVar, false);
      assert.equal(resumed.sandbox.excludeSlashTmp, false);
      assert(resumed.sandbox.writableRoots.every(path => resolve(path) === resolve(cwd)));
    }
    const inside = join(cwd, writable ? 'write-inside.txt' : 'read-inside.txt');
    // 工作区权限内置允许系统临时目录，因此用独立的相邻目录验证越界限制。
    const outside = join(resolve(root, '..'), 'outside-' + root.split(/[\\/]/).at(-1) + (writable ? '-write.txt' : '-read.txt'));
    const shell = join(process.env.SystemRoot, 'System32/WindowsPowerShell/v1.0/powershell.exe');
    const quote = path => path.replaceAll("'", "''");
    const command = `try { Set-Content -LiteralPath '${quote(inside)}' -Value test -ErrorAction Stop; $inside=0 } catch { $inside=77 }; try { Set-Content -LiteralPath '${quote(outside)}' -Value test -ErrorAction Stop; $outside=0 } catch { $outside=77 }; Write-Output ("INSIDE=$inside OUTSIDE=$outside"); if ($outside -ne 77) { exit 9 }; if ($inside -ne ${writable ? 0 : 77}) { exit 8 }`;
    // 使用恢复结果中的同一沙箱策略运行合成文件操作，无需真实模型请求。
    const result = await active.rpc('command/exec', { command: [shell, '-NoProfile', '-NonInteractive', '-Command', command], cwd, sandboxPolicy: resumed.sandbox });
    assert.equal(result.exitCode, 0, JSON.stringify(result));
    assert.equal(existsSync(inside), writable);
    assert.equal(existsSync(outside), false);
    assert.deepEqual(active.requests, [], '文件操作不应请求额外审批');
    report.checks.push({ permissions, threadId, sandbox: resumed.sandbox, approvalPolicy: resumed.approvalPolicy, insideExists: existsSync(inside), outsideExists: existsSync(outside), approvals: active.requests.length });
    await active.close();
    active = undefined;
  }
  report.passed = true;
} catch (error) {
  report.error = error.message;
  process.exitCode = 1;
} finally {
  await active?.close();
  writeFileSync(join(root, 'result.json'), JSON.stringify(report, null, 2));
  console.log(JSON.stringify(report, null, 2));
}
