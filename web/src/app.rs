use leptos::prelude::*;
use leptos_router::{
    components::{Route, Router, Routes},
    path,
};

use crate::{layout::Layout, pages::*};

#[component]
pub fn App() -> impl IntoView {
    crate::api::provide_live();
    view! {
        <Router>
            <Layout>
                <Routes fallback=|| view! { <p class="text-zinc-400">"Page not found."</p> }>
                    <Route path=path!("/") view=overview::Page />
                    <Route path=path!("/live") view=live::Page />
                    <Route path=path!("/sources") view=sources::Page />
                    <Route path=path!("/templates") view=templates::Page />
                    <Route path=path!("/ask") view=ask::Page />
                    <Route path=path!("/incidents") view=incidents::Page />
                    <Route path=path!("/benchmarks") view=benchmarks::Page />
                </Routes>
            </Layout>
        </Router>
    }
}
