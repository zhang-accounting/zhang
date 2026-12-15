//! Scoped test hooks for offline loopback TLS, redirect, SSRF, and cache tests.
//!
//! Compiled only under `#[cfg(any(test, feature = "test_remote_hooks"))]` and re-exported as
//! `zhang_core::plugin::remote::test_hooks` only when the `test_remote_hooks` feature is enabled.
//! Default production builds compile this module out completely and hard-code [`crate::plugin::net::is_public`]
//! and `webpki-roots`.

use std::cell::RefCell;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use super::cache::CacheLimits;

/// Custom DNS resolver used by offline integration tests to map test hostnames to loopback ports or synthetic IPs.
pub type TestResolver = Arc<dyn Fn(&str, u16) -> Result<Vec<SocketAddr>, String> + Send + Sync>;

/// Override for the remote plugin cache root directory during tests, avoiding process-wide environment mutations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CacheDirOverride {
    /// Disable the persistent cache (equivalent to `ZHANG_PLUGIN_CACHE_DIR=""`).
    Disabled,
    /// Use this directory as an explicitly configured `ZHANG_PLUGIN_CACHE_DIR`.
    Explicit(PathBuf),
    /// Use this directory as a default user cache root (applies `0o700` on newly created directories).
    DefaultRoot(PathBuf),
}

/// Overrides applied to remote plugin loading while a guard is held.
#[derive(Clone, Default)]
pub struct RemoteTestHooks {
    /// Additional DER-encoded X.509 root certificates trusted by the TLS client.
    pub root_certs_der: Vec<Vec<u8>>,
    /// Replacement IP address predicate; `None` keeps [`crate::plugin::net::is_public`].
    pub address_allowed: Option<fn(IpAddr) -> bool>,
    /// Replacement DNS resolver; `None` keeps [`crate::plugin::net::resolve`].
    pub resolver: Option<TestResolver>,
    /// Replacement total fetch timeout; `None` keeps [`super::fetch::DEFAULT_FETCH_TIMEOUT`].
    pub timeout: Option<Duration>,
    /// Replacement cache root resolution; `None` reads the process environment.
    pub cache_dir: Option<CacheDirOverride>,
    /// Replacement cache eviction limits; `None` keeps [`CacheLimits::default`].
    pub cache_limits: Option<CacheLimits>,
}

thread_local! {
    static THREAD_HOOKS: RefCell<Option<RemoteTestHooks>> = const { RefCell::new(None) };
}

static GLOBAL_HOOKS: RwLock<Option<RemoteTestHooks>> = RwLock::new(None);

/// Restores the previous thread-local hooks when dropped.
pub struct ThreadHooksGuard {
    previous: Option<RemoteTestHooks>,
}

impl Drop for ThreadHooksGuard {
    fn drop(&mut self) {
        THREAD_HOOKS.with(|cell| {
            *cell.borrow_mut() = self.previous.take();
        });
    }
}

/// Restores the previous process-wide hooks when dropped.
#[cfg(feature = "test_remote_hooks")]
pub struct GlobalHooksGuard {
    previous: Option<RemoteTestHooks>,
}

#[cfg(feature = "test_remote_hooks")]
impl Drop for GlobalHooksGuard {
    fn drop(&mut self) {
        let mut guard = GLOBAL_HOOKS.write().unwrap_or_else(PoisonError::into_inner);
        *guard = self.previous.take();
    }
}

/// Install `hooks` for the current thread until the returned guard is dropped.
pub fn set_thread_hooks(hooks: RemoteTestHooks) -> ThreadHooksGuard {
    let previous = THREAD_HOOKS.with(|cell| cell.borrow_mut().replace(hooks));
    ThreadHooksGuard { previous }
}

/// Install `hooks` process-wide (including blocking worker threads) until the returned guard is dropped.
#[cfg(feature = "test_remote_hooks")]
pub fn set_global_hooks(hooks: RemoteTestHooks) -> GlobalHooksGuard {
    let mut guard = GLOBAL_HOOKS.write().unwrap_or_else(PoisonError::into_inner);
    let previous = guard.replace(hooks);
    GlobalHooksGuard { previous }
}

/// Active hooks for the current call: thread-local takes precedence over process-wide.
pub(crate) fn active_hooks() -> Option<RemoteTestHooks> {
    let thread_level = THREAD_HOOKS.with(|cell| cell.borrow().clone());
    if thread_level.is_some() {
        return thread_level;
    }
    GLOBAL_HOOKS.read().unwrap_or_else(PoisonError::into_inner).clone()
}
