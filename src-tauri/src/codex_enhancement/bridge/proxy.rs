//! Worker 路由凭据只在本进程生效。扩展类型不可从客户端请求头伪造。
use super::*;
use crate::{
    mode::stack::StackTarget,
    proxy::{server::ProxyState, ProxyError},
};
use axum::{
    body::Body, extract::Request, middleware::Next, response::Response, routing::post, Router,
};
use futures::StreamExt;
use http::{Extensions, HeaderMap};
#[derive(Clone)]
struct Local;
pub(crate) fn mark_peer(e: &mut Extensions, peer: std::net::SocketAddr) {
    if peer.ip().is_loopback() {
        e.insert(Local);
    }
}
pub(crate) fn routes(
    responses: axum::routing::MethodRouter<ProxyState>,
    compact: axum::routing::MethodRouter<ProxyState>,
) -> Router<ProxyState> {
    Router::new()
        .route("/_enhancement/mcp", post(mcp::handle))
        .route("/_enhancement/native/:provider/v1/responses", responses)
        .route(
            "/_enhancement/native/:provider/v1/responses/compact",
            compact,
        )
}
/// 统一包裹普通和子对话请求，让排队名额覆盖整个响应流。
/// MCP、健康检查及其他应用请求保持官方行为。
pub(crate) async fn intercept(mut request: Request, next: Next) -> Result<Response, ProxyError> {
    let path = request.uri().path();
    let relevant = path.starts_with("/_enhancement/native/")
        || matches!(
            path,
            "/responses"
                | "/v1/responses"
                | "/v1/v1/responses"
                | "/codex/v1/responses"
                | "/responses/compact"
                | "/v1/responses/compact"
                | "/v1/v1/responses/compact"
                | "/codex/v1/responses/compact"
        );
    if !relevant {
        return Ok(next.run(request).await);
    }
    let lease = begin(&mut request)?;
    Ok(lease.hold(next.run(request).await))
}
/// 原生对话的路由由专属本机供应商入口确定，不能跟随全局当前供应商漂移。
#[derive(Clone)]
struct NativeProvider(String);
pub(crate) fn bearer(r: &Request) -> Option<&str> {
    r.extensions().get::<Local>()?;
    r.headers()
        .get("authorization")?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}
/// 独占本地路由先剥离临时认证，再复用官方 Responses 处理器。
pub(crate) fn begin(r: &mut Request) -> Result<Lease, ProxyError> {
    let lease = Lease::default();
    let endpoint = if r.uri().path().ends_with("/responses/compact") {
        "/v1/responses/compact"
    } else {
        "/v1/responses"
    };
    if let Some(key) = r
        .uri()
        .path()
        .strip_prefix("/_enhancement/native/")
        .and_then(|v| v.strip_suffix(endpoint))
    {
        let h = HUB
            .get()
            .ok_or_else(|| ProxyError::InvalidRequest("原生子对话服务尚未初始化".into()))?;
        let authenticated = {
            use subtle::ConstantTimeEq;
            let token = h.token.lock().unwrap();
            !token.is_empty()
                && bearer(r)
                    .is_some_and(|value| bool::from(value.as_bytes().ct_eq(token.as_bytes())))
        };
        if !authenticated {
            return Err(ProxyError::InvalidRequest("原生子对话本机凭据无效".into()));
        }
        let provider = h
            .config
            .read()
            .unwrap()
            .providers
            .keys()
            .find(|id| native::provider_key(id) == key)
            .cloned()
            .ok_or_else(|| ProxyError::InvalidRequest("原生子对话供应商不存在".into()))?;
        r.headers_mut().remove("authorization");
        r.extensions_mut().insert(NativeProvider(provider));
        // 路由规范化时保留查询参数，避免原生子对话与普通请求行为不一致。
        let uri = match r.uri().query() {
            Some(query) => format!("{endpoint}?{query}")
                .parse()
                .map_err(|_| ProxyError::InvalidRequest("子对话请求地址无效".into()))?,
            None => http::Uri::from_static(endpoint),
        };
        *r.uri_mut() = uri;
    }
    if HUB
        .get()
        .is_some_and(|h| h.enabled() || h.worker_service_needed())
    {
        r.extensions_mut().insert(lease.clone());
    }
    Ok(lease)
}
pub(crate) fn pinned(ext: &Extensions, body: &Value) -> Result<Option<StackTarget>, ProxyError> {
    if let Some(native) = ext.get::<NativeProvider>() {
        let fail = || ProxyError::InvalidRequest("原生子对话供应商已停用或不支持此模型".into());
        let h = HUB.get().ok_or_else(fail)?;
        let model = body["model"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(fail)?;
        let policy = h.policy(&native.0, model);
        if !policy.worker {
            return Err(fail());
        }
        let allowed = h
            .providers()
            .map_err(|_| fail())?
            .into_iter()
            .find(|p| p["id"] == native.0)
            .is_some_and(|p| {
                p["models"]
                    .as_array()
                    .is_some_and(|models| models.iter().any(|v| v == model))
            });
        if !allowed {
            return Err(fail());
        }
        let provider = h
            .official
            .get_provider_by_id(&native.0, &AppType::Codex)
            .map_err(|_| fail())?
            .filter(|p| !providers::is_codex_official_provider(p))
            .ok_or_else(fail)?;
        return Ok(Some(StackTarget {
            provider,
            original_model: model.into(),
            upstream_model: model.into(),
        }));
    }
    Ok(None)
}

#[derive(Clone, Default)]
pub(crate) struct Lease(Arc<Mutex<Option<Permit>>>);
struct Permit(String, bool);
impl Drop for Permit {
    fn drop(&mut self) {
        if let Some(h) = HUB.get() {
            if let Some(c) = h.gate.lock().unwrap().get_mut(&self.0) {
                c.0 -= 1;
                if self.1 {
                    c.1 -= 1;
                }
            }
        }
    }
}
impl Lease {
    /// 即使上游提前返回了响应头，也要直到流结束或客户端断开才归还名额。
    pub(crate) fn hold(self, r: Response) -> Response {
        if self.0.lock().unwrap().is_none() {
            return r;
        }
        #[cfg(test)]
        eprintln!("代理响应状态 {}", r.status());
        let (parts, body) = r.into_parts();
        let mut stream = body.into_data_stream();
        Response::from_parts(
            parts,
            Body::from_stream(
                async_stream::stream! {let _guard=self;while let Some(item)=stream.next().await{yield item}},
            ),
        )
    }
}
pub(crate) async fn prepare(
    ext: &Extensions,
    headers: &HeaderMap,
    id: &str,
    body: &mut Value,
    native: bool,
    endpoint: &str,
) -> Result<(), ProxyError> {
    let (Some(h), Some(lease)) = (HUB.get(), ext.get::<Lease>()) else {
        return Ok(());
    };
    let native_worker = ext.get::<NativeProvider>().is_some();
    let worker = native_worker;
    let model = body["model"].as_str().unwrap_or_default().to_owned();
    let p = h.policy(id, &model);
    // 先释放租约互斥锁，再归还供应商名额，统一锁顺序以免重试时互相等待。
    let previous = lease.0.lock().unwrap().take();
    drop(previous);
    if !p.enabled {
        return Ok(());
    }
    let until = tokio::time::Instant::now() + Duration::from_secs(p.queue_timeout);
    loop {
        {
            let mut gate = h.gate.lock().unwrap();
            let c = gate.entry(id.to_string()).or_default();
            let limit = if native_worker {
                p.max_workers.min(p.max_requests - p.reserved)
            } else {
                p.max_requests - p.reserved
            };
            if c.0 < p.max_requests && (!worker || c.1 < limit) {
                c.0 += 1;
                c.1 += worker as usize;
                *lease.0.lock().unwrap() = Some(Permit(id.into(), worker));
                break;
            }
        }
        if tokio::time::Instant::now() >= until {
            return Err(ProxyError::Timeout("供应商请求排队超时".into()));
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    // 远程压缩由 Codex 管理，折叠只处理完整历史的正常 Responses 请求。
    let compact = endpoint
        .split('?')
        .next()
        .is_some_and(|path| path.ends_with("/compact"));
    if native && !compact && p.folding {
        let session = folding_session(headers, body);
        if let Err(e) = folding::apply(h, body, &p, id, &model, session.as_deref(), worker) {
            log::warn!("折叠未生效，使用原始历史 {e}")
        }
    }
    Ok(())
}

/// 缓存路由键可能由多个线程共享，不能替代真实会话 ID 来读取折叠状态。
fn folding_session(headers: &HeaderMap, body: &Value) -> Option<String> {
    [
        "session_id",
        "x-session-id",
        "session-id",
        "thread-id",
        "x-thread-id",
    ]
    .iter()
    .filter_map(|key| headers.get(*key)?.to_str().ok())
    .chain(body["metadata"]["session_id"].as_str())
    .map(str::trim)
    .find(|value| !value.is_empty())
    .map(String::from)
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    #[test]
    fn session_aliases_are_stable_and_cache_routing_keys_are_not_session_ids() {
        for key in [
            "session_id",
            "x-session-id",
            "session-id",
            "thread-id",
            "x-thread-id",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(key, "stable-thread".parse().unwrap());
            assert_eq!(
                folding_session(&headers, &json!({})).as_deref(),
                Some("stable-thread")
            );
        }
        assert_eq!(
            folding_session(
                &HeaderMap::new(),
                &json!({"metadata":{"session_id":"metadata-thread"}})
            )
            .as_deref(),
            Some("metadata-thread")
        );
        assert!(folding_session(&HeaderMap::new(), &json!({"prompt_cache_key":"shared-routing-key","previous_response_id":"changes-per-request"})).is_none());
    }
}
