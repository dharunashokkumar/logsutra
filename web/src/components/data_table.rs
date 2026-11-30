use leptos::prelude::*;

use super::Card;

/// One column of a [`DataTable`]. Numeric columns are right-aligned with tabular digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Column {
    pub label: &'static str,
    pub numeric: bool,
}

impl Column {
    pub const fn text(label: &'static str) -> Self {
        Self {
            label,
            numeric: false,
        }
    }

    pub const fn num(label: &'static str) -> Self {
        Self {
            label,
            numeric: true,
        }
    }

    fn align(self) -> &'static str {
        if self.numeric {
            "text-right tabular-nums"
        } else {
            "text-left"
        }
    }
}

/// Table whose cells can be any view (badges, log lines, links). Wide tables scroll inside
/// the card, so the page itself never scrolls sideways.
#[component]
pub fn DataTable(
    columns: Vec<Column>,
    rows: Vec<Vec<AnyView>>,
    /// Names the table for screen readers.
    label: &'static str,
    #[prop(default = "Nothing here yet.")] empty: &'static str,
) -> impl IntoView {
    let is_empty = rows.is_empty();
    let head = columns
        .iter()
        .map(|c| {
            view! {
                <th scope="col" class=format!("pb-2 pr-4 font-medium {}", c.align())>
                    {c.label}
                </th>
            }
        })
        .collect_view();
    let body = rows
        .into_iter()
        .map(|row| {
            let cells = row
                .into_iter()
                .enumerate()
                .map(|(i, cell)| {
                    let align = columns.get(i).map_or("text-left", |c| c.align());
                    view! { <td class=format!("py-2 pr-4 align-top {align}")>{cell}</td> }
                })
                .collect_view();
            view! { <tr class="border-t border-zinc-800 hover:bg-zinc-800/40">{cells}</tr> }
        })
        .collect_view();
    view! {
        <Card>
            <div class="overflow-x-auto" tabindex="0" role="region" aria-label=label>
                <table class="w-full text-sm">
                    <caption class="sr-only">{label}</caption>
                    <thead class="text-xs text-zinc-400">
                        <tr>{head}</tr>
                    </thead>
                    <tbody>{body}</tbody>
                </table>
            </div>
            {is_empty.then(|| view! { <p class="py-6 text-center text-sm text-zinc-400">{empty}</p> })}
        </Card>
    }
}
