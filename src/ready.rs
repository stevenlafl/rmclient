//! The library-ready gate (DotFiles state 2). Postload sets the state to ready before the stale
//! resource cleanup starts (cleanupNextStaleResource). The reconnect sync waits for it ("Library
//! not ready, scheduling reconnect after ready state", FUN_140136c80 runs again whole once ready),
//! and a full requestSync before it is dropped ("full sync request ignored - library not ready").
//! Entry syncs from SyncComplete are not gated (docs/traces/page-edits.md 10).

use std::sync::OnceLock;

fn gate() -> &'static tokio::sync::watch::Sender<bool> {
    static G: OnceLock<tokio::sync::watch::Sender<bool>> = OnceLock::new();
    G.get_or_init(|| tokio::sync::watch::channel(false).0)
}

/// setState(2): the library has loaded.
pub fn set_ready() {
    gate().send_replace(true);
}

pub fn is_ready() -> bool {
    *gate().borrow()
}

/// Resolves once the library is ready.
pub async fn wait() {
    let mut rx = gate().subscribe();
    let _ = rx.wait_for(|r| *r).await;
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_waiter_wakes_when_the_library_is_ready() {
        let w = tokio::spawn(super::wait());
        tokio::task::yield_now().await;
        assert!(!w.is_finished() || super::is_ready());
        super::set_ready();
        w.await.unwrap();
        assert!(super::is_ready());
    }
}
