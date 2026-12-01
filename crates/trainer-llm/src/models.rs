//! Model presets: id, provider URL, prices (USD per 1M tokens, as published
//! by the provider) and a suggested `max_tokens`. `models.json` is embedded;
//! a newer copy fetched from the repository (`UPDATE_URL`) can replace it at
//! run time, so prices can change without a new release. Bump `updated`
//! whenever the file changes.

use crate::provider::Prices;
use serde::{Deserialize, Serialize};
use std::sync::RwLock;

/// The repository's copy, fetched by "check for updates".
pub const UPDATE_URL: &str =
    "https://raw.githubusercontent.com/nvlass/chess-trainer/main/crates/trainer-llm/models.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPreset {
    pub id: String,
    pub label: String,
    pub url: String,
    pub prices: Prices,
    pub max_tokens: u32,
    #[serde(default)]
    pub note: String,
    /// Languages besides English that the benchmark showed it answers well in.
    #[serde(default)]
    pub languages: Vec<crate::lang::Lang>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Catalog {
    /// ISO date (YYYY-MM-DD); a later date wins.
    pub updated: String,
    pub models: Vec<ModelPreset>,
}

static LOADED: RwLock<Option<Catalog>> = RwLock::new(None);

pub fn embedded() -> Catalog {
    parse(include_str!("../models.json")).expect("models.json is valid")
}

/// Rejects catalogs that are empty or have no usable prices.
pub fn parse(text: &str) -> Result<Catalog, String> {
    let c: Catalog = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if c.updated.len() != 10 || c.models.is_empty() {
        return Err("not a model catalog (no date or no models)".into());
    }
    if c.models
        .iter()
        .any(|m| m.id.is_empty() || m.prices.input < 0.0 || m.prices.output < 0.0)
    {
        return Err("a model has no id or a negative price".into());
    }
    Ok(c)
}

/// The catalog in use: the newest of the embedded one and any loaded.
pub fn current() -> Catalog {
    let loaded = LOADED.read().unwrap_or_else(|p| p.into_inner()).clone();
    let embedded = embedded();
    match loaded {
        Some(c) if c.updated >= embedded.updated => c,
        _ => embedded,
    }
}

/// Use `c` if it is at least as new as the current catalog; returns whether
/// it was taken.
pub fn load(c: Catalog) -> bool {
    if c.updated < current().updated {
        return false;
    }
    *LOADED.write().unwrap_or_else(|p| p.into_inner()) = Some(c);
    true
}

pub fn presets() -> Vec<ModelPreset> {
    current().models
}

pub fn preset(id: &str) -> Option<ModelPreset> {
    presets().into_iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_parse_and_have_prices() {
        let p = embedded().models;
        assert!(p.len() >= 4);
        assert!(p
            .iter()
            .all(|m| m.prices.input > 0.0 && m.prices.output > 0.0));
        assert_eq!(
            p.iter()
                .find(|m| m.id == "accounts/fireworks/models/deepseek-v4p1-flash")
                .map(|m| m.prices.cached_input),
            Some(Some(0.006))
        );
    }

    #[test]
    fn a_newer_catalog_replaces_the_embedded_one_and_an_older_does_not() {
        let mut older = embedded();
        older.updated = "2000-01-01".into();
        older.models[0].prices.input = 99.0;
        assert!(!load(older));
        let mut newer = embedded();
        newer.updated = "2999-01-01".into();
        newer.models[0].prices.input = 0.01;
        assert!(load(newer));
        assert_eq!(presets()[0].prices.input, 0.01);
        *LOADED.write().unwrap() = None;
    }

    #[test]
    fn broken_catalogs_are_rejected() {
        assert!(parse("[]").is_err());
        assert!(parse(r#"{"updated":"2026-11-30","models":[]}"#).is_err());
        assert!(parse("<html>404</html>").is_err());
    }
}
