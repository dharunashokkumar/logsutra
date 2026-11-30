use leptos::prelude::*;

use super::{ErrorBox, Skeleton};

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
        None => view! {
            <div role="status" class="flex flex-col gap-2">
                <span class="sr-only">"Loading"</span>
                <Skeleton class="h-4 w-2/3" />
                <Skeleton class="h-4 w-1/2" />
                <Skeleton class="h-4 w-3/5" />
            </div>
        }
        .into_any(),
        Some(Err(e)) => view! { <ErrorBox message=e /> }.into_any(),
        Some(Ok(v)) => render(v).into_any(),
    }
}
