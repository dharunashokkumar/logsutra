use std::sync::{Arc, atomic::AtomicU64};

use sutra_ai::Ai;
use tokio::sync::mpsc::Sender;

use crate::{config::Config, ingest::Line};

pub type App = Arc<State>;

pub struct State {
    pub config: Config,
    pub loki: Sender<Line>,
    pub ai: Box<dyn Ai>,
    pub lines_total: AtomicU64,
}
