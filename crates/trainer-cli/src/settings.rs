//! Provider settings: which LLM provider the coach uses, its URL, API key
//! and model. Edited in the web UI (Settings) and saved to a per-user file
//! readable only by its owner; `study` and `bench` read the same file.
//! Flags and environment variables still win (see `LlmArgs::resolve`).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

pub struct ProviderKind {
    pub id: &'static str,
    pub label: &'static str,
    pub default_url: &'static str,
    /// Hosted providers have a fixed URL, so their saved key can only ever go
    /// to that provider.
    pub url_editable: bool,
    pub needs_key: bool,
    /// Environment variable that supplies the key (takes precedence).
    pub key_env: Option<&'static str>,
}

pub const PROVIDERS: &[ProviderKind] = &[
    ProviderKind {
        id: "fireworks",
        label: "Fireworks",
        default_url: "https://api.fireworks.ai/inference/v1",
        url_editable: false,
        needs_key: true,
        key_env: Some("FIREWORKS_KEY"),
    },
    ProviderKind {
        id: "openrouter",
        label: "OpenRouter",
        default_url: "https://openrouter.ai/api/v1",
        url_editable: false,
        needs_key: true,
        key_env: Some("OPENROUTER_API_KEY"),
    },
    ProviderKind {
        id: "local",
        label: "Local server (llama.cpp, Ollama, LM Studio)",
        default_url: "http://127.0.0.1:8080/v1",
        url_editable: true,
        needs_key: false,
        key_env: None,
    },
    ProviderKind {
        id: "custom",
        label: "Other OpenAI-compatible API",
        default_url: "",
        url_editable: true,
        needs_key: false,
        key_env: None,
    },
];

pub fn kind(id: &str) -> Option<&'static ProviderKind> {
    PROVIDERS.iter().find(|k| k.id == id)
}

/// The provider a URL belongs to.
pub fn kind_for_url(url: &str) -> &'static str {
    if url.contains("api.fireworks.ai") {
        "fireworks"
    } else if url.contains("openrouter.ai") {
        "openrouter"
    } else if is_local(url) {
        "local"
    } else {
        "custom"
    }
}

pub fn is_local(url: &str) -> bool {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or("");
    ["127.0.0.1", "localhost", "[::1]"].iter().any(|h| {
        rest == *h || rest.starts_with(&format!("{h}:")) || rest.starts_with(&format!("{h}/"))
    })
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub struct Saved {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
pub struct Settings {
    /// The provider chosen in Settings; None until the user saves once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default)]
    pub providers: BTreeMap<String, Saved>,
    /// Interface and answer language; None = English.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<trainer_llm::lang::Lang>,
    /// Page layout: "classic" (engine and moves beside the board); None =
    /// the default, the coach beside the board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
}

/// Layouts the page knows; the first is the default.
pub const LAYOUTS: [&str; 2] = ["coach", "classic"];

/// The provider the coach talks to, fully resolved.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct Endpoint {
    pub provider: String,
    pub url: String,
    pub key: Option<String>,
    /// Where the key came from: an environment variable's name, or "saved".
    pub key_source: Option<String>,
    pub model: Option<String>,
}

impl Settings {
    pub fn saved(&self, provider: &str) -> Saved {
        self.providers.get(provider).cloned().unwrap_or_default()
    }

    /// The endpoint for one provider from the saved settings; `env` looks up
    /// environment variables (a parameter so tests need not touch them).
    pub fn endpoint(&self, provider: &str, env: &dyn Fn(&str) -> Option<String>) -> Endpoint {
        let k = kind(provider).unwrap_or(&PROVIDERS[0]);
        let s = self.saved(k.id);
        let url = s
            .url
            .clone()
            .filter(|_| k.url_editable)
            .unwrap_or_else(|| k.default_url.to_string());
        let (key, key_source) = match k.key_env.and_then(|e| env(e).map(|v| (v, e))) {
            Some((v, e)) => (Some(v), Some(e.to_string())),
            None => match s.key {
                Some(v) => (Some(v), Some("saved".to_string())),
                None => (None, None),
            },
        };
        // Fireworks has presets, so it always has a model.
        let model = s.model.or_else(|| {
            (k.id == "fireworks")
                .then(|| trainer_llm::models::presets().first().map(|p| p.id.clone()))
                .flatten()
        });
        Endpoint {
            provider: k.id.to_string(),
            url,
            key,
            key_source,
            model,
        }
    }
}

/// `$CHESS_TRAINER_CONFIG`, else the OS's per-user config directory.
pub fn path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CHESS_TRAINER_CONFIG").filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let var = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(windows) {
        var("APPDATA")?
    } else if cfg!(target_os = "macos") {
        var("HOME")?.join("Library/Application Support")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|h| h.join(".config")))?
    };
    Some(dir.join("chess-trainer").join("settings.json"))
}

/// A missing file is empty settings; a broken one is reported and ignored.
pub fn load() -> Settings {
    let Some(p) = path() else {
        return Settings::default();
    };
    match std::fs::read_to_string(&p) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            eprintln!("ignoring {}: {e}", p.display());
            Settings::default()
        }),
        Err(_) => Settings::default(),
    }
}

/// Written to a temporary file (mode 600 on Unix) and renamed into place.
pub fn save(s: &Settings) -> Result<PathBuf> {
    let p = path().context("no config directory (set CHESS_TRAINER_CONFIG)")?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let tmp = p.with_extension("json.tmp");
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut f = o
            .open(&tmp)
            .with_context(|| format!("writing {}", tmp.display()))?;
        std::io::Write::write_all(&mut f, serde_json::to_string_pretty(s)?.as_bytes())?;
    }
    std::fs::rename(&tmp, &p).with_context(|| format!("writing {}", p.display()))?;
    Ok(p)
}

/// The fetched model catalog (prices), next to the settings file.
pub fn models_cache() -> Option<PathBuf> {
    path().map(|p| p.with_file_name("models.json"))
}

/// Use a previously fetched catalog if it is newer than the built-in one.
pub fn load_cached_models() {
    let Some(p) = models_cache() else { return };
    let Ok(text) = std::fs::read_to_string(&p) else {
        return;
    };
    match trainer_llm::models::parse(&text) {
        Ok(c) => {
            trainer_llm::models::load(c);
        }
        Err(e) => eprintln!("ignoring {}: {e}", p.display()),
    }
}

/// Fetch the repository's catalog, keep it, and use it if newer. Returns the
/// catalog date now in use and whether it changed. Sends nothing but a plain
/// GET for a public file.
pub fn update_models() -> Result<(String, bool)> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into();
    let text = agent
        .get(trainer_llm::models::UPDATE_URL)
        .call()
        .context("fetching the model list")?
        .body_mut()
        .read_to_string()?;
    let fetched = trainer_llm::models::parse(&text)
        .map_err(|e| anyhow::anyhow!("the fetched model list is invalid: {e}"))?;
    let before = trainer_llm::models::current().updated;
    if let Some(p) = models_cache() {
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Rewritten even when unchanged: its age decides the next check.
        std::fs::write(&p, &text).with_context(|| format!("writing {}", p.display()))?;
    }
    trainer_llm::models::load(fetched);
    let now = trainer_llm::models::current().updated;
    Ok((now.clone(), now != before))
}

/// Weekly, unless `$CHESS_TRAINER_NO_UPDATE_CHECK` is set.
pub fn models_check_due() -> bool {
    if std::env::var_os("CHESS_TRAINER_NO_UPDATE_CHECK").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    let age = models_cache()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.elapsed().ok());
    age.is_none_or(|a| a > Duration::from_secs(7 * 24 * 3600))
}

#[derive(Serialize, Clone, Debug)]
pub struct Detected {
    pub name: &'static str,
    pub url: String,
    pub models: Vec<String>,
}

/// Local OpenAI-compatible servers on their default ports, probed in
/// parallel. Only servers that answer `/models` are returned.
pub fn detect_local(timeout: Duration) -> Vec<Detected> {
    let candidates = [
        ("llama.cpp", "http://127.0.0.1:8080/v1"),
        ("Ollama", "http://127.0.0.1:11434/v1"),
        ("LM Studio", "http://127.0.0.1:1234/v1"),
    ];
    let handles: Vec<_> = candidates
        .iter()
        .map(|&(name, url)| {
            std::thread::spawn(move || {
                trainer_llm::openai::list_models(url, None, timeout)
                    .ok()
                    .map(|models| Detected {
                        name,
                        url: url.to_string(),
                        models,
                    })
            })
        })
        .collect();
    handles
        .into_iter()
        .filter_map(|h| h.join().ok().flatten())
        .collect()
}

/// "…ab12": enough to recognise a key without showing it.
pub fn key_hint(key: &str) -> String {
    let tail: String = key
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("…{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn language_is_saved_and_older_files_read_as_english() {
        let s = Settings {
            language: Some(trainer_llm::lang::Lang::El),
            ..Settings::default()
        };
        let text = serde_json::to_string(&s).unwrap();
        assert!(text.contains(r#""language":"el""#), "{text}");
        assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), s);
        let old: Settings = serde_json::from_str(r#"{"providers":{}}"#).unwrap();
        assert_eq!(old.language, None);
    }

    #[test]
    fn the_default_layout_is_not_written() {
        let s = Settings {
            layout: Some("classic".into()),
            ..Settings::default()
        };
        let text = serde_json::to_string(&s).unwrap();
        assert!(text.contains(r#""layout":"classic""#), "{text}");
        let old: Settings = serde_json::from_str(r#"{"providers":{}}"#).unwrap();
        assert_eq!(old.layout, None);
        assert_eq!(LAYOUTS[0], "coach");
    }

    #[test]
    fn urls_map_to_providers() {
        assert_eq!(
            kind_for_url("https://api.fireworks.ai/inference/v1"),
            "fireworks"
        );
        assert_eq!(kind_for_url("https://openrouter.ai/api/v1"), "openrouter");
        assert_eq!(kind_for_url("http://127.0.0.1:8080/v1"), "local");
        assert_eq!(kind_for_url("http://localhost:11434/v1"), "local");
        assert_eq!(kind_for_url("http://localhost.evil.com/v1"), "custom");
        assert_eq!(kind_for_url("https://example.com/v1"), "custom");
    }

    #[test]
    fn environment_keys_win_and_hosted_urls_stay_fixed() {
        let mut s = Settings::default();
        s.providers.insert(
            "fireworks".into(),
            Saved {
                url: Some("https://elsewhere.example/v1".into()),
                key: Some("saved-key".into()),
                model: Some("m".into()),
            },
        );
        let e = s.endpoint("fireworks", &no_env);
        // A saved URL is ignored for a hosted provider: its key never leaves.
        assert_eq!(e.url, "https://api.fireworks.ai/inference/v1");
        assert_eq!(e.key.as_deref(), Some("saved-key"));
        assert_eq!(e.key_source.as_deref(), Some("saved"));
        assert_eq!(e.model.as_deref(), Some("m"));

        let env = |k: &str| (k == "FIREWORKS_KEY").then(|| "env-key".to_string());
        let e = s.endpoint("fireworks", &env);
        assert_eq!(e.key.as_deref(), Some("env-key"));
        assert_eq!(e.key_source.as_deref(), Some("FIREWORKS_KEY"));
        // Another provider's key variable is not used for OpenRouter.
        assert_eq!(s.endpoint("openrouter", &env).key, None);
    }

    #[test]
    fn local_servers_keep_their_saved_url() {
        let mut s = Settings::default();
        assert_eq!(s.endpoint("local", &no_env).url, "http://127.0.0.1:8080/v1");
        s.providers.insert(
            "local".into(),
            Saved {
                url: Some("http://127.0.0.1:11434/v1".into()),
                ..Saved::default()
            },
        );
        assert_eq!(
            s.endpoint("local", &no_env).url,
            "http://127.0.0.1:11434/v1"
        );
    }

    #[test]
    fn settings_round_trip_through_a_private_file() {
        let dir = std::env::temp_dir().join(format!("ct-settings-{}", std::process::id()));
        let p = dir.join("sub").join("settings.json");
        // SAFETY of the env var: only this test reads CHESS_TRAINER_CONFIG.
        std::env::set_var("CHESS_TRAINER_CONFIG", &p);
        let mut s = Settings {
            provider: Some("local".into()),
            ..Settings::default()
        };
        s.providers.insert(
            "fireworks".into(),
            Saved {
                key: Some("k".into()),
                ..Saved::default()
            },
        );
        assert_eq!(save(&s).unwrap(), p);
        assert_eq!(load(), s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::env::remove_var("CHESS_TRAINER_CONFIG");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn key_hints_show_only_the_end() {
        assert_eq!(key_hint("fw_abcdef1234"), "…1234");
        assert_eq!(key_hint("ab"), "…ab");
    }
}
