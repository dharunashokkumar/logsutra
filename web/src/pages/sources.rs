use leptos::prelude::*;

use crate::{
    api,
    components::{Table, Title, loaded},
};

#[component]
pub fn Page() -> impl IntoView {
    let sources = LocalResource::new(api::sources);
    view! {
        <Title text="Sources & Formats" />
        {loaded(
            sources,
            |all| {
                let rows = all
                    .into_iter()
                    .map(|s| {
                        let format = s.format.unwrap_or_else(|| "-".into());
                        vec![s.service, s.host, format, format!("{:?}", s.status), s.lines.to_string()]
                    })
                    .collect();
                view! { <Table head=vec!["Service", "Host", "Format", "Status", "Lines"] rows=rows /> }
            },
        )}
    }
}
