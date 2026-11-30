use leptos::prelude::*;

/// Grey pulsing block shown while data loads. Size it with Tailwind classes, e.g. `"h-4 w-24"`.
#[component]
pub fn Skeleton(#[prop(default = "h-4 w-full")] class: &'static str) -> impl IntoView {
    view! { <div aria-hidden="true" class=format!("animate-pulse motion-reduce:animate-none rounded bg-zinc-800 {class}")></div> }
}
