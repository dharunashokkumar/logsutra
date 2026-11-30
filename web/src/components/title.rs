use leptos::prelude::*;

#[component]
pub fn Title(text: &'static str) -> impl IntoView {
    view! { <h1 class="mb-4 text-xl font-semibold">{text}</h1> }
}
