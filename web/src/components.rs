//! Component kit. Phase 0 has only what the placeholder pages need; V1 builds the rest.

use leptos::prelude::*;

#[component]
pub fn Title(text: &'static str) -> impl IntoView {
    view! { <h1 class="mb-4 text-xl font-semibold">{text}</h1> }
}

#[component]
pub fn Card(children: Children) -> impl IntoView {
    view! { <div class="rounded-lg border border-zinc-800 bg-zinc-900 p-4">{children()}</div> }
}

#[component]
pub fn Kpi(label: &'static str, value: String) -> impl IntoView {
    view! {
        <Card>
            <div class="text-xs text-zinc-400">{label}</div>
            <div class="mt-1 font-mono text-2xl text-cyan-300">{value}</div>
        </Card>
    }
}

#[component]
pub fn ErrorBox(message: String) -> impl IntoView {
    view! {
        <div class="rounded-lg border border-red-900 bg-red-950 p-4 text-sm text-red-200">{message}</div>
    }
}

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

/// Plain table used by the placeholder pages.
#[component]
pub fn Table(head: Vec<&'static str>, rows: Vec<Vec<String>>) -> impl IntoView {
    let empty = rows.is_empty();
    view! {
        <Card>
            <table class="w-full text-left text-sm">
                <thead class="text-xs text-zinc-400">
                    <tr>{head.into_iter().map(|h| view! { <th class="pb-2 pr-4">{h}</th> }).collect_view()}</tr>
                </thead>
                <tbody class="font-mono text-xs">
                    {rows
                        .into_iter()
                        .map(|r| {
                            view! {
                                <tr class="border-t border-zinc-800">
                                    {r.into_iter().map(|c| view! { <td class="py-2 pr-4">{c}</td> }).collect_view()}
                                </tr>
                            }
                        })
                        .collect_view()}
                </tbody>
            </table>
            <Show when=move || empty><p class="text-sm text-zinc-500">"Nothing here yet."</p></Show>
        </Card>
    }
}
