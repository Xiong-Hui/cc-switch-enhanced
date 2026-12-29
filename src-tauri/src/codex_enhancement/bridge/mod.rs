//! 官方接入的唯一适配层，路由和生命周期细节在独立模块内实现。
use super::*;
mod lifecycle;
mod proxy;
pub(crate) use lifecycle::{allows_self_update, ensure_manual_update, init, shutdown};
pub(crate) use proxy::{bearer, intercept, mark_peer, pinned, prepare, routes};
