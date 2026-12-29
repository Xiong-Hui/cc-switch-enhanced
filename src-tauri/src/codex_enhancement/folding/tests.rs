//! 折叠安全、缓存前缀及状态恢复回归，独立于生产算法维护。
use super::*;
/// 状态损坏时安全重算，工具项及最近保护区间不发生增删。
#[test]
fn invalid_prefix_is_recomputed_without_losing_items() {
    let input = pairs(95);
    for (start, end) in [(0, 0), (0, usize::MAX), (60, 20), (0, 79)] {
        let prefix = Prefix {
            spans: vec![Span {
                start,
                end,
                hash: "损坏摘要".into(),
            }],
        };
        let (out, state, before, after) = transform(&input, &Policy::default(), prefix).unwrap();
        assert_eq!((before, after), (95, 17));
        assert_eq!((state.spans[0].start, state.spans[0].end), (0, 79));
        assert_eq!(out.len(), input.len());
        assert_eq!(out[158..], input[158..]);
        let mut original = input.iter().map(Value::to_string).collect::<Vec<_>>();
        let mut folded = out.iter().map(Value::to_string).collect::<Vec<_>>();
        original.sort();
        folded.sort();
        assert_eq!(original, folded);
    }
}
fn pairs(n: usize) -> Vec<Value> {
    (0..n).flat_map(|i|[json!({"type":"function_call","name":"read","arguments":"{}","call_id":format!("c{i}")}),json!({"type":"function_call_output","output":"ok","call_id":format!("c{i}")})]).collect()
}
#[test]
fn conservative_fixtures() {
    let cases: Value = serde_json::from_str(include_str!(
        "../../../../enhancement/fixtures/fold-cases.json"
    ))
    .unwrap();
    for c in cases["cases"].as_array().unwrap() {
        let input = pairs(c["pairs"].as_u64().unwrap() as usize);
        let mut old = Prefix::default();
        old.spans = c["previous"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                let start = v[0].as_u64().unwrap() as usize;
                let end = v[1].as_u64().unwrap() as usize;
                Span {
                    start,
                    end,
                    hash: digest(&input[..end * 2]),
                }
            })
            .collect();
        let (out, s, _, n) = transform(&input, &Policy::default(), old)
            .unwrap_or_else(|| (input.clone(), Prefix::default(), 0, runs(&input)));
        assert_eq!(
            json!(s.spans.iter().map(|s| [s.start, s.end]).collect::<Vec<_>>()),
            c["spans"]
        );
        assert_eq!(n, c["runs"].as_u64().unwrap() as usize);
        assert_eq!(out.len(), input.len());
    }
}
#[test]
fn barriers_and_validation() {
    // 不同类型的中间消息均需保持原位，防止移除模式开关后扩大重排范围。
    for barrier in [
        json!({"type":"message","role":"developer","content":"保留执行规则"}),
        json!({"type":"message","role":"user","content":"补充任务要求"}),
        json!({"type":"message","role":"assistant","content":"阶段回复"}),
        json!({"type":"reasoning","id":"boundary"}),
        json!({"type":"agent_message","text":"执行进度"}),
    ] {
        let mut input = pairs(95);
        input.insert(60, barrier.clone());
        let (output, ..) = transform(&input, &Policy::default(), Prefix::default()).unwrap();
        assert_eq!(output[60], barrier);
        assert_eq!(output[159..], input[159..]);
        assert_eq!(output.len(), input.len());
    }
    let mut v = pairs(95);
    v.insert(60, json!({"type":"message","role":"developer"}));
    let (out, ..) = transform(&v, &Policy::default(), Prefix::default()).unwrap();
    assert_eq!(out[60], v[60]);
    assert_eq!(v[159..], out[159..]);
    v.pop();
    assert!(groups(&v).is_none());
    let mut v = pairs(3);
    v.swap(1, 2);
    assert_eq!(groups(&v).unwrap().len(), 2);
    v[4]["call_id"] = json!("c0");
    assert!(groups(&v).is_none());
}

fn folded_request(n: usize) -> Value {
    json!({"model":"test-model","input":pairs(n),"instructions":"稳定的项目规则",
        "tools":[{"type":"function","name":"read","parameters":{"type":"object"}}],
        "prompt_cache_key":"client-controlled-key","prompt_cache_retention":"in_memory"})
}
fn test_hub() -> (tempfile::TempDir, Arc<Hub>, Policy) {
    let dir = tempfile::tempdir().unwrap();
    let h = Hub::open(
        dir.path().into(),
        None,
        Arc::new(Database::memory().unwrap()),
    )
    .unwrap();
    let p = Policy {
        folding: true,
        ..Default::default()
    };
    (dir, h, p)
}
fn state_rows(h: &Hub) -> Vec<String> {
    h.db.lock()
        .unwrap()
        .prepare("SELECT data FROM fold_states ORDER BY key")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect()
}
/// 无关策略变更、短请求重试和程序重启均保留同一条折叠状态。
#[test]
fn cache_state_survives_settings_retries_and_restart() {
    let (dir, h, mut p) = test_hub();
    let mut original = folded_request(95);
    apply(&h, &mut original, &p, "p", "m", Some("s"), false).unwrap();
    p.max_requests = 20;
    p.max_workers = 8;
    p.queue_timeout = 600;
    p.effort = "high".into();
    p.model = "new-default".into();
    p.target_runs = 81;
    let mut changed = folded_request(95);
    apply(&h, &mut changed, &p, "p", "m", Some("s"), false).unwrap();
    assert_eq!(original, changed);
    assert_eq!(state_rows(&h).len(), 1);
    let mut longer = folded_request(160);
    apply(&h, &mut longer, &p, "p", "m", Some("s"), false).unwrap();
    let saved = state_rows(&h);
    assert_eq!(
        serde_json::from_str::<Prefix>(&saved[0])
            .unwrap()
            .spans
            .len(),
        2
    );
    let mut retry = folded_request(95);
    apply(&h, &mut retry, &p, "p", "m", Some("s"), false).unwrap();
    assert_eq!(retry, original);
    assert_eq!(state_rows(&h), saved);
    let mut intermediate_retry = folded_request(150);
    apply(&h, &mut intermediate_retry, &p, "p", "m", Some("s"), false).unwrap();
    assert_eq!(
        state_rows(&h),
        saved,
        "较短请求的最近保护区不能覆盖更长历史的状态"
    );
    drop(h);
    let h = Hub::open(
        dir.path().into(),
        None,
        Arc::new(Database::memory().unwrap()),
    )
    .unwrap();
    let mut repeated = folded_request(160);
    apply(&h, &mut repeated, &p, "p", "m", Some("s"), false).unwrap();
    assert_eq!(repeated, longer);
}
/// 路由缓存键允许相同，折叠状态仍按真实会话、供应商、模型和主子对话隔离。
#[test]
fn cache_identity_is_scoped_and_unknown_sessions_are_untouched() {
    let (_dir, h, p) = test_hub();
    for (provider, model, session, worker) in [
        ("p", "m", "a", false),
        ("p", "m", "b", false),
        ("q", "m", "a", false),
        ("p", "n", "a", false),
        ("p", "m", "a", true),
    ] {
        let mut body = folded_request(95);
        let stable = body.clone();
        apply(&h, &mut body, &p, provider, model, Some(session), worker).unwrap();
        assert_ne!(body["input"], stable["input"]);
        body["input"] = stable["input"].clone();
        assert_eq!(body, stable, "工具定义、指令和客户端缓存控制必须保持原样");
    }
    assert_eq!(state_rows(&h).len(), 5);
    for session in [None, Some("")] {
        let mut body = folded_request(95);
        let original = body.clone();
        apply(&h, &mut body, &p, "p", "m", session, false).unwrap();
        assert_eq!(body, original);
    }
}
/// 已折叠段在未超过阈值时逐字节稳定，追加新区间时也保留旧输出前缀。
#[test]
fn appended_history_keeps_serialized_prefix_and_protected_tail() {
    let p = Policy::default();
    let (first, prefix, ..) = transform(&pairs(95), &p, Prefix::default()).unwrap();
    assert_eq!(first.len(), pairs(95).len());
    for n in 96..=158 {
        let (next, state, ..) = transform(&pairs(n), &p, prefix.clone()).unwrap();
        assert_eq!(state, prefix);
        assert_eq!(
            serde_json::to_vec(&next[..first.len()]).unwrap(),
            serde_json::to_vec(&first).unwrap()
        );
    }
    let (next, state, ..) = transform(&pairs(160), &p, prefix.clone()).unwrap();
    assert_eq!(state.spans[0], prefix.spans[0]);
    assert_eq!(next[..158], first[..158]);
    assert_eq!(next[288..], pairs(160)[288..]);
}
/// 合成回放只比较相邻请求的稳定前缀字节，不冒充上游实际命中 Token。
#[test]
fn cache_prefix_replay_report() {
    for change_settings in [false, true] {
        let mut p = Policy::default();
        let mut state = Prefix::default();
        let mut legacy = HashMap::<String, Vec<usize>>::new();
        let (mut previous_new, mut previous_old) = (vec![], vec![]);
        let (mut new_bytes, mut old_bytes, mut baseline_bytes) = (0_u64, 0_u64, 0_u64);
        for n in 1..=500 {
            if change_settings {
                p.queue_timeout = 300 + n as u64 / 25;
            }
            let input = pairs(n);
            let old_bounds = legacy.entry(digest(&p)).or_default();
            let mut old_spans = vec![];
            let mut start = 0;
            for &end in old_bounds.iter() {
                old_spans.push(Span {
                    start,
                    end,
                    hash: String::new(),
                });
                start = end;
            }
            let mut old = build(&input, &groups(&input).unwrap(), &old_spans);
            if runs(&old) > p.target_runs {
                let end = n - p.keep_recent;
                old_bounds.push(end);
                old_spans.push(Span {
                    start,
                    end,
                    hash: String::new(),
                });
                old = build(&input, &groups(&input).unwrap(), &old_spans);
            }
            let next = if let Some((out, next_state, ..)) = transform(&input, &p, state.clone()) {
                state = next_state;
                out
            } else {
                input.clone()
            };
            let next = serde_json::to_vec(&next).unwrap();
            let old = serde_json::to_vec(&old).unwrap();
            let common =
                |a: &[u8], b: &[u8]| a.iter().zip(b).take_while(|(a, b)| a == b).count() as u64;
            new_bytes += common(&previous_new, &next);
            old_bytes += common(&previous_old, &old);
            if n > 1 {
                baseline_bytes += serde_json::to_vec(&pairs(n - 1)).unwrap().len() as u64 - 1;
            }
            previous_new = next;
            previous_old = old;
        }
        println!("合成回放 500 次，调整无关设置={change_settings}，旧前缀 {old_bytes} 字节，新前缀 {new_bytes} 字节，未折叠参考 {baseline_bytes} 字节");
        if change_settings {
            assert!(new_bytes > old_bytes);
        } else {
            assert_eq!(new_bytes, old_bytes);
        }
    }
}

/// 实际旧库格式和完整策略摘要参与迁移，升级后出站正文必须与此前相同。
#[test]
fn upgrading_legacy_state_preserves_outbound_prefix() {
    let (_dir, h, p) = test_hub();
    let input = pairs(160);
    let legacy = json!({"bounds":[79,144],"hash":digest(&input[..288])});
    let key = digest(&("conservative-v1", "p", "m", "s", false, &p));
    h.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO fold_states VALUES(?,?,unixepoch()+604800,?)",
            params![key, legacy.to_string(), "p"],
        )
        .unwrap();
    let state = decode_prefix(&legacy.to_string(), &input);
    let expected = build(&input, &groups(&input).unwrap(), &state.spans);
    let mut body = folded_request(160);
    apply(&h, &mut body, &p, "p", "m", Some("s"), false).unwrap();
    assert_eq!(body["input"], json!(expected));
    assert_eq!(state_rows(&h).len(), 1);
    let saved: Prefix = serde_json::from_str(&state_rows(&h)[0]).unwrap();
    assert_eq!(saved, state);
}

/// 并发重试乱序到达时，较旧请求不能覆盖较新请求已经固定的前缀。
#[test]
fn concurrent_requests_do_not_roll_back_cache_state() {
    let (_dir, h, p) = test_hub();
    let mut initial = folded_request(95);
    apply(&h, &mut initial, &p, "p", "m", Some("s"), false).unwrap();
    let handles = [160, 95, 150, 160, 95]
        .into_iter()
        .map(|n| {
            let h = h.clone();
            let p = p.clone();
            std::thread::spawn(move || {
                let mut body = folded_request(n);
                apply(&h, &mut body, &p, "p", "m", Some("s"), false).unwrap();
            })
        })
        .collect::<Vec<_>>();
    for handle in handles {
        handle.join().unwrap();
    }
    let saved: Prefix = serde_json::from_str(&state_rows(&h)[0]).unwrap();
    assert_eq!(saved.spans.last().unwrap().end, 144);
}

/// 数据库写入失败时不能先修改正文，否则下次请求会突然换回未折叠历史。
#[test]
fn database_failure_keeps_original_request_and_rolls_back_state() {
    let (_dir, h, p) = test_hub();
    h.db.lock()
        .unwrap()
        .execute("DROP TABLE fold_records", [])
        .unwrap();
    let mut body = folded_request(95);
    let original = body.clone();
    assert!(apply(&h, &mut body, &p, "p", "m", Some("s"), false).is_err());
    assert_eq!(body, original);
    assert!(state_rows(&h).is_empty());
}

/// 上游显式标记的缓存前缀保持原序，仅折叠标记之后的完整工具组。
#[test]
fn explicit_cache_breakpoints_preserve_the_entire_marked_prefix() {
    let (_dir, h, p) = test_hub();
    let mut body = folded_request(95);
    body["input"][119]["output"] =
        json!([{"type":"input_text","text":"固定检查结果","prompt_cache_breakpoint":true}]);
    body["prompt_cache_options"] = json!({"mode":"implicit","ttl":"30m"});
    let original = body.clone();
    apply(&h, &mut body, &p, "p", "m", Some("explicit"), false).unwrap();
    assert_eq!(
        body["input"].as_array().unwrap()[..120],
        original["input"].as_array().unwrap()[..120]
    );
    assert_ne!(
        body["input"], original["input"],
        "标记之后仍有收益的历史继续折叠"
    );
    assert_eq!(
        body["prompt_cache_options"],
        original["prompt_cache_options"]
    );
    let mut repeated = original;
    apply(&h, &mut repeated, &p, "p", "m", Some("explicit"), false).unwrap();
    assert_eq!(repeated, body);
}

/// 最近标记和并行工具组边界均优先保护，关闭的标记不能阻止正常折叠。
#[test]
fn cache_breakpoints_respect_parallel_groups_and_disabled_markers() {
    let p = Policy::default();
    let mut parallel = pairs(95);
    parallel.swap(1, 2);
    parallel[2]["output"] =
        json!([{"type":"input_text","text":"固定结果","prompt_cache_breakpoint":true}]);
    let (out, ..) = transform(&parallel, &p, Prefix::default()).unwrap();
    assert_eq!(out[..4], parallel[..4], "标记所在并行调用必须整体保留");
    let mut protected = pairs(95);
    protected[189]["output"] =
        json!([{"type":"input_text","text":"最近结果","prompt_cache_breakpoint":true}]);
    assert!(transform(&protected, &p, Prefix::default()).is_none());
    protected[189]["output"][0]["prompt_cache_breakpoint"] = json!(false);
    assert!(transform(&protected, &p, Prefix::default()).is_some());
    assert!(!has_cache_breakpoint(
        &json!({"output":"prompt_cache_breakpoint: true"})
    ));
}

/// 旧版已发送的有效折叠前缀继续复用，新增缓存保护不能单纯因为升级而解开历史。
#[test]
fn breakpoint_protection_does_not_unfold_valid_existing_history() {
    let p = Policy::default();
    let mut input = pairs(95);
    input[189]["output"] =
        json!([{"type":"input_text","text":"缓存边界","prompt_cache_breakpoint":true}]);
    let old = Prefix {
        spans: vec![Span {
            start: 0,
            end: 79,
            hash: digest(&input[..158]),
        }],
    };
    let expected = build(&input, &groups(&input).unwrap(), &old.spans);
    let (out, next, ..) = transform(&input, &p, old.clone()).unwrap();
    assert_eq!(out, expected);
    assert_eq!(next, old);
}

/// 损坏摘要不能伪装成尚未到达的长历史，否则每次追加都会重新生成折叠边界。
#[test]
fn corrupt_long_state_is_repaired_instead_of_being_kept_as_a_retry() {
    let (_dir, h, p) = test_hub();
    let key = digest(&("cache-prefix-v2", "p", "m", "s", false));
    h.db.lock()
        .unwrap()
        .execute(
            "INSERT INTO fold_states VALUES(?,?,unixepoch()+604800,?)",
            params![
                key,
                json!({"spans":[{"start":0,"end":usize::MAX,"hash":"损坏摘要"}]}).to_string(),
                "p"
            ],
        )
        .unwrap();
    let mut first = folded_request(95);
    apply(&h, &mut first, &p, "p", "m", Some("s"), false).unwrap();
    let saved: Prefix = serde_json::from_str(&state_rows(&h)[0]).unwrap();
    assert_eq!(saved.spans[0].end, 79);
    let mut next = folded_request(96);
    apply(&h, &mut next, &p, "p", "m", Some("s"), false).unwrap();
    assert_eq!(
        next["input"].as_array().unwrap()[..190],
        first["input"].as_array().unwrap()[..]
    );
}
