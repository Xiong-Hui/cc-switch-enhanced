/** 通过合成 Responses 验证真实 App Server，不复制用户配置或密钥。 */
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";
import assert from "node:assert/strict";
import { join } from "node:path";
import { once } from "node:events";
const home = mkdtempSync(join(process.env.TEMP, "probe-"));
const model = "gpt-5.4",
  modelProvider = "cc_switch_worker";
let peak = 0,
  count = 0,
  active = 0;
const server = createServer(async (req, res) => {
  const chunks = [];
  for await (const c of req) chunks.push(c);
  const body = JSON.parse(Buffer.concat(chunks));
  assert.equal(req.headers.authorization, "Bearer local-test");
  assert.equal(body.model, model);
  const id = "msg_" + ++count,
    text = "ok-" + count;
  const tools = body.tools?.map((t) => t.name).filter(Boolean) ?? [];
  assert(
    !tools.some((n) => /spawn_worker|spawn_agent/.test(n)),
    tools.join(","),
  );
  peak = Math.max(peak, ++active);
  await new Promise((r) => setTimeout(r, 700));
  active--;
  res.writeHead(200, { "Content-Type": "text/event-stream" });
  const item = {
    id,
    type: "message",
    role: "assistant",
    phase: "final_answer",
    content: [{ type: "output_text", text }],
  };
  for (const event of [
    {
      type: "response.created",
      response: { id: "resp_" + id, status: "in_progress" },
    },
    {
      type: "response.output_item.added",
      item: { ...item, content: [] },
      output_index: 0,
    },
    {
      type: "response.output_text.delta",
      delta: text,
      output_index: 0,
      content_index: 0,
      item_id: id,
    },
    { type: "response.output_item.done", item, output_index: 0 },
    {
      type: "response.completed",
      response: {
        id: "resp_" + id,
        status: "completed",
        output: [item],
        usage: { input_tokens: 20, output_tokens: 2, total_tokens: 22 },
      },
    },
  ])
    res.write(
      "event: " + event.type + "\ndata: " + JSON.stringify(event) + "\n\n",
    );
  res.end();
});
server.listen(0, "127.0.0.1");
await once(server, "listening");
writeFileSync(
  join(home, "config.toml"),
  [
    'model_provider="cc_switch_worker"',
    "[model_providers.cc_switch_worker]",
    'name="CC Switch Worker"',
    'base_url="http://127.0.0.1:' + server.address().port + '/v1"',
    'wire_api="responses"',
    'env_key="CC_SWITCH_WORKER_TOKEN"',
    "[agents]",
    "enabled=false",
    "[features.multi_agent_v2]",
    "enabled=false",
    "[windows]",
    'sandbox="unelevated"',
  ].join("\n"),
);
const env = Object.fromEntries(
  Object.entries(process.env).filter(([k]) =>
    /^(path|systemroot|windir|temp|tmp|userprofile|localappdata|appdata|comspec|pathext|programfiles|programdata|systemdrive)$/i.test(
      k,
    ),
  ),
);
let child,
  seq = 0;
const deadline = setTimeout(() => {
  child?.kill();
  process.exit(2);
}, 60000);
async function start() {
  child = spawn(process.argv[2], ["app-server", "--listen", "stdio://"], {
    cwd: home,
    env: { ...env, CODEX_HOME: home, CC_SWITCH_WORKER_TOKEN: "local-test" },
    windowsHide: true,
  });
  child.stderr.on("data", (b) => {
    if (/ERROR/i.test(b.toString())) console.error(b.toString().slice(0, 350));
  });
  const pending = new Map(),
    turns = new Map();
  const send = (o) => child.stdin.write(JSON.stringify(o) + "\n");
  createInterface({ input: child.stdout }).on("line", (line) => {
    const o = JSON.parse(line);
    if (o.error) console.error(o.error);
    if (o.id != null) pending.get(o.id)?.(o.result);
    if (o.method === "turn/completed")
      turns.get(o.params.threadId)?.(o.params.turn);
    if (o.method === "error")
      console.error(o.params.error?.message?.slice(0, 220));
  });
  const rpc = (method, params) =>
    new Promise((resolve) => {
      pending.set(++seq, resolve);
      send({ method, params, id: seq });
    });
  const init = await rpc("initialize", {
    clientInfo: { name: "cc_switch_enhancement", version: "1.0.0" },
  });
  assert(init);
  send({ method: "initialized", params: {} });
  console.log("握手成功", init.userAgent?.slice(0, 60));
  return async (threadId) => {
    const params = {
      model,
      modelProvider,
      cwd: home,
      sandbox: "read-only",
      approvalPolicy: "never",
    };
    const info = threadId
      ? await rpc("thread/resume", { ...params, threadId })
      : await rpc("thread/start", { ...params, ephemeral: false });
    assert.equal(info.modelProvider, modelProvider);
    console.log("沙箱", info.sandbox);
    threadId = info.thread.id;
    const done = new Promise((r) => turns.set(threadId, r));
    await rpc("turn/start", {
      threadId,
      input: [{ type: "text", text: "只回复测试通过" }],
    });
    const turn = await done;
    assert.equal(turn.status, "completed");
    console.log("完成", threadId);
    return threadId;
  };
}
try {
  const run = await start();
  const ids = await Promise.all([run(), run(), run()]);
  assert.equal(new Set(ids).size, 3);
  child.stdin.end();
  await once(child, "exit");
  const resume = await start();
  assert.equal(await resume(ids[0]), ids[0]);
  assert.equal(count, 4);
  console.log({ peak, count });
} finally {
  child?.kill();
  server.close();
  clearTimeout(deadline);
}
