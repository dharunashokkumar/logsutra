use leptos::prelude::*;

/// Preformatted monospace block for regexes, LogQL and JSON. The text is inserted as a text
/// node, never as HTML.
#[component]
pub fn CodeBlock(
    #[prop(into)] code: String,
    #[prop(optional)] label: Option<&'static str>,
) -> impl IntoView {
    view! {
        <figure class="min-w-0">
            {label.map(|l| view! { <figcaption class="mb-1 text-xs text-zinc-400">{l}</figcaption> })}
            <pre
                tabindex="0"
                class="overflow-x-auto rounded-md border border-zinc-800 bg-zinc-950 p-3 font-mono text-xs leading-relaxed text-zinc-200"
            >
                <code>{code}</code>
            </pre>
        </figure>
    }
}
