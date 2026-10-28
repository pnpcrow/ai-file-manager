//! Version 0 AI settings (one provider and a plaintext key in config.json) moving to
//! connections, routes and the key store.

use ai_file_manager::config::{
    openai_compatible_base_url, AiRoutes, AppConfig, ConnectionPreset, FeatureRoute, KeyStatus,
    LargeAiProviderType, LegacyKeyChoice, AI_CONFIG_VERSION, LEGACY_CONNECTION_ID,
};
use ai_file_manager::secrets::{KeyStore, KeyStoreHandle, MemoryKeyStore};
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
        assert_eq!(
            ai.routes.script,
            FeatureRoute::External(LEGACY_CONNECTION_ID.into())
        );
        assert_eq!(ai.routes.classify, FeatureRoute::Local);
        assert_eq!(ai.large_ai_provider, view_provider, "{}", endpoint);
        assert_eq!(ai.endpoint_url, view_endpoint, "{}", endpoint);
        assert_eq!(ai.model_name, "m-1");
        assert_eq!(cfg.language, ai_file_manager::config::Language::English);

        // Written back in the new format only.
        let text = fs::read_to_string(&path).unwrap();
        for old in ["large_ai_provider", "endpoint_url", "model_name", "api_key"] {
            let field = format!("\"{}\"", old);
            assert!(!text.contains(&field), "{} still in {}", old, text);
        }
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
    assert_eq!(second.ai.api_key.expose(), KEY);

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
    assert_eq!(cfg.ai.key_status, KeyStatus::Stored);
    assert_eq!(cfg.ai.api_key.expose(), KEY, "the call code reads the key");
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
    assert_eq!(again.ai.api_key.expose(), KEY);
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
            cfg.ai.key_status
        );
        assert!(cfg.ai.key_notice(false).is_some());
        assert_eq!(cfg.ai.api_key.expose(), KEY, "usable while undecided");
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
                assert!(matches!(cfg.ai.key_status, KeyStatus::SessionOnly(_)));
                assert_eq!(cfg.ai.api_key.expose(), KEY, "still used this run");
            }
            LegacyKeyChoice::Later => {
                assert!(text.contains(KEY));
                assert_eq!(cfg.ai.key_status, KeyStatus::LegacyInFile);
                assert!(cfg.ai.key_notice(true).is_some());
                // Once the key store works, the next run moves the key.
                store.set_failing(false);
                let next = load(&path, &store);
                assert_eq!(next.ai.key_status, KeyStatus::Stored);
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

    cfg.ai.api_key = "sk-typed-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(
        store.peek(LEGACY_CONNECTION_ID).as_deref(),
        Some("sk-typed-0123456789")
    );
    assert!(!fs::read_to_string(&path).unwrap().contains("sk-typed"));
    assert!(cfg.ai.connections[0].has_api_key);

    // Store down: the key is kept for this run only and still not written.
    store.set_failing(true);
    cfg.ai.api_key = "sk-second-0123456789".into();
    cfg.save_with_key_store(&path).unwrap();
    assert!(matches!(cfg.ai.key_status, KeyStatus::SessionOnly(_)));
    assert!(!fs::read_to_string(&path).unwrap().contains("sk-second"));
    assert!(!cfg.ai.connections[0].has_api_key);

    // Clearing the key deletes the entry.
    store.set_failing(false);
    cfg.ai.api_key = "".into();
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(LEGACY_CONNECTION_ID), None);
    assert!(!cfg.ai.connections[0].has_api_key);
}

#[test]
fn environment_variable_is_read_but_never_written() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut cfg = AppConfig::default();
    cfg.ai.large_ai_provider = LargeAiProviderType::OpenAiApi;
    cfg.ai.endpoint_url = "https://api.openai.com/v1".into();
    cfg.save_to(&path).unwrap();
    let id = AppConfig::load_from(&path).ai.connections[0].id.clone();
    let var = ai_file_manager::secrets::env_var_name(&id);
    std::env::set_var(&var, "sk-from-env-0123456789");

    let store = Arc::new(MemoryKeyStore::new());
    let mut cfg = load(&path, &store);
    assert_eq!(cfg.ai.key_status, KeyStatus::FromEnv(var.clone()));
    assert_eq!(cfg.ai.api_key.expose(), "sk-from-env-0123456789");
    cfg.save_with_key_store(&path).unwrap();
    assert_eq!(store.peek(&id), None, "env key copied into the key store");
    assert!(!fs::read_to_string(&path).unwrap().contains("sk-from-env"));
    std::env::remove_var(&var);

    // The key store wins over the environment.
    store.set(&id, &"sk-stored-0123456789".into()).unwrap();
    std::env::set_var(&var, "sk-from-env-0123456789");
    let cfg = load(&path, &store);
    assert_eq!(cfg.ai.api_key.expose(), "sk-stored-0123456789");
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
    assert_eq!(all_off.classify, FeatureRoute::Off);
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
        let expected = AiRoutes {
            classify: classify.clone(),
            ..AiRoutes::default()
        };
        assert_eq!(cfg.ai.routes, expected, "local_ai_enabled = {:?}", flag);
        // Without a usable local model, classify quietly falls back to off.
        assert_eq!(cfg.ai.routes.effective_classify(false), FeatureRoute::Off);
        assert_eq!(cfg.ai.routes.effective_classify(true), classify);
    }
}
