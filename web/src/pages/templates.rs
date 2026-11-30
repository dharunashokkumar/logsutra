use leptos::prelude::*;

use crate::{
    api,
    components::{Table, Title, loaded},
};

#[component]
pub fn Page() -> impl IntoView {
    let templates = LocalResource::new(api::templates);
    view! {
        <Title text="Templates" />
        {loaded(
            templates,
            |all| {
                let rows = all.into_iter().map(|t| vec![t.id, t.template, t.count.to_string()]).collect();
                view! { <Table head=vec!["Id", "Template", "Count"] rows=rows /> }
            },
        )}
    }
}
