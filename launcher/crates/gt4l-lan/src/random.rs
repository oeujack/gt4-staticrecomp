//! Unpredictable 64-bit values for lobby ids, nonces and session tokens.
//!
//! Built on the standard library's randomly keyed SipHash (`RandomState`), mixed with the clock and a counter. Not
//! cryptographic: tokens stop accidental cross-talk and casual spoofing between launchers on one LAN, nothing more
//! (see `docs/LAN-LOBBY.md`, Limits).

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A fresh non-zero random value.
pub fn random_u64() -> u64 {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let value = RandomState::new().hash_one((nanos, count, std::process::id()));
    if value == 0 {
        1
    } else {
        value
    }
}
