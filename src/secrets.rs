//! API keys: an in-memory wrapper that never prints the key, and the stores keys live
//! in. `config.json` only records whether a connection has a key; the key itself goes to
//! the OS key store (Windows Credential Manager, macOS Keychain, Secret Service on
//! Linux). When no key store works, the key is kept for this run only or read from an
//! environment variable; it is never written to a file by the app.

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use zeroize::Zeroize;

/// Service name of every key-store entry; the account is the connection id.
pub const KEYRING_SERVICE: &str = "ai-file-manager";

/// Prefix of the read-only environment variable fallback, see [`env_var_name`].
pub const ENV_KEY_PREFIX: &str = "AIFM_API_KEY_";

/// How long one OS key-store call may take before it counts as unavailable. A Linux
/// session without a running Secret Service can otherwise block on D-Bus.
const OS_STORE_TIMEOUT: Duration = Duration::from_secs(5);

/// A secret string. `Debug` and `Display` show at most the last four characters, and
/// the memory is zeroed when the value is dropped or replaced.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The secret itself, for the one place that needs it (a request header).
    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }

    /// `****`, or `…` and the last four characters when the key is long enough that
    /// they do not give much of it away.
    pub fn masked(&self) -> String {
        let chars: Vec<char> = self.0.chars().collect();
        if chars.len() >= 12 {
            let tail: String = chars[chars.len() - 4..].iter().collect();
            format!("…{}", tail)
        } else {
            "****".to_string()
        }
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self(value.to_string())
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretString({})", self.masked())
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.masked())
    }
}

/// Lets the password field edit the key in place. Edits that grow the string zero the
/// old allocation first, so no stale copy of the key is left behind.
impl egui::TextBuffer for SecretString {
    fn is_mutable(&self) -> bool {
        true
    }

    fn as_str(&self) -> &str {
        &self.0
    }

    fn insert_text(&mut self, text: &str, char_index: usize) -> usize {
        let byte_idx = self.byte_index_from_char_index(char_index);
        let mut next = String::with_capacity(self.0.len() + text.len());
        next.push_str(&self.0[..byte_idx]);
        next.push_str(text);
        next.push_str(&self.0[byte_idx..]);
        self.0.zeroize();
        self.0 = next;
        text.chars().count()
    }

    fn delete_char_range(&mut self, char_range: Range<usize>) {
        let start = self.byte_index_from_char_index(char_range.start);
        let end = self.byte_index_from_char_index(char_range.end);
        self.0.drain(start..end);
    }

    fn clear(&mut self) {
        self.0.zeroize();
    }

    fn replace_with(&mut self, text: &str) {
        self.0.zeroize();
        self.0 = text.to_string();
    }

    // `take` is left to the trait default (copy, then `clear`, which zeroes this
    // buffer). The trait fixes its return type to a plain `String`, so it cannot hand
    // out a zeroizing value; neither egui 0.29 nor this crate calls it.
}

/// Masks `key` and the usual secret forms in `text` (see
/// [`crate::ai_agent::redact_secrets`]) before it is shown or logged.
pub fn redact(text: &str, key: &SecretString) -> String {
    crate::ai_agent::redact_secrets(text, key.expose())
}

/// Why a key-store call did not work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyStoreError {
    /// There is no usable key store (no Secret Service, denied keychain). It never
    /// took the call, so nothing was written. Keys can only be kept for this run.
    Unavailable(String),
    /// The store did not answer in time (for example a locked keyring with an unlock
    /// prompt open). The call may still complete later, so a write may land after the
    /// app gave up on it.
    TimedOut(String),
    /// The store works but this call failed.
    Failed(String),
}

impl KeyStoreError {
    /// Whether a write may have reached the store anyway.
    pub fn may_have_written(&self) -> bool {
        matches!(self, Self::TimedOut(_))
    }
}

impl fmt::Display for KeyStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(why) => write!(f, "key store unavailable: {}", why),
            Self::TimedOut(why) => write!(f, "key store did not answer: {}", why),
            Self::Failed(why) => write!(f, "key store error: {}", why),
        }
    }
}

/// Where API keys are kept, by connection id.
pub trait KeyStore: Send + Sync {
    /// `Ok(None)` when there is no key for `id`.
    fn get(&self, id: &str) -> Result<Option<SecretString>, KeyStoreError>;
    fn set(&self, id: &str, key: &SecretString) -> Result<(), KeyStoreError>;
    /// Deleting a missing key is not an error.
    fn delete(&self, id: &str) -> Result<(), KeyStoreError>;
}

/// No key store: every call is `Unavailable`. The default for configs not loaded with
/// [`crate::config::AppConfig::load`], so tests never touch the real key store.
#[derive(Debug, Default)]
pub struct NoKeyStore;

impl KeyStore for NoKeyStore {
    fn get(&self, _id: &str) -> Result<Option<SecretString>, KeyStoreError> {
        Err(Self::error())
    }
    fn set(&self, _id: &str, _key: &SecretString) -> Result<(), KeyStoreError> {
        Err(Self::error())
    }
    fn delete(&self, _id: &str) -> Result<(), KeyStoreError> {
        Err(Self::error())
    }
}

impl NoKeyStore {
    fn error() -> KeyStoreError {
        KeyStoreError::Unavailable("no key store configured".to_string())
    }
}

/// An in-memory key store for tests. `fail` makes every call `Unavailable`,
/// `time_out` makes every call `TimedOut`, and `fail_deletes` makes only `delete` fail.
#[derive(Debug, Default)]
pub struct MemoryKeyStore {
    keys: Mutex<HashMap<String, String>>,
    fail: std::sync::atomic::AtomicBool,
    fail_deletes: std::sync::atomic::AtomicBool,
    time_out: std::sync::atomic::AtomicBool,
}

impl MemoryKeyStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn failing() -> Self {
        let store = Self::default();
        store.set_failing(true);
        store
    }

    pub fn set_failing(&self, fail: bool) {
        self.fail.store(fail, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn set_timing_out(&self, time_out: bool) {
        self.time_out
            .store(time_out, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn set_failing_deletes(&self, fail: bool) {
        self.fail_deletes
            .store(fail, std::sync::atomic::Ordering::SeqCst);
    }

    /// The stored key, read directly (bypasses `fail`).
    pub fn peek(&self, id: &str) -> Option<String> {
        self.keys.lock().ok()?.get(id).cloned()
    }

    fn check(&self) -> Result<(), KeyStoreError> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            Err(KeyStoreError::Unavailable("test store set to fail".into()))
        } else if self.time_out.load(std::sync::atomic::Ordering::SeqCst) {
            Err(KeyStoreError::TimedOut("test store set to time out".into()))
        } else {
            Ok(())
        }
    }
}

impl KeyStore for MemoryKeyStore {
    fn get(&self, id: &str) -> Result<Option<SecretString>, KeyStoreError> {
        self.check()?;
        Ok(self.peek(id).map(SecretString::from))
    }
    fn set(&self, id: &str, key: &SecretString) -> Result<(), KeyStoreError> {
        self.check()?;
        let mut keys = self
            .keys
            .lock()
            .map_err(|e| KeyStoreError::Failed(e.to_string()))?;
        keys.insert(id.to_string(), key.expose().to_string());
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<(), KeyStoreError> {
        self.check()?;
        if self.fail_deletes.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(KeyStoreError::Failed(
                "test store set to fail deletes".into(),
            ));
        }
        let mut keys = self
            .keys
            .lock()
            .map_err(|e| KeyStoreError::Failed(e.to_string()))?;
        keys.remove(id);
        Ok(())
    }
}

/// The OS key store through the `keyring` crate. Each call runs on a helper thread and
/// gives up after a few seconds, so a missing or stuck Secret Service cannot freeze the
/// UI. After the first `Unavailable` result the store is not asked again this run.
#[derive(Debug, Default)]
pub struct OsKeyStore {
    guard: CallGuard,
}

impl OsKeyStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn call<T: Send + 'static>(
        &self,
        id: &str,
        op: impl FnOnce(&keyring::Entry) -> keyring::Result<T> + Send + 'static,
    ) -> Result<T, KeyStoreError> {
        let id = id.to_string();
        self.guard.run(move || {
            keyring::Entry::new(KEYRING_SERVICE, &id)
                .and_then(|e| op(&e))
                .map_err(classify_keyring_error)
        })
    }
}

/// Runs key-store calls on a helper thread with a time limit, and remembers the first
/// `Unavailable` or `TimedOut` answer so later calls fail at once, with the same kind,
/// instead of waiting again.
#[derive(Debug)]
struct CallGuard {
    timeout: Duration,
    unavailable: Mutex<Option<KeyStoreError>>,
}

impl Default for CallGuard {
    fn default() -> Self {
        Self::with_timeout(OS_STORE_TIMEOUT)
    }
}

impl CallGuard {
    fn with_timeout(timeout: Duration) -> Self {
        Self {
            timeout,
            unavailable: Mutex::new(None),
        }
    }

    fn run<T: Send + 'static>(
        &self,
        op: impl FnOnce() -> Result<T, KeyStoreError> + Send + 'static,
    ) -> Result<T, KeyStoreError> {
        if let Some(err) = self.unavailable.lock().ok().and_then(|g| g.clone()) {
            return Err(err);
        }
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("keyring".into())
            .spawn(move || {
                let _ = tx.send(op());
            });
        if let Err(e) = spawned {
            return Err(KeyStoreError::Failed(e.to_string()));
        }
        let result = match rx.recv_timeout(self.timeout) {
            Ok(result) => result,
            Err(_) => Err(KeyStoreError::TimedOut(format!(
                "no answer within {} ms",
                self.timeout.as_millis()
            ))),
        };
        if let Err(err @ (KeyStoreError::Unavailable(_) | KeyStoreError::TimedOut(_))) = &result {
            if let Ok(mut g) = self.unavailable.lock() {
                *g = Some(err.clone());
            }
        }
        result
    }
}

fn classify_keyring_error(e: keyring::Error) -> KeyStoreError {
    use keyring::Error as E;
    match e {
        E::NoStorageAccess(_) | E::NoDefaultStore | E::PlatformFailure(_) => {
            KeyStoreError::Unavailable(e.to_string())
        }
        other => KeyStoreError::Failed(other.to_string()),
    }
}

impl KeyStore for OsKeyStore {
    fn get(&self, id: &str) -> Result<Option<SecretString>, KeyStoreError> {
        self.call(id, |e| match e.get_password() {
            Ok(p) => Ok(Some(SecretString::from(p))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(err),
        })
    }

    fn set(&self, id: &str, key: &SecretString) -> Result<(), KeyStoreError> {
        let key = key.clone();
        self.call(id, move |e| e.set_password(key.expose()))
    }

    fn delete(&self, id: &str) -> Result<(), KeyStoreError> {
        self.call(id, |e| match e.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(err),
        })
    }
}

/// Shared handle to the key store a config uses. Cloning shares the store.
#[derive(Clone)]
pub struct KeyStoreHandle(pub Arc<dyn KeyStore>);

impl KeyStoreHandle {
    pub fn new(store: impl KeyStore + 'static) -> Self {
        Self(Arc::new(store))
    }
}

impl Default for KeyStoreHandle {
    fn default() -> Self {
        Self::new(NoKeyStore)
    }
}

impl fmt::Debug for KeyStoreHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyStoreHandle")
    }
}

impl std::ops::Deref for KeyStoreHandle {
    type Target = dyn KeyStore;
    fn deref(&self) -> &Self::Target {
        &*self.0
    }
}

/// `AIFM_API_KEY_<ID>`: the connection id in upper case, with every character other
/// than ASCII letters and digits turned into `_`.
pub fn env_var_name(connection_id: &str) -> String {
    let id: String = connection_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("{}{}", ENV_KEY_PREFIX, id)
}

/// The key from the environment variable for `connection_id`, if it is set and not
/// empty. The app only reads this variable.
pub fn env_key(connection_id: &str) -> Option<(String, SecretString)> {
    let name = env_var_name(connection_id);
    let value = std::env::var(&name).ok()?;
    let key = SecretString::from(value);
    if key.is_empty() {
        None
    } else {
        Some((name, key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::TextBuffer;

    #[test]
    fn secret_string_never_prints_the_key() {
        let short = SecretString::from("sk-short");
        assert_eq!(format!("{:?}", short), "SecretString(****)");
        assert_eq!(short.to_string(), "****");
        let long = SecretString::from("sk-proj-0123456789abcd");
        assert_eq!(long.to_string(), "…abcd");
        assert!(!format!("{:?}", long).contains("0123"));
        assert_eq!(long.expose(), "sk-proj-0123456789abcd");
    }

    #[test]
    fn secret_string_edits_like_a_string() {
        let mut s = SecretString::default();
        s.insert_text("bcé", 0);
        s.insert_text("a", 0);
        s.insert_text("!", 4);
        assert_eq!(s.expose(), "abcé!");
        s.delete_char_range(1..3);
        assert_eq!(s.expose(), "aé!");
        s.replace_with("new");
        assert_eq!(s.expose(), "new");
        TextBuffer::clear(&mut s);
        assert!(s.is_empty());
    }

    #[test]
    fn env_var_name_is_upper_snake_case() {
        assert_eq!(env_var_name("legacy"), "AIFM_API_KEY_LEGACY");
        assert_eq!(env_var_name("conn-1a.b"), "AIFM_API_KEY_CONN_1A_B");
    }

    #[test]
    fn redact_masks_the_key_and_query_parameters() {
        let key = SecretString::from("K-123456789");
        let out = redact(
            "GET /v1?key=Q-1 failed: Authorization: Bearer K-123456789",
            &key,
        );
        assert!(
            !out.contains("Q-1") && !out.contains("K-123456789"),
            "{}",
            out
        );
    }

    /// A store that answers like a locked Secret Service: slowly, or with a given error.
    struct FakeSlowStore {
        guard: CallGuard,
        delay: Duration,
        answer: Result<(), KeyStoreError>,
        calls: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl FakeSlowStore {
        fn new(delay: Duration, answer: Result<(), KeyStoreError>) -> Self {
            Self::with_timeout(Duration::from_millis(100), delay, answer)
        }

        /// For tests that are not about the timeout: on a busy machine the call's
        /// thread may not even start within a short one.
        fn patient(delay: Duration, answer: Result<(), KeyStoreError>) -> Self {
            Self::with_timeout(Duration::from_secs(30), delay, answer)
        }

        fn with_timeout(
            timeout: Duration,
            delay: Duration,
            answer: Result<(), KeyStoreError>,
        ) -> Self {
            Self {
                guard: CallGuard::with_timeout(timeout),
                delay,
                answer,
                calls: Arc::default(),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn answer(&self) -> Result<(), KeyStoreError> {
            let (delay, answer, calls) = (self.delay, self.answer.clone(), self.calls.clone());
            self.guard.run(move || {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::sleep(delay);
                answer
            })
        }
    }

    impl KeyStore for FakeSlowStore {
        fn get(&self, _: &str) -> Result<Option<SecretString>, KeyStoreError> {
            self.answer().map(|_| None)
        }
        fn set(&self, _: &str, _: &SecretString) -> Result<(), KeyStoreError> {
            self.answer()
        }
        fn delete(&self, _: &str) -> Result<(), KeyStoreError> {
            self.answer()
        }
    }

    #[test]
    fn a_store_that_times_out_is_not_asked_again() {
        let store = FakeSlowStore::new(Duration::from_secs(3), Ok(()));
        let started = std::time::Instant::now();
        assert!(matches!(store.get("a"), Err(KeyStoreError::TimedOut(_))));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "waited for the slow call"
        );

        let started = std::time::Instant::now();
        assert!(matches!(
            store.set("a", &SecretString::from("k")),
            Err(KeyStoreError::TimedOut(_))
        ));
        assert!(matches!(store.delete("a"), Err(KeyStoreError::TimedOut(_))));
        // Not waiting for the store again is what counts. These two calls share
        // one clock. Another wait of the 100 ms timeout on each would pass 200 ms,
        // so the bound sits under that and still above one timeout, with a little
        // room for a busy machine.
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "waited again"
        );
        // The first call is counted when its thread is scheduled. With many tests
        // running, that can be after this 100 ms timeout, so wait for that one
        // count instead of reading it too early.
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while store.calls() == 0 && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(store.calls(), 1, "the store was asked again");
    }

    #[test]
    fn only_unavailable_answers_are_remembered() {
        let unavailable = FakeSlowStore::patient(
            Duration::ZERO,
            Err(KeyStoreError::Unavailable("locked".into())),
        );
        assert!(matches!(
            unavailable.get("a"),
            Err(KeyStoreError::Unavailable(_))
        ));
        assert!(matches!(
            unavailable.get("a"),
            Err(KeyStoreError::Unavailable(_))
        ));
        assert_eq!(unavailable.calls(), 1);

        let failed = FakeSlowStore::patient(Duration::ZERO, Err(KeyStoreError::Failed("x".into())));
        assert!(failed.get("a").is_err());
        assert!(failed.get("a").is_err());
        assert_eq!(
            failed.calls(),
            2,
            "a plain failure must not disable the store"
        );

        let fine = FakeSlowStore::patient(Duration::from_millis(10), Ok(()));
        assert_eq!(fine.get("a"), Ok(None));
        assert_eq!(fine.get("a"), Ok(None));
        assert_eq!(fine.calls(), 2);
    }

    /// Manual check from the plan: with no Secret Service the OS store must answer
    /// (with an error) instead of hanging. Run with `--ignored` on such a machine.
    #[test]
    #[ignore]
    fn os_key_store_answers_quickly_without_a_secret_service() {
        let store = OsKeyStore::new();
        let started = std::time::Instant::now();
        let result = store.get("aifm-manual-check");
        let elapsed = started.elapsed();
        eprintln!("result {:?} after {:?}", result, elapsed);
        assert!(elapsed < OS_STORE_TIMEOUT + Duration::from_secs(1));
        let started = std::time::Instant::now();
        let _ = store.set("aifm-manual-check", &SecretString::from("x"));
        assert!(started.elapsed() < OS_STORE_TIMEOUT + Duration::from_secs(1));
        let _ = store.delete("aifm-manual-check");
    }

    /// Manual check on a machine with a working key store (Windows Credential Manager,
    /// macOS Keychain, an unlocked Secret Service): set, read back and delete one entry.
    #[test]
    #[ignore]
    fn os_key_store_round_trip() {
        let store = OsKeyStore::new();
        let id = "aifm-manual-round-trip";
        let key = SecretString::from("sk-manual-check-0123456789");
        store.set(id, &key).expect("set");
        assert_eq!(store.get(id).expect("get"), Some(key));
        store.delete(id).expect("delete");
        assert_eq!(store.get(id).expect("get after delete"), None);
        store
            .delete(id)
            .expect("deleting a missing key is not an error");
    }
}
