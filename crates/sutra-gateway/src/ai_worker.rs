//! Background AI work: format learning and template naming. Placeholder until D7.

use crate::state::App;

/// Runs until shutdown. Must never block ingest.
pub async fn run(app: App) {
    let _ = app;
}

/// Called by the pipeline when no known format fits a source, with up to 20 raw lines. Returns at
/// once. Later the source in the registry turns `learned` (with `format` set and the format
/// added) or `generic`, and a `SourceStatus` event is sent. Placeholder until D7.
pub fn request_learn(app: &App, service: &str, host: &str, samples: Vec<String>) {
    let _ = samples;
    app.registry.update_source(service, host, |s| {
        s.status = sutra_types::SourceState::Generic;
    });
}
