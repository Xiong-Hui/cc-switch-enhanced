/** 冷加载 Rust 实际合并的配置，验证默认权限、技能发现和线程权限，不调用模型。 */
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';
import { cpSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

const option = name => process.argv[process.argv.indexOf(name) + 1];
assert(process.argv.includes('--codex') && process.argv.includes('--temp-root'), '请提供 --codex 和 --temp-root');
const exe = option('--codex');
const root = mkdtempSync(join(resolve(option('--temp-root')), 'ccse-config-cold-'));
const fixtures = JSON.parse(readFileSync(0, 'utf8'));
const report = { root, modelRequestSent: false, checks: [] };

/** 每种配置使用全新进程和 CODEX_HOME，禁止继承用户的模型与 MCP 配置。 */
async function check(fixture) {
  assert(/^[a-z-]+$/.test(fixture.name), '测试配置名称无效');
  const home = join(root, fixture.name);
  const cwd = join(home, 'workspace');
  mkdirSync(cwd, { recursive: true });
  writeFileSync(join(home, 'config.toml'), fixture.config, 'utf8');
  cpSync(new URL('../skills/cc-switch-workers', import.meta.url), join(home, 'skills/cc-switch-workers'), { recursive: true });
  const child = spawn(exe, ['app-server', '--listen', 'stdio://', '-c', 'mcp_servers={}'], {
    cwd, env: { ...process.env, CODEX_HOME: home, TEMP: root, TMP: root }, windowsHide: true,
  });
  let sequence = 0;
  const pending = new Map();
  const lines = createInterface({ input: child.stdout });
  child.stderr.resume();
  const fail = error => {
    for (const request of pending.values()) { clearTimeout(request.timer); request.reject(error); }
    pending.clear();
  };
  child.on('error', fail);
  child.on('exit', () => fail(Error('配置验证进程已退出')));
  const send = message => child.stdin.write(JSON.stringify(message) + '\n');
  lines.on('line', line => {
    let message;
    try { message = JSON.parse(line); } catch { return; }
    if (message.id === undefined) return;
    if (message.method) {
      send({ id: message.id, error: { code: -32600, message: '配置冷加载验收不允许额外审批' } });
      fail(Error('配置冷加载不应请求额外审批'));
      return;
    }
    const request = pending.get(message.id);
    if (!request) return;
    pending.delete(message.id);
    clearTimeout(request.timer);
    message.error ? request.reject(Error(JSON.stringify(message.error))) : request.resolve(message.result);
  });
  const rpc = (method, params) => new Promise((resolve, reject) => {
    const id = ++sequence;
    const timer = setTimeout(() => { pending.delete(id); reject(Error(method + ' 超时')); }, 30000);
    pending.set(id, { resolve, reject, timer });
    send({ id, method, params });
  });
  try {
    await rpc('initialize', { clientInfo: { name: 'ccse_config_cold_test', version: '1' }, capabilities: { experimentalApi: true } });
    send({ method: 'initialized', params: {} });
    const config = await rpc('config/read', { cwd, includeLayers: false });
    assert.equal(config.config.default_permissions, fixture.default, '用户默认权限应保持或安全补齐');
    assert.equal(config.config.permissions?.cc_switch_project, undefined, '不应保留增强版自定义权限');
    const skills = await rpc('skills/list', { cwds: [cwd], forceReload: true });
    assert.deepEqual(skills.data.flatMap(row => row.errors || []), [], '强制刷新技能不应出现配置加载错误');
    const matches = skills.data.flatMap(row => row.skills || []).filter(skill => skill.name === 'cc-switch-workers');
    assert.equal(matches.length, 1, '应唯一发现虚拟子代理技能');
    assert.notEqual(matches[0].enabled, false, '虚拟子代理技能应启用');
    // 不传 permissions，确认主会话采用的是真实默认权限，而非测试覆盖值。
    const thread = await rpc('thread/start', { cwd, ephemeral: true });
    assert.equal(thread.sandbox.type, fixture.sandbox, '冷启动后的默认沙箱应符合预期');
    report.checks.push({ name: fixture.name, defaultPermissions: fixture.default, sandbox: thread.sandbox.type, configErrors: 0, workerSkillDiscovered: true });
  } finally {
    lines.close();
    await new Promise(resolve => {
      if (child.exitCode !== null) { resolve(); return; }
      child.once('close', resolve);
      child.stdin.end();
      setTimeout(() => child.kill(), 1500).unref();
    });
  }
}

try {
  for (const fixture of fixtures) await check(fixture);
  report.passed = true;
} catch (error) {
  report.error = error.message;
  process.exitCode = 1;
} finally {
  writeFileSync(join(root, 'result.json'), JSON.stringify(report, null, 2), 'utf8');
  console.log(JSON.stringify(report, null, 2));
}
