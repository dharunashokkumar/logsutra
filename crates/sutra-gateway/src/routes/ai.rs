use axum::{Json, extract::State};
use sutra_types::AiUsage;

use super::{Error, fixture};
use crate::state::App;

const DAILY_LIMIT: u32 = 50;
const RPM_LIMIT: u32 = 15;

pub async fn usage(State(app): State<App>) -> Result<Json<AiUsage>, Error> {
    if app.config.fixture_routes {
        return fixture(&app, "ai_usage").await.map(Json);
    }
    // The mock makes no calls; S1 supplies the real numbers.
    Ok(Json(AiUsage {
        mode: app.llm_mode,
        calls_today: 0,
        daily_limit: DAILY_LIMIT,
        rpm_limit: RPM_LIMIT,
        models: Vec::new(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_worker::testing::{FakeAi, app};
    use sutra_types::LlmMode;

    #[tokio::test]
    async fn mock_usage_without_fixtures() {
        let (app, _stop) = app(FakeAi::default());
        let Json(usage) = usage(State(app)).await.unwrap();
        assert_eq!(usage.mode, LlmMode::Mock);
        assert_eq!(
            (usage.calls_today, usage.daily_limit, usage.rpm_limit),
            (0, 50, 15)
        );
        assert!(usage.models.is_empty());
    }
}
