use leptos::prelude::*;

use crate::{
    api,
    components::{Table, Title, loaded},
};

#[component]
pub fn Page() -> impl IntoView {
    let incidents = LocalResource::new(api::incidents);
    view! {
        <Title text="Incidents" />
        {loaded(
            incidents,
            |all| {
                let rows = all
                    .into_iter()
                    .map(|i| {
                        let title = i.summary.map_or_else(|| "Summary pending".into(), |s| s.title);
                        vec![i.id, i.source, format!("{:?}", i.status), title]
                    })
                    .collect();
                view! { <Table head=vec!["Id", "Source", "Status", "Summary"] rows=rows /> }
            },
        )}
    }
}
