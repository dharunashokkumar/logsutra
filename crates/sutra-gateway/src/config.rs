use std::{env, path::PathBuf};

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
}

impl Config {
    pub fn from_env() -> Self {
        let var = |k: &str, default: &str| {
            env::var(k)
                .ok()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.to_owned())
        };
        Self {
            listen: var("SUTRA_LISTEN", "0.0.0.0:8081"),
            loki_url: var("SUTRA_LOKI_URL", "http://localhost:3100")
                .trim_end_matches('/')
                .to_owned(),
            database_url: env::var("DATABASE_URL").ok().filter(|v| !v.is_empty()),
            fixture_routes: var("SUTRA_FIXTURE_ROUTES", "1") == "1",
            fixtures_dir: var("SUTRA_FIXTURES_DIR", "fixtures").into(),
            web_dir: var("SUTRA_WEB_DIR", "web/dist").into(),
            formats_dir: var("SUTRA_FORMATS_DIR", "formats").into(),
            pseudonym_secret: var("SUTRA_PSEUDONYM_SECRET", "change-me"),
        }
    }
}
