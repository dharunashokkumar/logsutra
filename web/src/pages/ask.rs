use leptos::prelude::*;
use leptos::task::spawn_local;
use sutra_types::AskResponse;

use crate::{
    api,
    components::{Card, ErrorBox, Title},
};

#[component]
pub fn Page() -> impl IntoView {
    let (question, set_question) = signal(String::new());
    let (answer, set_answer) = signal(None::<Result<AskResponse, String>>);
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let q = question.get_untracked();
        if !q.trim().is_empty() {
            spawn_local(async move { set_answer.set(Some(api::ask(q).await)) });
        }
    };
    view! {
        <Title text="Ask your logs" />
        <form class="mb-4 flex gap-2" on:submit=submit>
            <input
                class="flex-1 rounded border border-zinc-700 bg-zinc-900 px-3 py-2 text-sm"
                placeholder="Which IPs had the most failed SSH logins in the last 10 minutes?"
                aria-label="Question"
                prop:value=question
                on:input:target=move |ev| set_question.set(ev.target().value())
            />
            <button class="rounded bg-cyan-600 px-4 py-2 text-sm text-white" type="submit">"Ask"</button>
        </form>
        {move || {
            answer.get().map(|res| match res {
                Err(e) => view! { <ErrorBox message=e /> }.into_any(),
                Ok(a) => {
                    view! {
                        <Card>
                            <pre class="mb-2 overflow-x-auto text-xs text-cyan-300">{a.logql}</pre>
                            <p class="text-sm">{a.answer}</p>
                        </Card>
                    }
                        .into_any()
                }
            })
        }}
    }
}
