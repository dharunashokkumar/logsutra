use std::{env, path::PathBuf};

use anyhow::{Context, ensure};
use sutra_core::clean::CleanMode;

const DEFAULT_SECRET: &str = "change-me";

#[derive(Debug, Clone)]
pub struct Config {
    pub listen: String,
    pub loki_url: String,
    pub database_url: Option<String>,
    pub fixture_routes: bool,
    pub fixtures_dir: PathBuf,
    pub web_dir: PathBuf,
    /// Holds `builtin/` and `learned/`.
    pub formats_dir: PathBuf,
    pub pseudonym_secret: String,
    pub clean: CleanMode,
}

impl Config {
    /// Anyone can compute the pseudonyms of a known secret, and in live mode real ones leave the
    /// machine.
    pub fn check(&self, live: bool) -> anyhow::Result<()> {
        let own = ![DEFAULT_SECRET, ""].contains(&self.pseudonym_secret.trim());
        ensure!(
            own || !live,
            "SUTRA_LLM_MODE=live needs SUTRA_PSEUDONYM_SECRET set to a value of your own"
        );
        Ok(())
    }

    pub fn from_env() -> anyhow::Result<Self> {
        let var = |k: &str, default: &str| {
            env::var(k)
                .ok()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.to_owned())
        };
        Ok(Self {
            listen: var("SUTRA_LISTEN", "0.0.0.0:8081"),
            loki_url: var("SUTRA_LOKI_URL", "http://localhost:3100")
                .trim_end_matches('/')
                .to_owned(),
            database_url: env::var("DATABASE_URL").ok().filter(|v| !v.is_empty()),
            fixture_routes: var("SUTRA_FIXTURE_ROUTES", "1") == "1",
            fixtures_dir: var("SUTRA_FIXTURES_DIR", "fixtures").into(),
            web_dir: var("SUTRA_WEB_DIR", "web/dist").into(),
            formats_dir: var("SUTRA_FORMATS_DIR", "formats").into(),
            pseudonym_secret: var("SUTRA_PSEUDONYM_SECRET", DEFAULT_SECRET),
            clean: var("SUTRA_CLEAN", "pseudonymize")
                .parse::<CleanMode>()
                .map_err(anyhow::Error::msg)
                .context("SUTRA_CLEAN")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_mode_needs_a_secret_of_its_own() {
        let mut c = Config::from_env().unwrap();
        for (secret, live, ok) in [
            ("change-me", false, true),
            ("change-me", true, false),
            ("  ", true, false),
            ("something else", true, true),
        ] {
            c.pseudonym_secret = secret.into();
            assert_eq!(c.check(live).is_ok(), ok, "{secret:?} live={live}");
        }
    }
}
