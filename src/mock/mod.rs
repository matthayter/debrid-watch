//! In-memory stand-ins for AllDebrid and aria2, injected into `AppState`
//! instead of the real clients when `MOCK=true`. Nothing leaves the machine.
//!
//! Every call made to a mock is logged at `info` with its arguments and what
//! the mock answered, under the `debrid_watch::mock` log target.
//!
//! Both mocks reject the credential `invalid` (as an AllDebrid API key or an
//! aria2 secret), so the error paths can be tried too.

pub mod alldebrid;
pub mod aria2;

/// The API key or aria2 secret that the mocks refuse.
pub const INVALID_CREDENTIAL: &str = "invalid";

/// Starting API key in mock mode, used when `ALLDEBRID_API_KEY` is unset.
pub const API_KEY: &str = "mock-api-key";

/// Starting aria2 URL in mock mode, used when `DEBRID_WATCH_ARIA2_URL` is unset.
pub const ARIA2_URL: &str = "http://mock-aria2.invalid:6800/jsonrpc";

/// Hides a credential in the log. A real key may be typed on the Settings
/// page while mocking, so it is never logged in full.
fn masked(secret: &str) -> String {
    match secret {
        API_KEY | INVALID_CREDENTIAL => secret.to_string(),
        _ => format!("<{} chars>", secret.chars().count()),
    }
}

/// A small, stable hash, so the mocks give the same made-up numbers each run.
fn stable_hash(s: &str) -> u64 {
    // FNV-1a.
    s.bytes()
        .fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
}
