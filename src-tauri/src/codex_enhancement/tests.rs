//! 独立进程运行的验收测试。默认只使用本机合成上游，真实请求需要显式提供供应商 ID。
use super::*;
use crate::proxy::{server::ProxyServer, types::ProxyConfig};
use axum::{routing::post, Json, Router};
use std::sync::atomic::AtomicUsize;
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
// 只有本地模拟上游会触发此处理器，记录合成样本在序列化后的实际顺序。
static RECEIVED: Mutex<Option<Value>> = Mutex::new(None);
static EFFORTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static LAST_URI: Mutex<String> = Mutex::new(String::new());
static COMPACT_INPUT: Mutex<Option<Value>> = Mutex::new(None);
async fn upstream(
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    headers: http::HeaderMap,
    Json(body): Json<Value>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    *LAST_URI.lock().unwrap() = uri.to_string();
    assert_eq!(headers["authorization"], "Bearer local-test");
    assert_eq!(body["model"], "gpt-5.4");
    if uri.query() == Some("stream_hold=1") {
        // 先送响应头，再持续输出，验证租约不会在收到响应头后提前释放。
        let stream = async_stream::stream! {
            yield Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"event: response.created\ndata: {}\n\n"));
            tokio::time::sleep(Duration::from_secs(30)).await;
            yield Ok(bytes::Bytes::from_static(b"event: response.completed\ndata: {}\n\n"));
        };
        return (
            [("content-type", "text/event-stream")],
            axum::body::Body::from_stream(stream),
        )
            .into_response();
    }
    assert!(!body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|v| matches!(v["name"].as_str(), Some("spawn_worker" | "spawn_agent"))));
    if body["input"][0]["call_id"] == "case0" {
        // 直接检查最终出站正文，缓存控制、固定指令及工具定义不能被增强模块改写。
        assert_eq!(body["prompt_cache_key"], "client-routing-key");
        assert_eq!(body["prompt_cache_retention"], "in_memory");
        assert_eq!(body["instructions"], "固定的项目规则");
        if let Some(options) = body.get("prompt_cache_options") {
            assert_eq!(options, &json!({"mode":"implicit","ttl":"30m"}));
        }
        assert_eq!(
            body["tools"],
            json!([{"type":"function","name":"read","parameters":{"type":"object"}}])
        );
        *RECEIVED.lock().unwrap() = Some(body["input"].clone());
    } else {
        EFFORTS.lock().unwrap().push(
            body["reasoning"]["effort"]
                .as_str()
                .unwrap_or_default()
                .into(),
        );
        let n = ACTIVE.fetch_add(1, Ordering::SeqCst) + 1;
        PEAK.fetch_max(n, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(1250)).await;
        ACTIVE.fetch_sub(1, Ordering::SeqCst);
    }
    let id = uid();
    let text = "OK";
    let item = json!({"id":id,"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":text}]});
    let mut s = String::new();
    for e in [
        json!({"type":"response.created","response":{"id":id,"status":"in_progress"}}),
        json!({"type":"response.output_item.added","item":item,"output_index":0}),
        json!({"type":"response.output_text.delta","delta":text,"output_index":0,"content_index":0,"item_id":id}),
        json!({"type":"response.output_item.done","item":item,"output_index":0}),
        json!({"type":"response.completed","response":{"id":id,"status":"completed","output":[item],"usage":{"input_tokens":20,"output_tokens":2,"total_tokens":22}}}),
    ] {
        s += &format!("event: {}\ndata: {}\n\n", e["type"].as_str().unwrap(), e);
    }
    ([("content-type", "text/event-stream")], s).into_response()
}
/// 压缩请求必须使用绑定供应商，历史内容保持原样。
async fn compact_upstream(
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    headers: http::HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    assert_eq!(headers["authorization"], "Bearer local-test");
    *LAST_URI.lock().unwrap() = uri.to_string();
    *COMPACT_INPUT.lock().unwrap() = Some(body["input"].clone());
    Json(
        json!({"id":"compact-test","object":"response.compaction","output":[{"type":"compaction","encrypted_content":"test"}],"usage":{"input_tokens":10,"output_tokens":1}}),
    )
}
/// 走真实的 HTTP 代理与序列化过程，并把上游收到的每条调用和结果与预期逐条比较。
async fn verify_folding(h: &Hub, client: &reqwest::Client, port: u16) -> Result<()> {
    let token = h.token.lock().unwrap().clone();
    for (index, (worker, count, bounds, runs)) in [
        (false, 80, vec![], 80),
        (false, 81, vec![(0, 65)], 17),
        (true, 95, vec![(0, 79)], 17),
        (true, 95, vec![(0, 79)], 17),
        (true, 96, vec![(0, 79)], 18),
        (true, 160, vec![(0, 79), (79, 144)], 18),
    ]
    .into_iter()
    .enumerate()
    {
        let input:Vec<Value>=(0..count).flat_map(|i|[
            json!({"type":"function_call","call_id":format!("case{i}"),"name":"read","arguments":"{}"}),
            json!({"type":"function_call_output","call_id":format!("case{i}"),"output":format!("result{i}")})
        ]).collect();
        let mut expected = vec![];
        let mut start = 0;
        for (begin, end) in bounds {
            expected.extend_from_slice(&input[2 * start..2 * begin]);
            for offset in 0..2 {
                expected.extend((begin..end).map(|i| input[2 * i + offset].clone()));
            }
            start = end;
        }
        expected.extend_from_slice(&input[2 * start..]);
        let prefix = if worker {
            format!("/_enhancement/native/{}", native::provider_key("isolated"))
        } else {
            String::new()
        };
        let response = client
            .post(format!("http://127.0.0.1:{port}{prefix}/v1/responses"))
            .bearer_auth(if worker { token.as_str() } else { "local-test" })
            .header(
                [
                    "session_id",
                    "x-session-id",
                    "thread-id",
                    "x-thread-id",
                    "session-id",
                    "session_id",
                ][index],
                "fold-case-session",
            )
            .json(&json!({"model":"gpt-5.4","input":input,"stream":true,
                "prompt_cache_key":"client-routing-key","prompt_cache_retention":"in_memory",
                "instructions":"固定的项目规则",
                "tools":[{"type":"function","name":"read","parameters":{"type":"object"}}]}))
            .send()
            .await?
            .error_for_status()?;
        response.bytes().await?;
        let received = RECEIVED
            .lock()
            .unwrap()
            .take()
            .ok_or_else(|| anyhow!("上游未收到合成样本"))?;
        ensure!(
            received == json!(expected),
            "出站历史与预期不符，工具组数 {count}，Worker {worker}"
        );
        let db = h.db.lock().unwrap();
        if count == 80 {
            assert_eq!(
                db.query_row("SELECT count(*) FROM fold_records", [], |r| r
                    .get::<_, usize>(0))?,
                0
            );
        } else {
            let row: (bool, usize, usize) = db.query_row(
                "SELECT worker,before,after FROM fold_records ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            assert_eq!(row, (worker, count, runs));
        }
        println!("折叠出站核验 Worker={worker} {count} → {runs}");
    }
    // 缓存边界保护还要经过官方过滤及最终序列化，不能仅在折叠单元测试中成立。
    let mut marked: Vec<Value> = (0..95).flat_map(|i| [
        json!({"type":"function_call","call_id":format!("case{i}"),"name":"read","arguments":"{}"}),
        json!({"type":"function_call_output","call_id":format!("case{i}"),"output":"稳定结果"}),
    ]).collect();
    marked[119]["output"] =
        json!([{"type":"input_text","text":"共享缓存前缀","prompt_cache_breakpoint":true}]);
    let mut expected = marked[..120].to_vec();
    for offset in 0..2 {
        expected.extend((60..79).map(|i| marked[2 * i + offset].clone()));
    }
    expected.extend_from_slice(&marked[158..]);
    client
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .header("session_id", "explicit-cache-session")
        .json(&json!({"model":"gpt-5.4","input":marked,"stream":true,
            "prompt_cache_key":"client-routing-key","prompt_cache_retention":"in_memory",
            "prompt_cache_options":{"mode":"implicit","ttl":"30m"},
            "instructions":"固定的项目规则",
            "tools":[{"type":"function","name":"read","parameters":{"type":"object"}}]}))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    assert_eq!(RECEIVED.lock().unwrap().take(), Some(json!(expected)));
    println!("显式缓存前缀出站核验通过，前 60 组保持原序，后续工具历史继续折叠");
    // 两个功能都关闭时，普通请求保持官方行为，增强模块不改正文也不建立并发租约。
    let saved_policy = h.config.read().unwrap().providers["isolated"].clone();
    {
        let mut config = h.config.write().unwrap();
        let p = config.providers.get_mut("isolated").unwrap();
        p.worker = false;
        p.folding = false;
    }
    client
        .post(format!("http://127.0.0.1:{port}/v1/responses"))
        .header("session_id", "disabled-enhancement-session")
        .json(&json!({"model":"gpt-5.4","input":marked,"stream":true,
            "prompt_cache_key":"client-routing-key","prompt_cache_retention":"in_memory",
            "instructions":"固定的项目规则",
            "tools":[{"type":"function","name":"read","parameters":{"type":"object"}}]}))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    assert_eq!(RECEIVED.lock().unwrap().take(), Some(json!(marked)));
    assert_eq!(h.gate.lock().unwrap()["isolated"], (0, 0));
    h.config
        .write()
        .unwrap()
        .providers
        .insert("isolated".into(), saved_policy);
    println!("关闭增强的出站核验通过，原始历史和官方普通请求行为保留");
    Ok(())
}

/// 本机模拟验证固定供应商、临时凭据剥离、折叠回归与原生空白线程准备。
/// 此测试使用独立配置目录，不修改 Desktop 的真实会话和模型配置。
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "在独立进程中运行，使用本机 Codex CLI"]
async fn native_end_to_end() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::env::set_var("CC_SWITCH_TEST_HOME", dir.path());
    crate::proxy::http_client::init(None).map_err(|e| anyhow!(e))?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let upstream_task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            Router::new()
                .route("/v1/responses", post(upstream))
                .route("/v1/responses/compact", post(compact_upstream)),
        )
        .await;
    });
    let db = Arc::new(Database::memory()?);
    let config = json!({"auth":{"OPENAI_API_KEY":"local-test"},"config":format!("model_provider = \"custom\"\nmodel = \"gpt-5.4\"\n[model_providers.custom]\nname = \"custom\"\nbase_url = \"http://{addr}/v1\"\nwire_api = \"responses\"\n")});
    let provider = crate::provider::Provider::with_id(
        "isolated".into(),
        "本机模拟供应商".into(),
        config,
        None,
    );
    db.save_provider(&AppType::Codex, &provider)?;
    db.set_current_provider(&AppType::Codex, "isolated")?;
    let server = ProxyServer::new(
        ProxyConfig {
            listen_port: 0,
            ..Default::default()
        },
        db.clone(),
        None,
    );
    let port = server.start().await?.port;
    let h = Hub::open(dir.path().join("data"), None, db.clone())?;
    h.port.store(port, Ordering::SeqCst);
    let token = uid();
    *h.token.lock().unwrap() = token.clone();
    h.config.write().unwrap().providers.insert(
        "isolated".into(),
        Policy {
            worker: true,
            enabled: true,
            folding: true,
            model: "gpt-5.4".into(),
            ..Default::default()
        },
    );
    ensure!(HUB.set(h.clone()).is_ok(), "测试要求独立进程");
    let client = reqwest::Client::builder().no_proxy().build()?;
    verify_folding(&h, &client, port).await?;
    let native_url = format!(
        "http://127.0.0.1:{port}/_enhancement/native/{}/v1/responses",
        native::provider_key("isolated")
    );
    let body = json!({"model":"gpt-5.4","input":[],"stream":true});
    assert!(!client
        .post(&native_url)
        .json(&body)
        .send()
        .await?
        .status()
        .is_success());
    assert!(!client
        .post(&native_url)
        .bearer_auth("wrong-token")
        .json(&body)
        .send()
        .await?
        .status()
        .is_success());
    assert!(!client
        .post(&native_url)
        .bearer_auth(&token)
        .json(&json!({"model":"unknown","input":[]}))
        .send()
        .await?
        .status()
        .is_success());
    // 切换全局供应商后，原生专属入口仍命中已绑定供应商。
    let other = crate::provider::Provider::with_id(
        "other".into(),
        "不会命中的供应商".into(),
        json!({"auth":{"OPENAI_API_KEY":"wrong"},"config":"model = \"unavailable\""}),
        None,
    );
    db.save_provider(&AppType::Codex, &other)?;
    db.set_current_provider(&AppType::Codex, "other")?;
    client
        .post(&native_url)
        .bearer_auth(&token)
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    // 全局供应商切换后，普通请求与压缩请求都不能改变子对话的绑定。
    client
        .post(format!("{native_url}?ccse_probe=1"))
        .bearer_auth(&token)
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    assert_eq!(*LAST_URI.lock().unwrap(), "/v1/responses?ccse_probe=1");
    let history: Vec<Value> = (0..95).flat_map(|i| [
        json!({"type":"function_call","call_id":format!("compact{i}"),"name":"read","arguments":"{}"}),
        json!({"type":"function_call_output","call_id":format!("compact{i}"),"output":"ok"}),
    ]).collect();
    client
        .post(format!("{native_url}/compact?ccse_probe=2"))
        .bearer_auth(&token)
        .json(&json!({"model":"gpt-5.4","input":history}))
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    assert_eq!(
        *LAST_URI.lock().unwrap(),
        "/v1/responses/compact?ccse_probe=2"
    );
    assert_eq!(COMPACT_INPUT.lock().unwrap().take(), Some(json!(history)));
    verify_request_limits(&h, &client, &native_url, &token, &body, port).await?;
    let before = EFFORTS.lock().unwrap().len();
    let cwd = dir.path().join("workspace");
    std::fs::create_dir(&cwd)?;
    let args =
        json!({"task":"仅创建，不执行业务","cwd":cwd,"current_model":"gpt-5.4","effort":"low"});
    let planned = h.plan_task(&args, &context::CallerContext::default())?;
    let t = h.get(planned["worker_id"].as_str().unwrap())?;
    assert_eq!(t.status, "native_preparing");
    assert!(h.config.read().unwrap().settings.workspaces.is_empty());
    let home = dir.path().join("codex-home");
    std::fs::create_dir(&home)?;
    let text = native::merged_config("", &["isolated".into()], port)?;
    std::fs::write(
        home.join("config.toml"),
        text + "\n[mcp_servers.node_repl]\ncommand = \"ccse-deliberately-missing-command\"\n",
    )?;
    let exe = app_server::executable(&Settings::default())?;
    let thread = native::prepare_thread(&exe, &home, &t).await?;
    assert!(Uuid::parse_str(&thread).is_ok());
    assert_eq!(
        before,
        EFFORTS.lock().unwrap().len(),
        "准备线程不能发送业务请求"
    );
    let ready = h.update(&t.worker_id, |v| {
        v.thread_id = thread;
        v.status = "codex_managed".into();
        Ok(())
    })?;
    let handoff = native::handoff(&ready, &ready.task);
    assert_eq!(handoff["started"], false);
    let result = mcp::call(&h, "get_worker_result", &json!({"worker_id":t.worker_id})).await?;
    assert_eq!(result["next_action"]["tool"], "mcp__codex_app__read_thread");
    let wait = mcp::call(&h, "wait_worker", &json!({"worker_id":t.worker_id})).await?;
    assert_eq!(wait["next_action"]["tool"], "mcp__codex_app__wait_threads");
    for method in ["resume_worker", "send_worker_input"] {
        let continued = mcp::call(
            &h,
            method,
            &json!({"worker_id":t.worker_id,"task":"仅追加本轮要求","input":"仅追加本轮要求"}),
        )
        .await?;
        let args = &continued["next_action"]["arguments"];
        assert_eq!(args["threadId"], ready.thread_id);
        assert_eq!(args["prompt"], "仅追加本轮要求");
        assert!(args.get("model").is_none() && args.get("thinking").is_none());
    }
    assert!(
        mcp::call(&h, "close_worker", &json!({"worker_id":t.worker_id}))
            .await
            .is_err()
    );
    h.config
        .write()
        .unwrap()
        .providers
        .get_mut("isolated")
        .unwrap()
        .worker = false;
    assert!(!client
        .post(&native_url)
        .bearer_auth(&token)
        .json(&body)
        .send()
        .await?
        .status()
        .is_success());
    server.stop().await?;
    upstream_task.abort();
    Ok(())
}

/// HTTP 级并行、主会话预留，以及客户端断开后的名额回收均走真实代理。
async fn verify_request_limits(
    h: &Hub,
    client: &reqwest::Client,
    native_url: &str,
    token: &str,
    body: &Value,
    port: u16,
) -> Result<()> {
    h.official
        .set_current_provider(&AppType::Codex, "isolated")?;
    {
        let mut config = h.config.write().unwrap();
        let policy = config.providers.get_mut("isolated").unwrap();
        policy.max_requests = 4;
        policy.reserved = 1;
    }
    PEAK.store(0, Ordering::SeqCst);
    let workers = (0..6).map(|_| async {
        client
            .post(native_url)
            .bearer_auth(token)
            .json(body)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        Ok::<(), anyhow::Error>(())
    });
    futures::future::try_join_all(workers).await?;
    assert_eq!(PEAK.load(Ordering::SeqCst), 3);
    // 三个子对话占满各自名额时，主会话仍能使用预留的第四个名额。
    PEAK.store(0, Ordering::SeqCst);
    let workers = async {
        futures::future::try_join_all((0..3).map(|_| async {
            client
                .post(native_url)
                .bearer_auth(token)
                .json(body)
                .send()
                .await?
                .error_for_status()?
                .bytes()
                .await?;
            Ok::<(), anyhow::Error>(())
        }))
        .await
    };
    let main = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while ACTIVE.load(Ordering::SeqCst) < 3 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        client
            .post(format!("http://127.0.0.1:{port}/v1/responses"))
            .json(body)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        Ok::<(), anyhow::Error>(())
    };
    let (workers, main) = tokio::join!(workers, main);
    workers?;
    main?;
    assert_eq!(PEAK.load(Ordering::SeqCst), 4);
    let mut response = client
        .post(format!("{native_url}?stream_hold=1"))
        .bearer_auth(token)
        .json(body)
        .send()
        .await?
        .error_for_status()?;
    assert!(response.chunk().await?.is_some());
    assert_eq!(h.gate.lock().unwrap()["isolated"], (1, 1));
    {
        let mut config = h.config.write().unwrap();
        let policy = config.providers.get_mut("isolated").unwrap();
        policy.max_workers = 1;
        policy.queue_timeout = 1;
    }
    // 排队超时不应归还仍在输出的其他请求名额，也不能把等候请求计为运行中。
    let queued = tokio::time::timeout(
        Duration::from_secs(5),
        client.post(native_url).bearer_auth(token).json(body).send(),
    )
    .await??;
    assert!(!queued.status().is_success());
    queued.bytes().await?;
    assert_eq!(h.gate.lock().unwrap()["isolated"], (1, 1));
    drop(response);
    tokio::time::timeout(Duration::from_secs(5), async {
        while h.gate.lock().unwrap()["isolated"] != (0, 0) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await?;
    {
        let mut config = h.config.write().unwrap();
        let policy = config.providers.get_mut("isolated").unwrap();
        policy.max_workers = 3;
        policy.queue_timeout = 300;
    }
    println!("并发核验通过，三个子对话并行、主会话预留、断开回收正常");
    Ok(())
}

/// 首次目录直接使用，权限仅由供应商开关与本次缩小权限决定。
#[test]
fn native_plan_automatically_uses_current_workspace() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db = Arc::new(Database::memory()?);
    let p = crate::provider::Provider::with_id(
        "p".into(),
        "测试供应商".into(),
        json!({"config":"model = \"gpt-6.1-sol\""}),
        None,
    );
    db.save_provider(&AppType::Codex, &p)?;
    let h = Hub::open(dir.path().join("data"), None, db)?;
    h.config.write().unwrap().providers.insert(
        "p".into(),
        Policy {
            worker: true,
            model: "gpt-6.1-sol".into(),
            ..Default::default()
        },
    );
    let args = json!({"task":"只读检查","cwd":dir.path(),"effort":"high"});
    let created = h.plan_task(&args, &context::CallerContext::default())?;
    let t = h.get(created["worker_id"].as_str().unwrap())?;
    assert_eq!(t.status, "native_preparing");
    assert!(t.write);
    assert_eq!(t.effort, "high");
    assert!(h.config.read().unwrap().settings.workspaces.is_empty());
    assert!(h
        .plan_task(
            &json!({"task":"缺失目录"}),
            &context::CallerContext::default()
        )
        .is_err());
    let write = h.plan_task(
        &json!({"task":"项目内写入","cwd":dir.path(),"sandbox":"workspace-write"}),
        &context::CallerContext::default(),
    )?;
    assert!(h.get(write["worker_id"].as_str().unwrap())?.write);
    assert!(h
        .plan_task(
            &json!({"task":"拒绝全盘权限","cwd":dir.path(),"sandbox":"danger-full-access"}),
            &context::CallerContext::default(),
        )
        .is_err());
    let mut read = args;
    read["sandbox"] = json!("read-only");
    let read = h.plan_task(&read, &context::CallerContext::default())?;
    assert!(!h.get(read["worker_id"].as_str().unwrap())?.write);
    Ok(())
}

/// 首次任务共享同一背景前缀，标题仍取具体任务，后续消息不重复追加背景。
#[test]
fn native_initial_prompt_keeps_shared_context_before_task() {
    let context = "项目使用 C# 和 SQLite，只检查事务处理。";
    let first = Task {
        task: "检查订单事务".into(),
        context: context.into(),
        ..Default::default()
    };
    let second = Task {
        task: "检查库存事务".into(),
        context: context.into(),
        ..Default::default()
    };
    assert!(first.initial_prompt().starts_with(context));
    assert!(second.initial_prompt().starts_with(context));
    assert_eq!(first.initial_prompt(), format!("{context}\n\n检查订单事务"));
    assert_eq!(first.task.lines().next(), Some("检查订单事务"));
    let continued = native::handoff(&first, "只补充一个检查项");
    assert_eq!(
        continued["next_action"]["arguments"]["prompt"],
        "只补充一个检查项"
    );
    let without_context = Task {
        task: "直接检查".into(),
        ..Default::default()
    };
    assert_eq!(without_context.initial_prompt(), "直接检查");
}
