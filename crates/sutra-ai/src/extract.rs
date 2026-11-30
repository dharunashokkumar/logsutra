//! Models wrap JSON in code fences or surround it with prose. Pull out exactly one object.

use serde_json::Value;

use crate::AiError;

/// The single JSON object in a model reply. Zero objects, or two or more, is an error.
pub fn extract_json(text: &str) -> Result<Value, AiError> {
    let mut found = Vec::new();
    let mut first_error = None;
    for candidate in top_level_braces(text) {
        match serde_json::from_str::<Value>(candidate) {
            Ok(v @ Value::Object(_)) => found.push(v),
            Ok(_) => {}
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    match found.len() {
        1 => Ok(found.pop().expect("one element")),
        0 => Err(AiError::BadResponse(match first_error {
            Some(e) => format!("invalid JSON object: {e}"),
            None => "no JSON object in the reply".into(),
        })),
        n => Err(AiError::BadResponse(format!(
            "expected one JSON object, found {n}"
        ))),
    }
}

/// Balanced `{...}` spans at depth 0. Braces inside JSON strings are skipped.
fn top_level_braces(text: &str) -> Vec<&str> {
    let mut spans = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    let (mut in_string, mut escaped) = (false, false);
    for (i, c) in text.char_indices() {
        if depth > 0 && in_string {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => in_string = false,
                _ => {}
            }
            continue;
        }
        match c {
            '{' => {
                if depth == 0 {
                    start = i;
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    spans.push(&text[start..=i]);
                }
            }
            '"' if depth > 0 => in_string = true,
            _ => {}
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_object() {
        assert_eq!(extract_json(r#"{"a":1}"#).unwrap(), json!({"a": 1}));
    }

    #[test]
    fn code_fence_and_prose() {
        let text = "Sure! Here it is:\n```json\n{\"a\": {\"b\": [1, 2]}}\n```\nLet me know.";
        assert_eq!(extract_json(text).unwrap(), json!({"a": {"b": [1, 2]}}));
    }

    #[test]
    fn braces_and_quotes_inside_strings() {
        let text = r#"{"re": "^(?P<x>\\d{2})\" }{", "n": 1}"#;
        assert_eq!(
            extract_json(text).unwrap(),
            json!({"re": "^(?P<x>\\d{2})\" }{", "n": 1})
        );
    }

    #[test]
    fn prose_braces_are_ignored_when_one_object_is_valid() {
        let text = "Use {placeholders} like this: {\"a\": true}";
        assert_eq!(extract_json(text).unwrap(), json!({"a": true}));
    }

    #[test]
    fn two_objects_are_rejected() {
        let err = extract_json(r#"{"a":1} and also {"b":2}"#).unwrap_err();
        assert!(err.to_string().contains("found 2"), "{err}");
    }

    #[test]
    fn nothing_usable() {
        assert!(extract_json("no json here").is_err());
        assert!(extract_json("{\"a\": ").is_err());
        assert!(extract_json("[1, 2, 3]").is_err());
        assert!(extract_json("{not json}").is_err());
    }
}
