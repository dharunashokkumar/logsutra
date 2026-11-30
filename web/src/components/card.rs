use leptos::prelude::*;

#[component]
pub fn Card(children: Children) -> impl IntoView {
    view! { <div class="rounded-lg border border-zinc-800 bg-zinc-900 p-4">{children()}</div> }
}
