//! Model presets (`models.json`, embedded): id, provider URL, prices and a
//! suggested `max_tokens`. Prices are USD per 1M tokens as published by the
//! provider (see bench/README.md for the date); update them there.

use crate::provider::Prices;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPreset {
    pub id: String,
    pub label: String,
    pub url: String,
    pub prices: Prices,
    pub max_tokens: u32,
    #[serde(default)]
    pub note: String,
}

pub fn presets() -> Vec<ModelPreset> {
    serde_json::from_str(include_str!("../models.json")).expect("models.json is valid")
}

pub fn preset(id: &str) -> Option<ModelPreset> {
    presets().into_iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_parse_and_have_prices() {
        let p = presets();
        assert!(p.len() >= 4);
        assert!(p
            .iter()
            .all(|m| m.prices.input > 0.0 && m.prices.output > 0.0));
        assert_eq!(
            preset("accounts/fireworks/models/deepseek-v4p1-flash").map(|m| m.prices.cached_input),
            Some(Some(0.006))
        );
    }
}
