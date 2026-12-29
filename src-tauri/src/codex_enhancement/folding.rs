//! 只改变出站副本。边界以完整工具组计数，绝不在未配对的并行调用中切开。
use super::*;
use std::collections::HashSet;
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Call,
    Reason,
    Agent,
    Developer,
    Output,
    Assistant,
    Other,
}
use Kind::*;
fn kind(v: &Value) -> Kind {
    match v["type"].as_str() {
        Some("function_call" | "custom_tool_call") => Call,
        Some("function_call_output" | "custom_tool_call_output") => Output,
        Some("reasoning") => Reason,
        Some("agent_message") => Agent,
        Some("message") => match v["role"].as_str() {
            Some("developer") => Developer,
            Some("assistant") => Assistant,
            _ => Other,
        },
        _ => Other,
    }
}
/// 与旧代理相同，取三种统计口径中的最大值。
fn runs(input: &[Value]) -> usize {
    (0..3)
        .map(|rule| {
            let (mut n, mut open) = (0, false);
            for v in input {
                let k = kind(v);
                let seg = match k {
                    Call => true,
                    Reason => rule != 0,
                    Agent | Assistant => rule != 1,
                    _ => false,
                };
                if (seg && !open) || (rule == 1 && k == Assistant) {
                    n += 1
                }
                open = seg;
            }
            n
        })
        .max()
        .unwrap_or_default()
}
fn groups(input: &[Value]) -> Option<Vec<(usize, usize)>> {
    let mut seen = HashSet::new();
    let mut pending = HashMap::new();
    let mut ranges = vec![];
    let mut start = None;
    for (i, v) in input.iter().enumerate() {
        match kind(v) {
            Call => {
                let id = v["call_id"].as_str()?;
                if id.is_empty() || !seen.insert(id) {
                    return None;
                }
                pending.insert(id, v["type"].as_str()?);
                start.get_or_insert(i);
            }
            Output => {
                let name = pending.remove(v["call_id"].as_str()?)?;
                if v["type"].as_str()?.strip_suffix("_output")? != name {
                    return None;
                }
                if pending.is_empty() {
                    ranges.push((start.take()?, i + 1))
                }
            }
            Reason | Agent => {
                start.get_or_insert(i);
            }
            _ => {
                if !pending.is_empty() {
                    return None;
                }
                start = None;
            }
        }
    }
    pending.is_empty().then_some(ranges)
}
/// 统一使用保守折叠，指令和中间消息保持原位，仅重排相邻的工具调用及结果。
fn build(input: &[Value], ranges: &[(usize, usize)], spans: &[Span]) -> Vec<Value> {
    let mut out = input.to_vec();
    for span in spans {
        let part = &mut out[ranges[span.start].0..ranges[span.end - 1].1];
        for segment in part.split_mut(|v| !matches!(kind(v), Call | Output)) {
            segment.sort_by_key(kind)
        }
    }
    out
}
/// 记录每段原始前缀摘要，较短的重试请求可以复用已完成的区间。
#[derive(Clone, Serialize, Deserialize, Debug, PartialEq, Eq)]
struct Span {
    start: usize,
    end: usize,
    hash: String,
}
#[derive(Clone, Serialize, Deserialize, Default, Debug, PartialEq, Eq)]
struct Prefix {
    spans: Vec<Span>,
}
impl Prefix {
    /// 状态格式必须完整，损坏摘要不能被当成尚未到达的长历史而永久保留。
    fn valid(&self) -> bool {
        self.spans.iter().all(|s| {
            s.start < s.end && s.hash.len() == 64 && s.hash.bytes().all(|b| b.is_ascii_hexdigit())
        }) && self.spans.windows(2).all(|w| w[0].end <= w[1].start)
    }
}

/// 只检查结构化标记，不解析工具输出中的文本，也不新增供应商缓存参数。
fn has_cache_breakpoint(value: &Value) -> bool {
    match value {
        Value::Object(fields) => {
            fields
                .get("prompt_cache_breakpoint")
                .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
                || fields.values().any(has_cache_breakpoint)
        }
        Value::Array(items) => items.iter().any(has_cache_breakpoint),
        _ => false,
    }
}
/// 沿用旧版已经发送给上游的区间，升级程序本身不能改变有效历史的排列。
fn decode_prefix(raw: &str, input: &[Value]) -> Prefix {
    if let Ok(prefix) = serde_json::from_str::<Prefix>(raw) {
        return if prefix.valid() {
            prefix
        } else {
            Prefix::default()
        };
    }
    #[derive(Deserialize)]
    struct Legacy {
        bounds: Vec<usize>,
        hash: String,
    }
    let Some((legacy, ranges)) = serde_json::from_str::<Legacy>(raw).ok().zip(groups(input)) else {
        return Prefix::default();
    };
    let Some(&end) = legacy.bounds.last() else {
        return Prefix::default();
    };
    if legacy.bounds.first() == Some(&0)
        || legacy.bounds.windows(2).any(|w| w[0] >= w[1])
        || end > ranges.len()
        || digest(&input[..ranges[end - 1].1]) != legacy.hash
    {
        return Prefix::default();
    }
    let mut start = 0;
    let spans = legacy
        .bounds
        .into_iter()
        .map(|end| {
            let span = Span {
                start,
                end,
                hash: digest(&input[..ranges[end - 1].1]),
            };
            start = end;
            span
        })
        .collect();
    Prefix { spans }
}
fn transform(
    input: &[Value],
    p: &Policy,
    old: Prefix,
) -> Option<(Vec<Value>, Prefix, usize, usize)> {
    let before = runs(input);
    if before <= p.target_runs && old.spans.is_empty() {
        return None;
    }
    let ranges = groups(input)?;
    let limit = ranges.len().checked_sub(p.keep_recent)?;
    // 显式标记表示调用方希望复用此前的完整前缀，该范围及所在并行工具组保持原序。
    let protected = input
        .iter()
        .rposition(has_cache_breakpoint)
        .map_or(0, |last| {
            ranges.partition_point(|(start, _)| *start <= last)
        });
    if limit == 0 {
        return None;
    }
    let hash = |b: usize| digest(&input[..ranges[b - 1].1]);
    let mut spans = if old.valid() { old.spans } else { vec![] };
    // 较长前缀的摘要已覆盖其前面所有输入，正常请求只需验证一次完整前缀。
    // 历史截断或分叉时再逐步回退，避免长对话每次重复序列化所有历史区间。
    spans.truncate(spans.partition_point(|s| s.end <= limit));
    while spans.last().is_some_and(|span| hash(span.end) != span.hash) {
        spans.pop();
    }
    let mut out = build(input, &ranges, &spans);
    let mut after = runs(&out);
    let start = spans
        .last()
        .map_or(protected, |span| span.end.max(protected));
    if after > p.target_runs && start < limit {
        // 批量折叠新增历史，已有区间永久保留原输出，降低长对话反复失效的频率。
        // 旧版已发送的有效区间继续复用，新区间不得进入显式标记保护的前缀。
        let mut next_spans = spans.clone();
        next_spans.push(Span {
            start,
            end: limit,
            hash: hash(limit),
        });
        let next = build(input, &ranges, &next_spans);
        let count = runs(&next);
        if count < after && after - count >= p.minimum_gain {
            spans = next_spans;
            out = next;
            after = count;
        }
    }
    let b = spans.last()?.end;
    if before <= after
        || groups(&out).is_none()
        || out[ranges[b - 1].1..] != input[ranges[b - 1].1..]
    {
        return None;
    }
    Some((out, Prefix { spans }, before, after))
}
/// 记录边界和摘要，数据库异常或历史不完整时保持原请求。
pub(super) fn apply(
    h: &Hub,
    body: &mut Value,
    p: &Policy,
    provider: &str,
    model: &str,
    session: Option<&str>,
    worker: bool,
) -> anyhow::Result<()> {
    if !p.folding || worker && !p.fold_workers || !body["previous_response_id"].is_null() {
        return Ok(());
    }
    let Some(input) = body["input"].as_array() else {
        return Ok(());
    };
    if input.iter().any(|v| {
        matches!(
            v["type"].as_str(),
            Some("compaction" | "compaction_trigger" | "item_reference")
        )
    }) {
        return Ok(());
    }
    // 缺少可信会话标识时保持原历史，避免每次无状态折叠产生不同的出站前缀。
    let Some(session) = session.filter(|s| !s.trim().is_empty()) else {
        return Ok(());
    };
    // 并发、超时、模型默认值和折叠阈值不是会话身份，调整它们不能清空缓存前缀。
    let key = digest(&("cache-prefix-v2", provider, model, session, worker));
    let legacy_key = digest(&("conservative-v1", provider, model, session, worker, p));
    let (before, after) = {
        // 一次事务覆盖读取、计算和落库，同会话并行重试不会相互覆盖刚形成的边界。
        let mut db = h.db.lock().unwrap();
        let tx = db.transaction()?;
        let saved: Option<(String, String)> = tx
            .query_row(
                "SELECT key,data FROM fold_states WHERE key IN (?1,?2) AND expires>unixepoch() ORDER BY key=?1 DESC LIMIT 1",
                params![key, legacy_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let old = saved
            .as_ref()
            .map(|(_, raw)| decode_prefix(raw, input))
            .unwrap_or_default();
        let old_end = old.spans.last().map_or(0, |s| s.end);
        let shorter_retry = groups(input).is_some_and(|ranges| {
            old_end > ranges.len().saturating_sub(p.keep_recent)
                && old.valid()
                && old
                    .spans
                    .iter()
                    .rev()
                    .find(|s| s.end <= ranges.len())
                    .is_none_or(|s| digest(&input[..ranges[s.end - 1].1]) == s.hash)
        });
        let Some((out, state, before, after)) = transform(input, p, old) else {
            return Ok(());
        };
        // 较短的历史重试可以使用自身前缀，但不能让数据库退回更早的折叠进度。
        if !shorter_retry {
            tx.execute(
                "INSERT OR REPLACE INTO fold_states VALUES(?,?,unixepoch()+604800,?)",
                params![key, serde_json::to_string(&state)?, provider],
            )?;
            if saved
                .as_ref()
                .is_some_and(|(source, _)| source == &legacy_key)
            {
                tx.execute("DELETE FROM fold_states WHERE key=?", [&legacy_key])?;
            }
        }
        // 保留历史表结构以兼容已有数据，新记录统一标记为保守折叠。
        tx.execute("INSERT INTO fold_records(provider,model,worker,before,after,compatible) VALUES(?,?,?,?,?,0)",params![provider,model,worker,before,after])?;
        tx.commit()?;
        body["input"] = Value::Array(out);
        (before, after)
    };
    h.emit(
        "fold-completed",
        json!({"provider":provider,"before":before,"after":after}),
    );
    Ok(())
}
#[cfg(test)]
#[path = "folding/tests.rs"]
mod tests;
