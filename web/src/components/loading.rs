use leptos::prelude::*;

use super::Skeleton;

/// The shared loading state for list and detail pages: three skeleton lines, announced to
/// screen readers. Overview keeps its KPI-sized skeleton.
#[component]
pub fn Loading() -> impl IntoView {
    view! {
        <div role="status" class="flex flex-col gap-2">
            <span class="sr-only">"Loading"</span>
            <Skeleton class="h-4 w-2/3" />
            <Skeleton class="h-4 w-1/2" />
            <Skeleton class="h-4 w-3/5" />
        </div>
    }
}
