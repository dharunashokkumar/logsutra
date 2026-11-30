use leptos::prelude::*;
use sutra_types::{Severity, SourceState};

/// Colour of a [`Badge`]. Every tone keeps text contrast above 4.5:1 on its background.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Neutral,
    Accent,
    Good,
    Warn,
    Bad,
}

impl Tone {
    fn classes(self) -> &'static str {
        match self {
            Tone::Neutral => "border-zinc-700 bg-zinc-900 text-zinc-300",
            Tone::Accent => "border-cyan-800 bg-cyan-950 text-cyan-200",
            Tone::Good => "border-emerald-800 bg-emerald-950 text-emerald-200",
            Tone::Warn => "border-amber-800 bg-amber-950 text-amber-200",
            Tone::Bad => "border-red-800 bg-red-950 text-red-200",
        }
    }

    pub fn severity(s: Severity) -> Self {
        match s {
            Severity::Trace | Severity::Debug | Severity::Info => Tone::Neutral,
            Severity::Warn => Tone::Warn,
            Severity::Error | Severity::Fatal => Tone::Bad,
        }
    }

    pub fn source(s: SourceState) -> Self {
        match s {
            SourceState::Known | SourceState::Learned => Tone::Good,
            SourceState::Detecting => Tone::Neutral,
            SourceState::Learning => Tone::Accent,
            SourceState::Generic => Tone::Warn,
        }
    }
}

/// Small rounded label for statuses, severities and modes.
#[component]
pub fn Badge(#[prop(optional)] tone: Tone, #[prop(into)] text: String) -> impl IntoView {
    view! {
        <span class=format!(
            "inline-flex items-center whitespace-nowrap rounded-full border px-2 py-0.5 text-xs font-medium {}",
            tone.classes(),
        )>{text}</span>
    }
}
