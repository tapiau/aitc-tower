//! ~/.aitc-tower/config.json: which providers are enabled and which is the default.

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ProviderConfig {
    pub enabled: Vec<String>,
    pub default: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub providers: ProviderConfig,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self { enabled: vec!["copilot".into(), "claude".into(), "codex".into()], default: "copilot".into() }
    }
}

impl Config {
    /// Reads the config; a missing or broken file yields the defaults.
    pub fn load() -> Config {
        let path = crate::paths::app_dir().join("config.json");
        match std::fs::read(&path) {
            Ok(data) => serde_json::from_slice(&data).unwrap_or_else(|e| {
                eprintln!("warning: cannot parse config: {e}");
                Config::default()
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => {
                eprintln!("warning: cannot read config: {e}");
                Config::default()
            }
        }
    }

    pub fn is_provider_enabled(&self, name: &str) -> bool {
        self.providers.enabled.iter().any(|p| p == name)
    }

    pub fn default_provider(&self) -> &str {
        if self.providers.default.is_empty() { "copilot" } else { &self.providers.default }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_config_keeps_defaults() {
        let c: Config = serde_json::from_str(r#"{"providers":{"enabled":["claude"]}}"#).unwrap();
        assert!(c.is_provider_enabled("claude") && !c.is_provider_enabled("copilot"));
        assert_eq!(c.default_provider(), "copilot");
        let c: Config = serde_json::from_str("{}").unwrap();
        assert!(c.is_provider_enabled("codex"));
    }
}
