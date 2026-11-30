use leptos::prelude::*;

/// A piece of a log line: plain text, or the value of the named parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub param: Option<String>,
}

fn is_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// Splits `text` into segments, marking the first whole-word occurrence of each parameter value.
/// Longer values win when two would overlap. Values that do not occur are ignored.
pub fn split_params(text: &str, params: &[(String, String)]) -> Vec<Segment> {
    let mut order: Vec<&(String, String)> = params.iter().filter(|(_, v)| !v.is_empty()).collect();
    order.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));

    let mut hits: Vec<(usize, usize, &str)> = Vec::new();
    for (name, value) in order {
        let found = text.match_indices(value.as_str()).find(|(start, _)| {
            let end = start + value.len();
            let free = hits.iter().all(|&(s, e, _)| end <= s || *start >= e);
            free && !is_word(text[..*start].chars().next_back())
                && !is_word(text[end..].chars().next())
        });
        if let Some((start, _)) = found {
            hits.push((start, start + value.len(), name));
        }
    }
    hits.sort_unstable_by_key(|&(s, _, _)| s);

    let mut out = Vec::new();
    let mut at = 0;
    for (s, e, name) in hits {
        if s > at {
            out.push(Segment {
                text: text[at..s].to_owned(),
                param: None,
            });
        }
        out.push(Segment {
            text: text[s..e].to_owned(),
            param: Some(name.to_owned()),
        });
        at = e;
    }
    if at < text.len() {
        out.push(Segment {
            text: text[at..].to_owned(),
            param: None,
        });
    }
    out
}

/// One log line in monospace with its parameter values highlighted. Log text is attacker
/// controlled, so it is only ever rendered as text nodes.
///
/// Pass `segments` when the caller already knows where each param sits (e.g. from the
/// template); otherwise the first whole-word occurrence of each value in `params` is marked.
#[component]
pub fn LogLine(
    #[prop(into)] text: String,
    #[prop(optional)] params: Vec<(String, String)>,
    #[prop(optional)] segments: Option<Vec<Segment>>,
) -> impl IntoView {
    let segments = segments.unwrap_or_else(|| split_params(&text, &params));
    view! {
        <code class="block whitespace-pre-wrap break-all font-mono text-xs leading-relaxed text-zinc-200">
            {segments
                .into_iter()
                .map(|seg| match seg.param {
                    Some(name) => {
                        view! {
                            <mark class="rounded bg-cyan-950 px-0.5 text-cyan-200" title=name>
                                {seg.text}
                            </mark>
                        }
                            .into_any()
                    }
                    None => seg.text.into_any(),
                })
                .collect_view()}
        </code>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn marked(segs: &[Segment]) -> Vec<(&str, &str)> {
        segs.iter()
            .filter_map(|s| s.param.as_deref().map(|n| (n, s.text.as_str())))
            .collect()
    }

    #[test]
    fn marks_params_in_order_and_keeps_all_text() {
        let line = "Failed password for root from 203.0.113.9 port 52144 ssh2";
        let segs = split_params(
            line,
            &p(&[
                ("port", "52144"),
                ("src_ip", "203.0.113.9"),
                ("user", "root"),
            ]),
        );
        assert_eq!(
            segs.iter().map(|s| s.text.as_str()).collect::<String>(),
            line
        );
        assert_eq!(
            marked(&segs),
            [
                ("user", "root"),
                ("src_ip", "203.0.113.9"),
                ("port", "52144")
            ]
        );
    }

    #[test]
    fn ignores_partial_words_and_missing_values() {
        let segs = split_params(
            "port 22 and 220",
            &p(&[("p", "22"), ("x", "nope"), ("e", "")]),
        );
        assert_eq!(marked(&segs), [("p", "22")]);
        assert_eq!(segs[1].text, "22");
        assert_eq!(segs.last().unwrap().text, " and 220");
    }

    #[test]
    fn longer_value_wins_overlap() {
        let segs = split_params("user admin2 admin", &p(&[("a", "admin"), ("b", "admin2")]));
        assert_eq!(marked(&segs), [("b", "admin2"), ("a", "admin")]);
    }

    #[test]
    fn handles_multibyte_text() {
        let segs = split_params("é user=ü done", &p(&[("u", "ü")]));
        assert_eq!(marked(&segs), [("u", "ü")]);
        assert_eq!(
            segs.iter().map(|s| s.text.as_str()).collect::<String>(),
            "é user=ü done"
        );
    }
}
