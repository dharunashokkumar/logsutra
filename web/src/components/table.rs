use leptos::prelude::*;

use super::Card;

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
            <Show when=move || empty><p class="text-sm text-zinc-400">"Nothing here yet."</p></Show>
        </Card>
    }
}
