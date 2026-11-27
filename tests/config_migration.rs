//! Version 0 AI settings (one provider and a plaintext key in config.json) moving to
//! connections, routes and the key store.

use ai_file_manager::config::{
    openai_compatible_base_url, AiRoutes, AppConfig, ConnectionPreset, FeatureRoute, KeyStatus,
    LargeAiProviderType, LegacyKeyChoice, AI_CONFIG_VERSION, LEGACY_CONNECTION_ID,
};
use ai_file_manager::secrets::{KeyStore, KeyStoreHandle, MemoryKeyStore, NoKeyStore};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::{tempdir, TempDir};

const KEY: &str = "sk-legacy-0123456789abcdef";

/// A config.json as the previous release wrote it.
fn write_v0(dir: &TempDir, provider: &str, endpoint: &str, model: &str, key: &str) -> PathBuf {
    let path = dir.path().join("config.json");
    let json = serde_json::json!({
        "language": "English",
        "ai": {
            "local_ai_enabled": true,
            "large_ai_enabled": true,
            "large_ai_provider": provider,
            "endpoint_url": endpoint,
            "api_key": key,
            "model_name": model,
            "require_script_review": true,
            "block_outside_workspace": true,
            "temperature": 0.2
        }
    });
    fs::write(&path, serde_json::to_string_pretty(&json).unwrap()).unwrap();
    path
}

fn load(path: &Path, store: &Arc<MemoryKeyStore>) -> AppConfig {
    AppConfig::load_with_key_store(path, KeyStoreHandle(store.clone()))
}

#[test]
fn legacy_provider_configs_migrate_per_table() {
    use ConnectionPreset as P;
    use LargeAiProviderType as L;
    // (provider, endpoint, expected preset, expected base_url, provider seen by the
    // existing call code, endpoint seen by it)
    let cases = [
        (
            "LocalOllama",
            "http://localhost:11434",
            P::Ollama,
            "http://localhost:11434/v1",
            L::LocalOllama,
            "http://localhost:11434",
        ),
        (
            "LocalOllama",
            "http://gpu:11434/v1/",
            P::Ollama,
            "http://gpu:11434/v1",
            L::LocalOllama,
            "http://gpu:11434",
        ),
        (
            "LocalOpenAiCompatible",
            "http://127.0.0.1:1234/v1/chat/completions",
            P::Custom,
            "http://127.0.0.1:1234/v1",
            L::LocalOpenAiCompatible,
            "http://127.0.0.1:1234/v1",
        ),
        (
            "LocalOpenAiCompatible",
            "http://127.0.0.1:8080",
            P::Custom,
            "http://127.0.0.1:8080/v1",
            L::LocalOpenAiCompatible,
            "http://127.0.0.1:8080/v1",
        ),
        (
            "OpenAiApi",
            "https://api.openai.com/v1",
            P::OpenAi,
            "https://api.openai.com/v1",
            L::OpenAiApi,
            "https://api.openai.com/v1",
        ),
        // Requests went to the old default endpoint; it is kept, not switched to a
        // cloud server.
        (
            "OpenAiApi",
            "http://localhost:11434",
            P::OpenAi,
            "http://localhost:11434/v1",
            L::OpenAiApi,
            "http://localhost:11434/v1",
        ),
        (
            "AnthropicApi",
            "http://localhost:11434",
            P::Anthropic,
            "https://api.anthropic.com/v1/",
            L::AnthropicApi,
            "https://api.anthropic.com/v1/",
        ),
        (
            "GeminiApi",
            "http://localhost:11434",
            P::Gemini,
            "https://generativelanguage.googleapis.com/v1beta/openai/",
            L::GeminiApi,
            "https://generativelanguage.googleapis.com/v1beta/openai/",
        ),
    ];
    for (provider, endpoint, preset, base, view_provider, view_endpoint) in cases {
        let dir = tempdir().unwrap();
        let path = write_v0(&dir, provider, endpoint, "m-1", "");
        let store = Arc::new(MemoryKeyStore::new());
        let cfg = load(&path, &store);
        let ai = &cfg.ai;
        assert_eq!(ai.config_version, AI_CONFIG_VERSION, "{}", provider);
        assert_eq!(ai.connections.len(), 1, "{} {}", provider, endpoint);
        let c = &ai.connections[0];
        assert_eq!(c.id, LEGACY_CONNECTION_ID);
        assert_eq!(
            (c.preset, c.base_url.as_str()),
            (preset, base),
            "{}",
            endpoint
        );
        assert_eq!(c.model, "m-1");
        assert!(!c.has_api_key);
        // No consent is carried over: an external server is asked on the first
        // request, a server on this computer is never asked.
        assert!(c.consent.is_empty(), "{}", provider);
        assert_eq!(
            c.has_consent(ai_file_manager::ai_connection::AiFeature::Script),
            !c.is_external(),
            "{} {}",
            provider,
            endpoint
        );
        assert_eq!(c.caps, preset.default_caps(), "{}", provider);
        assert_eq!(c.thinking_off, preset.default_thinking_off());
        assert_eq!(
            ai.routes.script,
            FeatureRoute::External(LEGACY_CONNECTION_ID.into())
        );
        assert_eq!(ai.routes.classify_setting(), &FeatureRoute::Local);
        assert_eq!(ai.large_ai_provider, view_provider, "{}", endpoint);
        assert_eq!(ai.endpoint_url, view_endpoint, "{}", endpoint);
        assert_eq!(ai.model_name, "m-1");
        assert_eq!(cfg.language, ai_file_manager::config::Language::English);

        // Written back in the new format, plus the old provider fields (never the key)
        // for one version, so the previous release still finds its settings.
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("\"api_key\""), "{}", text);
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        let old_ai = &json["ai"];
        assert_eq!(
            old_ai["large_ai_provider"],
            serde_json::to_value(&ai.large_ai_provider).unwrap()
        );
        assert_eq!(old_ai["endpoint_url"], ai.endpoint_url.as_str());
        assert_eq!(old_ai["model_name"], "m-1");
    }

    // The rule template needs no connection; the script feature is off.
    let dir = tempdir().unwrap();
    let path = write_v0(
        &dir,
        "BuiltInSmartSynthesizer",
        "http://localhost:11434",
        "m",
        "",
    );
    let cfg = load(&path, &Arc::new(MemoryKeyStore::new()));
    assert!(cfg.ai.connections.is_empty());
    assert_eq!(cfg.ai.routes.script, FeatureRoute::Off);
    assert_eq!(
        cfg.ai.large_ai_provider,
        LargeAiProviderType::BuiltInSmartSynthesizer
    );
    assert_eq!(cfg.ai.config_version, AI_CONFIG_VERSION);
}

#[test]
fn broken_config_gives_current_defaults_and_keeps_a_backup() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    fs::write(&path, b"{ \"ai\": { \"large_ai_provider\": ").unwrap();
    let cfg = load(&path, &Arc::new(MemoryKeyStore::new()));
    assert_eq!(cfg.ai.config_version, AI_CONFIG_VERSION);
    assert!(cfg.ai.connections.is_empty());
    assert_eq!(cfg.ai.routes.script, FeatureRoute::Off);
    assert!(dir.path().join("config.json.bak").exists());
    assert!(!dir.path().join("config.json.v0.bak").exists());
}

#[test]
fn migration_is_idempotent() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "LocalOllama", "http://localhost:11434", "q", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    let first = load(&path, &store);
    let after_first = fs::read(&path).unwrap();
    let second = load(&path, &store);
    assert_eq!(first.ai.connections, second.ai.connections);
    assert_eq!(first.ai.routes, second.ai.routes);
    assert_eq!(
        fs::read(&path).unwrap(),
        after_first,
        "second run rewrote the file"
    );
    assert_eq!(second.ai.script_key().expose(), KEY);

    let mut ai = second.ai.clone();
    assert!(
        !ai.migrate_legacy(),
        "a migrated config must not migrate again"
    );
    assert_eq!(ai.connections, second.ai.connections);

    // An interrupted run left connections but no version: nothing is added.
    let mut partial = second.ai.clone();
    partial.config_version = 0;
    assert!(partial.migrate_legacy());
    assert_eq!(partial.connections, second.ai.connections);
    assert_eq!(partial.routes, second.ai.routes);
}

#[test]
fn legacy_key_moves_to_the_key_store_and_leaves_the_file() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "gpt", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    let cfg = load(&path, &store);

    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
    assert_eq!(*cfg.ai.script_key_status(), KeyStatus::Stored);
    assert_eq!(
        cfg.ai.script_key().expose(),
        KEY,
        "the call code reads the key"
    );
    assert!(cfg.ai.connections[0].has_api_key);
    assert!(!cfg.ai.needs_legacy_key_decision());
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains(KEY), "key still in config.json: {}", text);
    assert!(text.contains("\"has_api_key\": true"));

    // The pre-migration copy keeps the old settings but not the key.
    let backup = fs::read_to_string(dir.path().join("config.json.v0.bak")).unwrap();
    assert!(backup.contains("OpenAiApi"));
    assert!(!backup.contains(KEY), "{}", backup);

    // Next run: the key comes from the store; Debug output never shows it.
    let again = load(&path, &store);
    assert_eq!(again.ai.script_key().expose(), KEY);
    assert!(!format!("{:?}", again).contains(KEY));
}

#[test]
fn failing_key_store_asks_and_honours_both_choices() {
    for choice in [LegacyKeyChoice::ThisRunOnly, LegacyKeyChoice::Later] {
        let dir = tempdir().unwrap();
        let path = write_v0(&dir, "GeminiApi", "", "gemini-x", KEY);
        let store = Arc::new(MemoryKeyStore::failing());
        let mut cfg = load(&path, &store);

        assert!(
            cfg.ai.needs_legacy_key_decision(),
            "{:?}",
            cfg.ai.script_key_status()
        );
        assert!(cfg
            .ai
            .key_notice(ai_file_manager::config::Language::English)
            .is_some());
        assert_eq!(cfg.ai.script_key().expose(), KEY, "usable while undecided");
        assert!(
            fs::read_to_string(&path).unwrap().contains(KEY),
            "the key must not be lost before the user decides"
        );
        assert!(!fs::read_to_string(dir.path().join("config.json.v0.bak"))
            .unwrap()
            .contains(KEY));

        cfg.ai.resolve_legacy_key(choice);
        cfg.save_with_key_store(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        match choice {
            LegacyKeyChoice::ThisRunOnly => {
                assert!(!text.contains(KEY), "{}", text);
                assert!(matches!(
                    cfg.ai.script_key_status(),
                    KeyStatus::SessionOnly(_)
                ));
                assert_eq!(cfg.ai.script_key().expose(), KEY, "still used this run");
            }
            LegacyKeyChoice::Later => {
                assert!(text.contains(KEY));
                assert_eq!(*cfg.ai.script_key_status(), KeyStatus::LegacyInFile);
                assert!(cfg
                    .ai
                    .key_notice(ai_file_manager::config::Language::Korean)
                    .is_some());
                // Once the key store works, the next run moves the key.
                store.set_failing(false);
                let next = load(&path, &store);
                assert_eq!(*next.ai.script_key_status(), KeyStatus::Stored);
                assert!(!fs::read_to_string(&path).unwrap().contains(KEY));
            }
        }
    }
}

#[test]
fn typed_keys_go_to_the_key_store_never_to_the_file() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "LocalOpenAiCompatible", "http://h:1/v1", "m", "");
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);

    *cfg.ai.script_key_mut() = "sk-typed-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(
        store.peek(LEGACY_CONNECTION_ID).as_deref(),
        Some("sk-typed-0123456789")
    );
    assert!(!fs::read_to_string(&path).unwrap().contains("sk-typed"));
    assert!(cfg.ai.connections[0].has_api_key);

    // Store down: the key is kept for this run only and still not written.
    store.set_failing(true);
    *cfg.ai.script_key_mut() = "sk-second-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    assert!(matches!(
        cfg.ai.script_key_status(),
        KeyStatus::SessionOnly(_)
    ));
    assert!(!fs::read_to_string(&path).unwrap().contains("sk-second"));
    assert!(!cfg.ai.connections[0].has_api_key);

    // Clearing the key deletes the entry.
    store.set_failing(false);
    *cfg.ai.script_key_mut() = "".into();
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);
    assert!(!cfg.ai.connections[0].has_api_key);
}

#[test]
fn environment_variable_is_read_but_never_written() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut cfg = AppConfig::default();
    let id = cfg.ai.add_connection(ConnectionPreset::OpenAi);
    cfg.ai.routes.script = FeatureRoute::External(id);
    cfg.save_to(&path).unwrap();
    let id = AppConfig::load_from(&path).ai.connections[0].id.clone();
    let var = ai_file_manager::secrets::env_var_name(&id);
    std::env::set_var(&var, "sk-from-env-0123456789");

    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);
    assert_eq!(*cfg.ai.script_key_status(), KeyStatus::FromEnv(var.clone()));
    assert_eq!(cfg.ai.script_key().expose(), "sk-from-env-0123456789");
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(&id), None, "env key copied into the key store");
    assert!(!fs::read_to_string(&path).unwrap().contains("sk-from-env"));
    std::env::remove_var(&var);

    // The key store wins over the environment.
    store.set(&id, &"sk-stored-0123456789".into()).unwrap();
    std::env::set_var(&var, "sk-from-env-0123456789");
    let cfg = load(&path, &store);
    assert_eq!(cfg.ai.script_key().expose(), "sk-stored-0123456789");
    std::env::remove_var(&var);
}

#[test]
fn removing_a_connection_deletes_its_key() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "g", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);
    assert!(store.peek(LEGACY_CONNECTION_ID).is_some());
    cfg.ai
        .remove_connection(LEGACY_CONNECTION_ID, &*store)
        .unwrap();
    assert!(store.peek(LEGACY_CONNECTION_ID).is_none());
    assert!(cfg.ai.connections.is_empty());
    assert_eq!(cfg.ai.routes.script, FeatureRoute::Off);
}

#[test]
fn openai_compatible_base_url_keeps_the_request_url() {
    let cases = [
        ("http://h/v1/chat/completions", "http://h/v1"),
        ("http://h:1234", "http://h:1234/v1"),
        ("http://h/v1/", "http://h/v1"),
        // `/v1` cannot be added without changing where requests go.
        (
            "http://h/openai/chat/completions",
            "http://h/openai/chat/completions",
        ),
    ];
    for (endpoint, base) in cases {
        assert_eq!(openai_compatible_base_url(endpoint), base, "{}", endpoint);
    }
}

#[test]
fn new_config_has_all_routes_off() {
    let all_off = AiRoutes::default();
    assert_eq!(all_off.classify_setting(), &FeatureRoute::Off);
    assert_eq!(AppConfig::default().ai.routes, all_off);

    // Still off after the first save and the next load.
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);
    assert_eq!(cfg.ai.routes, all_off);
    cfg.save_with_key_store(&path).unwrap();
    let again = load(&path, &store);
    assert_eq!(again.ai.routes, all_off);
    assert!(again.ai.connections.is_empty());
    assert_eq!(again.ai.config_version, AI_CONFIG_VERSION);
}

#[test]
fn legacy_local_ai_flag_decides_only_the_classify_route() {
    // (local_ai_enabled in the file, expected classify route)
    let cases = [
        (Some(true), FeatureRoute::Local),
        (Some(false), FeatureRoute::Off),
        // Missing: the old default was on.
        (None, FeatureRoute::Local),
    ];
    for (flag, classify) in cases {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let mut ai = serde_json::json!({
            "large_ai_provider": "BuiltInSmartSynthesizer",
            "model_name": "m"
        });
        if let Some(flag) = flag {
            ai["local_ai_enabled"] = serde_json::json!(flag);
        }
        let json = serde_json::json!({ "ai": ai });
        fs::write(&path, json.to_string()).unwrap();

        let cfg = load(&path, &Arc::new(MemoryKeyStore::new()));
        let mut expected = AiRoutes::default();
        expected.set_classify(classify.clone());
        assert_eq!(cfg.ai.routes, expected, "local_ai_enabled = {:?}", flag);
        // Without a usable local model, classify quietly falls back to off.
        assert_eq!(cfg.ai.routes.effective_classify(false), FeatureRoute::Off);
        assert_eq!(cfg.ai.routes.effective_classify(true), classify);
    }
}

#[test]
fn replaced_key_that_could_not_be_deleted_is_never_loaded_again() {
    let dir = tempdir().unwrap();
    let path = write_v0(
        &dir,
        "OpenAiApi",
        "https://api.openai.com/v1",
        "g",
        "sk-old-K1-0123456789",
    );
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);
    assert_eq!(
        store.peek(LEGACY_CONNECTION_ID).as_deref(),
        Some("sk-old-K1-0123456789")
    );

    // K2 is typed while the store is down: K2 is kept for this run, and K1 is still
    // in the store because deleting it failed too.
    store.set_failing(true);
    *cfg.ai.script_key_mut() = "sk-new-K2-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    assert!(matches!(
        cfg.ai.script_key_status(),
        KeyStatus::SessionOnly(_)
    ));
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("stale_key_in_store"));

    // Next run, deletes still fail: K1 is not loaded and the user is told.
    store.set_failing(false);
    store.set_failing_deletes(true);
    let next = load(&path, &store);
    assert_eq!(next.ai.script_key().expose(), "", "old key came back");
    assert!(matches!(
        next.ai.script_key_status(),
        KeyStatus::StaleKeyNotRemoved(_)
    ));
    assert!(next
        .ai
        .key_notice(ai_file_manager::config::Language::Korean)
        .is_some());

    // Once deleting works, K1 is removed first and the marker leaves the file.
    store.set_failing_deletes(false);
    let fixed = load(&path, &store);
    assert_eq!(fixed.ai.script_key().expose(), "");
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);
    assert!(!fs::read_to_string(&path)
        .unwrap()
        .contains("stale_key_in_store"));
    assert_eq!(*fixed.ai.script_key_status(), KeyStatus::NoKey);

    // Clearing a key whose delete fails is handled the same way.
    let mut cfg = fixed;
    *cfg.ai.script_key_mut() = "sk-third-K3-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    store.set_failing_deletes(true);
    *cfg.ai.script_key_mut() = "".into();
    cfg.save_with_key_store(&path).unwrap();
    assert!(matches!(
        cfg.ai.script_key_status(),
        KeyStatus::StaleKeyNotRemoved(_)
    ));
    let next = load(&path, &store);
    assert_eq!(next.ai.script_key().expose(), "", "cleared key came back");
}

#[test]
fn leftover_key_of_a_rule_template_config_is_parked_in_the_key_store() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "BuiltInSmartSynthesizer", "", "m", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);
    assert!(
        !cfg.ai.needs_legacy_key_decision(),
        "no dialog when the store works"
    );
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
    assert!(!fs::read_to_string(&path).unwrap().contains(KEY));
    assert!(cfg.ai.legacy_key_parked);

    // Its provider is unknown, so a new connection never takes it silently: the user
    // is asked, and only a yes moves it.
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    assert_ne!(id, LEGACY_CONNECTION_ID);
    assert_eq!(cfg.ai.parked_key_offer.as_deref(), Some(id.as_str()));
    assert_eq!(cfg.ai.key(&id).expose(), "", "attached without asking");
    cfg.ai.routes.script = FeatureRoute::External(id.clone());
    assert!(cfg.adopt_parked_key(&id));
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(
        store.peek(LEGACY_CONNECTION_ID),
        None,
        "parked entry deleted"
    );
    let next = load(&path, &store);
    assert_eq!(next.ai.connections[0].id, id);
    assert!(next.ai.connections[0].has_api_key);
    assert_eq!(next.ai.script_key().expose(), KEY);
    assert!(!next.ai.legacy_key_parked);

    // Only a failing store leads to the dialog.
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "BuiltInSmartSynthesizer", "", "m", KEY);
    let cfg = load(&path, &Arc::new(MemoryKeyStore::failing()));
    assert!(cfg.ai.needs_legacy_key_decision());
    assert!(fs::read_to_string(&path).unwrap().contains(KEY));
}

/// A config with a parked key, and a connection the user just agreed should use it.
fn adopted(store: &Arc<MemoryKeyStore>) -> (TempDir, PathBuf, AppConfig, String) {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "BuiltInSmartSynthesizer", "", "m", KEY);
    let mut cfg = load(&path, store);
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    cfg.ai.routes.script = FeatureRoute::External(id.clone());
    assert!(cfg.adopt_parked_key(&id));
    (dir, path, cfg, id)
}

#[test]
fn adopted_parked_key_is_deleted_only_after_key_and_config_are_saved() {
    // Accepted, then the app stops before any save: the parked key is still there,
    // and the next run still offers it.
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, cfg, _) = adopted(&store);
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
    drop(cfg);
    let mut next = load(&path, &store);
    assert!(next.ai.has_parked_key(), "parked key lost before any save");
    let id = next.ai.add_connection(ConnectionPreset::Custom);
    assert_eq!(next.ai.parked_key_offer.as_deref(), Some(id.as_str()));

    // The key store fails while the new connection's key is stored: the key is used
    // for this run only and the parked entry stays.
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, mut cfg, id) = adopted(&store);
    store.set_failing(true);
    cfg.save_with_key_store(&path).unwrap();
    assert!(matches!(cfg.ai.key_status(&id), KeyStatus::SessionOnly(_)));
    store.set_failing(false);
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("legacy_key_parked"));

    // config.json cannot be written: the parked entry stays.
    let store = Arc::new(MemoryKeyStore::new());
    let (dir, _path, mut cfg, id) = adopted(&store);
    let blocker = dir.path().join("not-a-dir");
    fs::write(&blocker, b"x").unwrap();
    assert!(cfg
        .save_with_key_store(&blocker.join("config.json"))
        .is_err());
    assert_eq!(store.peek(&id).as_deref(), Some(KEY));
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));

    // Both saved: now it goes, and the file no longer mentions it.
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, mut cfg, id) = adopted(&store);
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(&id).as_deref(), Some(KEY));
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("legacy_key_parked") && !text.contains("parked_key_adopted_by"));
}

#[test]
fn an_unfinished_adoption_is_finished_after_a_restart() {
    // The key store failed on the save, so only config.json was written. The next run
    // gives the parked key to the connection again and stores it on the next save.
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, mut cfg, id) = adopted(&store);
    store.set_failing(true);
    cfg.save_with_key_store(&path).unwrap();
    store.set_failing(false);
    let mut next = load(&path, &store);
    assert_eq!(next.ai.key(&id).expose(), KEY, "adopted key not given back");
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
    next.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(&id).as_deref(), Some(KEY));
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);

    // The app stopped after the save but before the parked entry was deleted: the
    // next start deletes it and rewrites config.json.
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, mut cfg, id) = adopted(&store);
    store.set(&id, &KEY.into()).unwrap();
    cfg.ai
        .connections
        .iter_mut()
        .for_each(|c| c.has_api_key = true);
    cfg.save_to(&path).unwrap();
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("parked_key_adopted_by"));
    let next = load(&path, &store);
    assert_eq!(next.ai.key(&id).expose(), KEY);
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);
    assert!(!next.ai.legacy_key_parked);
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("legacy_key_parked") && !text.contains("parked_key_adopted_by"));
}

#[test]
fn a_different_key_typed_after_adopting_keeps_the_parked_key() {
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, mut cfg, id) = adopted(&store);
    *cfg.ai.key_mut(&id) = "sk-other-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
    assert!(
        cfg.ai.has_parked_key(),
        "parked key should be offered again"
    );
}

#[test]
fn typing_a_new_key_settles_the_pending_plaintext_question() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "g", KEY);
    let store = Arc::new(MemoryKeyStore::failing());
    let mut cfg = load(&path, &store);
    assert!(cfg.ai.needs_legacy_key_decision());

    store.set_failing(false);
    *cfg.ai.script_key_mut() = "sk-replacement-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    assert!(!cfg.ai.needs_legacy_key_decision(), "dialog must close");
    assert_eq!(*cfg.ai.script_key_status(), KeyStatus::Stored);
    assert_eq!(
        cfg.ai.key_notice(ai_file_manager::config::Language::Korean),
        None,
        "no 'plaintext remains' text"
    );
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains(KEY) && !text.contains("sk-replacement"));
}

#[test]
fn first_key_without_any_key_store_leaves_no_stale_marker() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "g", "");
    let run = || AppConfig::load_with_key_store(&path, KeyStoreHandle(Arc::new(NoKeyStore)));
    for _ in 0..2 {
        let mut cfg = run();
        assert_eq!(
            cfg.ai.key_notice(ai_file_manager::config::Language::Korean),
            None,
            "warning at start"
        );
        assert_eq!(*cfg.ai.script_key_status(), KeyStatus::NoKey);
        *cfg.ai.script_key_mut() = "sk-session-0123456789".into();
        cfg.save_with_key_store(&path).unwrap();
        assert!(matches!(
            cfg.ai.script_key_status(),
            KeyStatus::SessionOnly(_)
        ));
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("stale_key_in_store"), "{}", text);
        assert!(!text.contains("sk-session"));
    }
    // Clearing a session-only key with no store is not a stale key either.
    let mut cfg = run();
    *cfg.ai.script_key_mut() = "sk-session-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    *cfg.ai.script_key_mut() = "".into();
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(*cfg.ai.script_key_status(), KeyStatus::NoKey);
    assert_eq!(
        run()
            .ai
            .key_notice(ai_file_manager::config::Language::English),
        None
    );
}

#[test]
fn key_written_late_after_a_timeout_is_deleted_on_the_next_run() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "g", "");
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);
    let id = cfg.ai.connections[0].id.clone();

    store.set_timing_out(true);
    *cfg.ai.script_key_mut() = "sk-typed-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    assert!(matches!(
        cfg.ai.script_key_status(),
        KeyStatus::SessionOnly(_)
    ));
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("stale_key_in_store"));

    // The timed-out call completes after the app gave up on it.
    store.set_timing_out(false);
    store.set(&id, &"sk-typed-0123456789".into()).unwrap();

    let next = load(&path, &store);
    assert_eq!(next.ai.script_key().expose(), "", "late key was loaded");
    assert_eq!(store.peek(&id), None);
    assert_eq!(
        next.ai
            .key_notice(ai_file_manager::config::Language::Korean),
        None
    );
    assert!(!fs::read_to_string(&path)
        .unwrap()
        .contains("stale_key_in_store"));
}

/// #8: moving the plaintext key times out, the user keeps it for this run only, and the
/// timed-out write lands later. The next start deletes it instead of loading it.
#[test]
fn legacy_key_written_late_after_a_timed_out_move_is_not_loaded() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "g", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    store.set_timing_out(true);
    let mut cfg = load(&path, &store);
    assert!(cfg.ai.needs_legacy_key_decision());
    assert_eq!(cfg.ai.script_key().expose(), KEY, "usable while undecided");

    cfg.ai.resolve_legacy_key(LegacyKeyChoice::ThisRunOnly);
    cfg.save_with_key_store(&path).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains(KEY), "{}", text);
    assert!(text.contains("stale_key_in_store"), "{}", text);

    // The timed-out call completes after the app gave up on it.
    store.set_timing_out(false);
    store.set(LEGACY_CONNECTION_ID, &KEY.into()).unwrap();

    let next = load(&path, &store);
    assert_eq!(next.ai.script_key().expose(), "", "late key was loaded");
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);
    assert!(!fs::read_to_string(&path)
        .unwrap()
        .contains("stale_key_in_store"));

    // A delete that keeps failing: the key is still not used, and the marker stays.
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "g", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    store.set_timing_out(true);
    let mut cfg = load(&path, &store);
    cfg.ai.resolve_legacy_key(LegacyKeyChoice::ThisRunOnly);
    cfg.save_with_key_store(&path).unwrap();
    store.set_timing_out(false);
    store.set(LEGACY_CONNECTION_ID, &KEY.into()).unwrap();
    store.set_failing_deletes(true);
    let next = load(&path, &store);
    assert_eq!(next.ai.script_key().expose(), "", "late key was loaded");
    assert!(matches!(
        next.ai.script_key_status(),
        KeyStatus::StaleKeyNotRemoved(_)
    ));
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("stale_key_in_store"));
}

/// #8, "later": the key stays in config.json, and once the key store answers the next
/// start moves it as before (the timed-out write does not leave a marker behind).
#[test]
fn legacy_key_left_for_later_after_a_timed_out_move_still_moves() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "g", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    store.set_timing_out(true);
    let mut cfg = load(&path, &store);
    cfg.ai.resolve_legacy_key(LegacyKeyChoice::Later);
    cfg.save_with_key_store(&path).unwrap();
    assert!(fs::read_to_string(&path).unwrap().contains(KEY));

    store.set_timing_out(false);
    let next = load(&path, &store);
    assert_eq!(*next.ai.script_key_status(), KeyStatus::Stored);
    assert_eq!(next.ai.script_key().expose(), KEY);
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains(KEY), "{}", text);
    assert!(!text.contains("stale_key_in_store"), "{}", text);
}

#[test]
fn previous_release_still_finds_its_provider_settings() {
    // (provider, endpoint as the previous release wrote it, endpoint written back).
    // Gemini and Anthropic calls never read the endpoint, in either release, so there
    // the migrated base URL is written back instead.
    let cases = [
        (
            "OpenAiApi",
            "https://api.openai.com/v1",
            "https://api.openai.com/v1",
        ),
        (
            "LocalOllama",
            "http://localhost:11434",
            "http://localhost:11434",
        ),
        (
            "LocalOpenAiCompatible",
            "http://127.0.0.1:1234/v1",
            "http://127.0.0.1:1234/v1",
        ),
        (
            "GeminiApi",
            "https://generativelanguage.googleapis.com",
            "https://generativelanguage.googleapis.com/v1beta/openai/",
        ),
        (
            "BuiltInSmartSynthesizer",
            "http://localhost:11434",
            "http://localhost:11434",
        ),
    ];
    for (provider, endpoint, written) in cases {
        let dir = tempdir().unwrap();
        let path = write_v0(&dir, provider, endpoint, "m-1", KEY);
        let store = Arc::new(MemoryKeyStore::new());
        let mut cfg = load(&path, &store);
        cfg.save_with_key_store(&path).unwrap();

        // What the previous release reads back.
        let json: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let ai = &json["ai"];
        assert_eq!(ai["large_ai_provider"], provider);
        assert_eq!(ai["endpoint_url"], written, "{}", provider);
        assert_eq!(ai["model_name"], "m-1");
        assert_eq!(ai["local_ai_enabled"], true);
        assert!(ai.get("api_key").is_none(), "plaintext key written back");

        // And this release reads it again without change.
        let again = load(&path, &store);
        assert_eq!(again.ai.connections, cfg.ai.connections);
        assert_eq!(again.ai.routes, cfg.ai.routes);
    }
}

fn load_in(path: &Path, store: &Arc<MemoryKeyStore>, data: &Path) -> AppConfig {
    AppConfig::load_with(
        path,
        KeyStoreHandle(store.clone()),
        Some(data.to_path_buf()),
    )
}

#[test]
fn a_replaced_key_stays_gone_after_an_older_version_rewrites_the_config() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "gpt-x", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load_in(&path, &store, &data);
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));

    // K2 replaces K1 while the store is down: K1 cannot be deleted.
    store.set_failing(true);
    *cfg.ai.script_key_mut() = "sk-new-K2-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    let pending = cfg.pending_deletes_path().unwrap();
    assert!(fs::read_to_string(&pending)
        .unwrap()
        .contains(LEGACY_CONNECTION_ID));

    // The previous release saves: no version, no connections, no stale marker.
    write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "gpt-x", "");
    store.set_failing(false);
    let next = load_in(&path, &store, &data);
    assert_eq!(next.ai.script_key().expose(), "", "K1 came back");
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None, "K1 still stored");
    assert!(!pending.exists(), "list kept after the delete worked");
}

#[test]
fn a_removed_connection_whose_key_could_not_be_deleted_is_cleaned_up_later() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "gpt-x", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load_in(&path, &store, &data);

    store.set_failing_deletes(true);
    assert!(cfg.remove_connection(LEGACY_CONNECTION_ID).is_err());
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));

    store.set_failing_deletes(false);
    load_in(&path, &store, &data);
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);
    assert!(!cfg.pending_deletes_path().unwrap().exists());
}

#[test]
fn consent_is_bound_to_scheme_host_and_port_and_asked_again_when_they_change() {
    use ai_file_manager::ai_connection::AiFeature;
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = AppConfig::default();
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    cfg.ai.connection_mut(&id).unwrap().base_url = "https://llm.example.com/v1".into();
    assert!(!cfg
        .ai
        .connection(&id)
        .unwrap()
        .has_consent(AiFeature::Script));
    assert!(
        !cfg.ai
            .grant_consent(&id, AiFeature::Script, "https://other.example.com:443"),
        "an answer for another address is not recorded"
    );
    assert!(cfg
        .ai
        .grant_consent(&id, AiFeature::Script, "https://llm.example.com:443"));
    let c = cfg.ai.connection(&id).unwrap();
    assert!(c.has_consent(AiFeature::Script));
    assert!(!c.has_consent(AiFeature::Vision), "per feature");

    // Saved and loaded with its origin.
    cfg.save_to(&path).unwrap();
    let mut cfg = load(&path, &store);
    assert!(cfg
        .ai
        .connection(&id)
        .unwrap()
        .has_consent(AiFeature::Script));

    // Another scheme, host or port: asked again. Another path, the default port
    // written out or another case keeps it.
    let c = cfg.ai.connection_mut(&id).unwrap();
    for other in [
        "http://llm.example.com/v1",
        "https://llm.example.com:8443/v1",
        "https://llm.example.org/v1",
    ] {
        c.base_url = other.into();
        assert!(!c.has_consent(AiFeature::Script), "{}", other);
    }
    for same in [
        "https://LLM.example.com:443/api",
        "https://llm.example.com",
        "https://user@llm.example.com/v1/",
    ] {
        c.base_url = same.into();
        assert!(c.has_consent(AiFeature::Script), "{}", same);
    }
    c.base_url = "https://evil.example.net/v1".into();
    assert!(!c.has_consent(AiFeature::Script));
    c.base_url = "http://localhost:8080/v1".into();
    assert!(c.has_consent(AiFeature::Script), "this PC needs none");
    c.base_url = "http://evil.com\\@localhost:8080/v1".into();
    assert!(!c.has_consent(AiFeature::Script), "parsed as ureq does");
}

#[test]
fn a_migrated_connection_asks_once_when_it_is_or_becomes_external() {
    use ai_file_manager::ai_connection::AiFeature;
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "LocalOllama", "http://localhost:11434", "m", "");
    let mut cfg = load(&path, &Arc::new(MemoryKeyStore::new()));
    let c = cfg.ai.connection_mut(LEGACY_CONNECTION_ID).unwrap();
    assert!(c.has_consent(AiFeature::Script), "local: not asked");
    c.base_url = "https://ollama.example.com/v1".into();
    assert!(!c.has_consent(AiFeature::Script), "now external: asked");

    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "g", "");
    let cfg = load(&path, &Arc::new(MemoryKeyStore::new()));
    assert!(!cfg
        .ai
        .connection(LEGACY_CONNECTION_ID)
        .unwrap()
        .has_consent(AiFeature::Script));
}

#[test]
fn classify_consent_says_what_is_sent_and_is_asked_again_when_that_changes() {
    use ai_file_manager::ai_agent::consent_text;
    use ai_file_manager::ai_connection::AiFeature;
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = AppConfig::default();
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    let c = cfg.ai.connection_mut(&id).unwrap();
    c.name = "Team server".into();
    c.base_url = "https://llm.example.com/v1".into();

    // The question names the fields, what is not sent, the connection and the host.
    let text = consent_text(
        c,
        AiFeature::Classify,
        ai_file_manager::config::Language::Korean,
    );
    assert!(
        text.contains("파일 이름, 크기, 수정일(폴더 경로와 파일 내용은 보내지 않음)"),
        "{text}"
    );
    assert!(
        text.contains("'Team server'") && text.contains("llm.example.com"),
        "{text}"
    );
    let text = consent_text(
        c,
        AiFeature::Classify,
        ai_file_manager::config::Language::English,
    );
    assert!(
        text.contains("no folder paths and no file contents"),
        "{text}"
    );

    // A consent records the version of the fields it was given for.
    assert!(cfg
        .ai
        .grant_consent(&id, AiFeature::Classify, "https://llm.example.com:443"));
    assert!(cfg
        .ai
        .grant_consent(&id, AiFeature::Script, "https://llm.example.com:443"));
    cfg.save_to(&path).unwrap();
    let saved: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let grants = saved["ai"]["connections"][0]["consent"]
        .as_array()
        .unwrap()
        .clone();
    let classify = grants.iter().find(|g| g["feature"] == "Classify").unwrap();
    assert_eq!(
        classify["fields_version"],
        AiFeature::Classify.sent_fields_version()
    );
    let c = load(&path, &store).ai.connection(&id).unwrap().clone();
    assert!(c.has_consent(AiFeature::Classify) && !c.consent_outdated(AiFeature::Classify));

    // A classify consent saved for other fields (or before versions existed) no
    // longer counts: the user is asked again. Script's fields did not change.
    for old in [serde_json::Value::Null, serde_json::json!(0)] {
        let mut json = saved.clone();
        for g in json["ai"]["connections"][0]["consent"]
            .as_array_mut()
            .unwrap()
        {
            match &old {
                serde_json::Value::Null => {
                    g.as_object_mut().unwrap().remove("fields_version");
                }
                v => g["fields_version"] = v.clone(),
            }
        }
        fs::write(&path, json.to_string()).unwrap();
        let mut cfg = load(&path, &store);
        let c = cfg.ai.connection(&id).unwrap();
        assert!(!c.has_consent(AiFeature::Classify), "{old}");
        assert!(c.consent_outdated(AiFeature::Classify), "{old}");
        assert!(c.has_consent(AiFeature::Script), "{old}");
        assert!(!c.consent_outdated(AiFeature::Script), "{old}");
        // Agreeing again records the current version.
        assert!(cfg
            .ai
            .grant_consent(&id, AiFeature::Classify, "https://llm.example.com:443"));
        let c = cfg.ai.connection(&id).unwrap();
        assert!(c.has_consent(AiFeature::Classify) && !c.consent_outdated(AiFeature::Classify));
    }
}

#[test]
fn consent_entries_this_version_cannot_read_are_dropped_not_fatal() {
    use ai_file_manager::ai_connection::AiFeature;
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut cfg = AppConfig::default();
    let id = cfg.ai.add_connection(ConnectionPreset::OpenAi);
    cfg.language = ai_file_manager::config::Language::English;
    let mut json = serde_json::to_value(&cfg).unwrap();
    let conn = json["ai"]["connections"][0].as_object_mut().unwrap();
    conn.insert("consent".into(), serde_json::json!(["Script", {"x": 1}]));
    fs::write(&path, json.to_string()).unwrap();
    let cfg = load(&path, &Arc::new(MemoryKeyStore::new()));
    assert_eq!(cfg.language, ai_file_manager::config::Language::English);
    let c = cfg.ai.connection(&id).unwrap();
    assert!(c.consent.is_empty());
    assert!(!c.has_consent(AiFeature::Script));
}

/// A version 1 config whose migrated connection points at `base`, with the old
/// plaintext key still in the file (the store failed when it was first moved). The
/// key's origin is recorded, or with `None` only the old provider fields say it.
fn write_v1_with_key_in_file(dir: &TempDir, base: &str, origin: Option<&str>) -> PathBuf {
    let path = dir.path().join("config.json");
    let mut cfg = AppConfig::default();
    cfg.ai
        .connections
        .push(ai_file_manager::config::ConnectionProfile {
            base_url: base.to_string(),
            ..ai_file_manager::config::ConnectionProfile::from_preset(
                LEGACY_CONNECTION_ID.to_string(),
                ConnectionPreset::OpenAi,
            )
        });
    cfg.ai.routes.script = FeatureRoute::External(LEGACY_CONNECTION_ID.into());
    cfg.ai.legacy_key_origin = origin.map(str::to_string);
    cfg.ai.large_ai_provider = LargeAiProviderType::OpenAiApi;
    cfg.ai.endpoint_url = "https://api.openai.com/v1".into();
    cfg.ai.legacy_key_in_file = Some(KEY.into());
    fs::write(&path, serde_json::to_string(&cfg).unwrap()).unwrap();
    path
}

#[test]
fn the_old_key_goes_only_to_the_migrated_connection_of_the_same_provider() {
    const ORIGIN: Option<&str> = Some("https://api.openai.com:443");
    // Same scheme, host and port as the old provider: moved to the key store for it.
    for (base, origin) in [
        ("https://api.openai.com/v1", ORIGIN),
        ("https://API.openai.com:443/v1/", ORIGIN),
    ] {
        let dir = tempdir().unwrap();
        let path = write_v1_with_key_in_file(&dir, base, origin);
        let store = Arc::new(MemoryKeyStore::new());
        let cfg = load(&path, &store);
        assert_eq!(
            store.peek(LEGACY_CONNECTION_ID).as_deref(),
            Some(KEY),
            "{}",
            base
        );
        assert_eq!(cfg.ai.key(LEGACY_CONNECTION_ID).expose(), KEY);
        assert!(!fs::read_to_string(&path).unwrap().contains(KEY));
    }

    // The connection now points elsewhere (another host, plain http, another port),
    // or the key's origin was never recorded: the key is given to nothing and stays in
    // the file, with a notice.
    for (base, origin) in [
        ("https://api.openai.com/v1", None),
        ("https://proxy.example.com/v1", ORIGIN),
        ("http://api.openai.com/v1", ORIGIN),
        ("https://api.openai.com:8443/v1", ORIGIN),
        ("http://api.openai.com/v1", None),
        ("https://api.openai.com:8443/v1", None),
    ] {
        let dir = tempdir().unwrap();
        let path = write_v1_with_key_in_file(&dir, base, origin);
        let store = Arc::new(MemoryKeyStore::new());
        let cfg = load(&path, &store);
        assert_eq!(
            store.peek(LEGACY_CONNECTION_ID),
            None,
            "{} {:?}",
            base,
            origin
        );
        assert_eq!(cfg.ai.key(LEGACY_CONNECTION_ID).expose(), "");
        assert!(cfg.ai.legacy_key_in_file.is_some());
        assert!(cfg
            .ai
            .key_notice(ai_file_manager::config::Language::English)
            .unwrap()
            .contains("old settings"));
    }
}

#[test]
fn migration_records_the_origin_of_the_old_key() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "g", "");
    let cfg = load(&path, &Arc::new(MemoryKeyStore::new()));
    assert_eq!(
        cfg.ai.legacy_key_origin.as_deref(),
        Some("https://api.openai.com:443")
    );
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "LocalOllama", "http://localhost:11434", "g", "");
    let cfg = load(&path, &Arc::new(MemoryKeyStore::new()));
    assert_eq!(
        cfg.ai.legacy_key_origin.as_deref(),
        Some("http://localhost:11434")
    );
}

#[test]
fn a_declined_parked_key_is_not_attached() {
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "BuiltInSmartSynthesizer", "", "m", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    assert!(cfg.ai.parked_key_offer.is_some());
    cfg.ai.decline_parked_key();
    let second = cfg.ai.add_connection(ConnectionPreset::Custom);
    assert!(
        cfg.ai.parked_key_offer.is_none(),
        "not asked again this run"
    );
    cfg.save_with_key_store(&path).unwrap();
    let next = load(&path, &store);
    assert_eq!(next.ai.key(&id).expose(), "");
    assert_eq!(next.ai.key(&second).expose(), "");
    assert!(next.ai.legacy_key_parked, "still parked");
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
}

#[test]
fn a_damaged_pending_delete_list_is_set_aside_with_a_notice() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let path = write_v0(&dir, "OpenAiApi", "https://api.openai.com/v1", "gpt-x", "");
    fs::write(data.join("pending-key-deletes.json"), b"{not json").unwrap();
    let store = Arc::new(MemoryKeyStore::new());
    let cfg = load_in(&path, &store, &data);
    let aside = data.join("pending-key-deletes.json.corrupt");
    assert_eq!(fs::read(&aside).unwrap(), b"{not json");
    assert!(!data.join("pending-key-deletes.json").exists());
    assert!(cfg
        .startup_notice(ai_file_manager::config::Language::English)
        .unwrap()
        .contains("set aside"));
    assert!(cfg
        .startup_notice(ai_file_manager::config::Language::Korean)
        .unwrap()
        .contains("손상"));

    // A second damaged file does not overwrite the first one set aside.
    fs::write(data.join("pending-key-deletes.json"), b"[1,2").unwrap();
    load_in(&path, &store, &data);
    assert_eq!(fs::read(&aside).unwrap(), b"{not json");
    let kept = fs::read_dir(&data)
        .unwrap()
        .filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            name.to_string_lossy().ends_with(".corrupt")
        })
        .count();
    assert_eq!(kept, 2);
}

#[test]
fn two_running_copies_keep_each_others_pending_deletes() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let path = dir.path().join("config.json");
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = AppConfig::default();
    let a = cfg.ai.add_connection(ConnectionPreset::OpenAi);
    let b = cfg.ai.add_connection(ConnectionPreset::Anthropic);
    cfg.save_to(&path).unwrap();
    store.set(&a, &"sk-a-0123456789".into()).unwrap();
    store.set(&b, &"sk-b-0123456789".into()).unwrap();

    // Both copies loaded the same settings; each removes a different connection
    // while deletes fail.
    let mut first = load_in(&path, &store, &data);
    let mut second = load_in(&path, &store, &data);
    store.set_failing_deletes(true);
    assert!(first.remove_connection(&a).is_err());
    assert!(second.remove_connection(&b).is_err());
    let list = fs::read_to_string(first.pending_deletes_path().unwrap()).unwrap();
    let ids: Vec<String> = serde_json::from_str(&list).unwrap();
    assert!(ids.contains(&a) && ids.contains(&b), "{:?}", ids);

    // Once deletes work, both keys go.
    store.set_failing_deletes(false);
    load_in(&path, &store, &data);
    assert_eq!(store.peek(&a), None);
    assert_eq!(store.peek(&b), None);
    assert!(!first.pending_deletes_path().unwrap().exists());
}

#[test]
fn a_parked_key_that_cannot_be_deleted_after_adopting_is_deleted_next_run() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    fs::create_dir_all(&data).unwrap();
    let path = write_v0(&dir, "BuiltInSmartSynthesizer", "", "m", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load_in(&path, &store, &data);
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    cfg.ai.routes.script = FeatureRoute::External(id.clone());
    assert!(cfg.adopt_parked_key(&id));
    store.set_failing_deletes(true);
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(&id).as_deref(), Some(KEY));
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
    let list = fs::read_to_string(cfg.pending_deletes_path().unwrap()).unwrap();
    assert!(list.contains(LEGACY_CONNECTION_ID), "{}", list);

    store.set_failing_deletes(false);
    let next = load_in(&path, &store, &data);
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);
    assert_eq!(next.ai.key(&id).expose(), KEY);
    assert!(!next.ai.has_parked_key());
}

#[test]
fn a_pending_adoption_is_not_offered_again_and_ends_with_its_connection() {
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, mut cfg, id) = adopted(&store);
    let other = cfg.ai.add_connection(ConnectionPreset::Custom);
    assert_eq!(cfg.ai.parked_key_offer, None, "offered twice");
    assert_eq!(cfg.ai.key(&other).expose(), "");

    // The adopting connection is removed before the save: the key stays parked and
    // can be offered again.
    cfg.remove_connection(&id).unwrap();
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
    assert!(cfg.ai.has_parked_key());
    assert!(!fs::read_to_string(&path)
        .unwrap()
        .contains("parked_key_adopted_by"));
}

#[test]
fn a_restart_never_replaces_a_key_the_store_has_with_the_parked_key() {
    // The key store failed on the save; by the next start it holds another key for
    // the connection (for example written late by a call that timed out).
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, mut cfg, id) = adopted(&store);
    store.set_failing(true);
    cfg.save_with_key_store(&path).unwrap();
    store.set_failing(false);
    store.set(&id, &"sk-other-0123456789".into()).unwrap();
    let next = load(&path, &store);
    assert_eq!(next.ai.key(&id).expose(), "sk-other-0123456789");
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
    assert!(next.ai.has_parked_key());
}

#[test]
fn adopting_never_replaces_a_key_the_user_entered() {
    // Probe S9c: the user types their own key for the new connection and saves while
    // the offer is shown, then clicks "Use it here".
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "BuiltInSmartSynthesizer", "", "m", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    cfg.ai.routes.script = FeatureRoute::External(id.clone());
    assert_eq!(cfg.ai.parked_key_offer.as_deref(), Some(id.as_str()));
    *cfg.ai.key_mut(&id) = "sk-own-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(cfg.ai.parked_key_offer, None, "offer still shown");
    assert!(!cfg.adopt_parked_key(&id), "own key replaced");
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(&id).as_deref(), Some("sk-own-0123456789"));
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
    assert!(cfg.ai.has_parked_key());

    // Typed but not saved yet: the offer goes away on the next frame, and adopting
    // still refuses.
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    assert_eq!(cfg.ai.parked_key_offer.as_deref(), Some(id.as_str()));
    *cfg.ai.key_mut(&id) = "sk-typed-0123456789".into();
    cfg.ai.drop_offer_for_keyed_connection();
    assert_eq!(cfg.ai.parked_key_offer, None);
    assert!(!cfg.adopt_parked_key(&id));
    assert_eq!(cfg.ai.key(&id).expose(), "sk-typed-0123456789");
}

#[test]
fn a_key_store_read_failure_at_start_keeps_the_pending_adoption() {
    // Probe S6b: the key store failed on the save, and on the next start it cannot
    // be read either. The adoption must survive that start and resume on the one
    // after it.
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, mut cfg, id) = adopted(&store);
    store.set_failing(true);
    cfg.save_with_key_store(&path).unwrap();
    let blind = load(&path, &store);
    assert_eq!(blind.ai.parked_key_adopted_by.as_deref(), Some(id.as_str()));
    drop(blind);
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("parked_key_adopted_by"));

    store.set_failing(false);
    let mut next = load(&path, &store);
    assert_eq!(next.ai.key(&id).expose(), KEY, "adoption did not resume");
    next.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(&id).as_deref(), Some(KEY));
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);
}

#[test]
fn an_empty_key_store_entry_never_leads_to_deleting_the_parked_key() {
    // Probe S12: the adoption is pending and the key store holds an empty entry for
    // the connection. The start gives the parked key back, but it is not stored yet,
    // so the parked entry must stay until a save stores it.
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, mut cfg, id) = adopted(&store);
    store.set_failing(true);
    cfg.save_with_key_store(&path).unwrap();
    store.set_failing(false);
    store.set(&id, &"".into()).unwrap();
    let mut next = load(&path, &store);
    assert_eq!(next.ai.key(&id).expose(), KEY);
    assert_eq!(
        store.peek(LEGACY_CONNECTION_ID).as_deref(),
        Some(KEY),
        "key lost"
    );
    // Not stored yet, so not shown as stored.
    assert_ne!(*next.ai.key_status(&id), KeyStatus::Stored);
    next.save_with_key_store(&path).unwrap();
    assert_eq!(*next.ai.key_status(&id), KeyStatus::Stored);
    assert_eq!(store.peek(&id).as_deref(), Some(KEY));
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);
}

#[test]
fn typing_the_parked_key_itself_keeps_the_offer_and_adopting_it_works() {
    // Probes S9d/S9d2: the user types the same key as the parked one. The question
    // stays (the key is the old one, not their own), and "Use it here" ends the
    // adoption: the key is stored for the connection and the parked entry goes.
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "BuiltInSmartSynthesizer", "", "m", KEY);
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    cfg.ai.routes.script = FeatureRoute::External(id.clone());
    *cfg.ai.key_mut(&id) = KEY.into();
    cfg.ai.drop_offer_for_keyed_connection();
    assert_eq!(cfg.ai.parked_key_offer.as_deref(), Some(id.as_str()));
    assert!(cfg.adopt_parked_key(&id));
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(&id).as_deref(), Some(KEY));
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);
    assert!(!cfg.ai.legacy_key_parked);
}

#[test]
fn a_parked_entry_deleted_before_the_last_save_clears_the_parked_flag() {
    // Probes S3/S4: the parked entry was deleted, but config.json was not written
    // again, so it still says an adoption is pending and a key is parked.
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, mut cfg, id) = adopted(&store);
    store.set(&id, &KEY.into()).unwrap();
    store.delete(LEGACY_CONNECTION_ID).unwrap();
    cfg.ai
        .connections
        .iter_mut()
        .for_each(|c| c.has_api_key = true);
    cfg.save_to(&path).unwrap();
    let next = load(&path, &store);
    assert_eq!(next.ai.key(&id).expose(), KEY);
    assert!(!next.ai.legacy_key_parked);
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("legacy_key_parked") && !text.contains("parked_key_adopted_by"));
}

#[test]
fn adopting_without_a_free_parked_key_changes_nothing() {
    // No parked key at all.
    let dir = tempdir().unwrap();
    let path = write_v0(&dir, "BuiltInSmartSynthesizer", "", "m", "");
    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    assert!(!cfg.adopt_parked_key(&id));
    assert_eq!(cfg.ai.parked_key_adopted_by, None);

    // The parked key is already being adopted by another connection.
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, _path, mut cfg, first) = adopted(&store);
    let second = cfg.ai.add_connection(ConnectionPreset::Custom);
    assert!(!cfg.adopt_parked_key(&second));
    assert_eq!(cfg.ai.key(&second).expose(), "");
    assert_eq!(
        cfg.ai.parked_key_adopted_by.as_deref(),
        Some(first.as_str())
    );
}

#[test]
fn a_pending_adoption_for_a_missing_connection_is_dropped_at_start() {
    let store = Arc::new(MemoryKeyStore::new());
    let (_dir, path, mut cfg, id) = adopted(&store);
    cfg.ai.connections.retain(|c| c.id != id);
    cfg.save_to(&path).unwrap();
    let next = load(&path, &store);
    assert!(
        !next.ai.keys.contains_key(&id),
        "slot made for a missing connection"
    );
    assert_eq!(next.ai.parked_key_adopted_by, None);
    assert!(next.ai.has_parked_key());
    assert_eq!(store.peek(LEGACY_CONNECTION_ID).as_deref(), Some(KEY));
}
