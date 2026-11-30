use leptos::prelude::*;

use super::ErrorBox;

/// Loading and error states around a fetched value.
pub fn loaded<T, V>(
    res: LocalResource<Result<T, String>>,
    render: impl Fn(T) -> V + Copy + Send + 'static,
) -> impl IntoView
where
    T: Clone + 'static,
    V: IntoView + 'static,
{
    move || match res.get() {
        None => view! { <p class="animate-pulse text-zinc-500">"Loading"</p> }.into_any(),
        Some(Err(e)) => view! { <ErrorBox message=e /> }.into_any(),
        Some(Ok(v)) => render(v).into_any(),
    }
}
