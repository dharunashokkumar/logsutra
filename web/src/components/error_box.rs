use leptos::prelude::*;

#[component]
pub fn ErrorBox(message: String) -> impl IntoView {
    view! {
        <div class="rounded-lg border border-red-900 bg-red-950 p-4 text-sm text-red-200">{message}</div>
    }
}
