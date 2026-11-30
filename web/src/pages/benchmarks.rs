use leptos::prelude::*;

use crate::{
    api,
    components::{Card, Table, Title, loaded},
};

#[component]
pub fn Page() -> impl IntoView {
    let bench = LocalResource::new(api::bench);
    view! {
        <Title text="Benchmarks" />
        {loaded(
            bench,
            |b| {
                if b.placeholder {
                    return view! { <Card>"Not measured yet. Run make eval bench."</Card> }.into_any();
                }
                let rows = b
                    .accuracy
                    .into_iter()
                    .map(|a| {
                        vec![
                            a.dataset,
                            format!("{:.3}", a.grouping_accuracy),
                            format!("{:.3}", a.parsing_accuracy),
                        ]
                    })
                    .collect();
                view! { <Table head=vec!["Dataset", "GA", "PA"] rows=rows /> }.into_any()
            },
        )}
    }
}
