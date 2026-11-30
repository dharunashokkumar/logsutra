//! The format specs shown in the fixtures compile and match their own samples.

use sutra_core::format::Format;
use sutra_types::FormatInfo;

#[test]
fn fixture_formats_match_their_samples() {
    let text = include_str!("../../../fixtures/api/formats.json");
    let formats: Vec<FormatInfo> = serde_json::from_str(text).unwrap();
    for f in formats {
        let samples = f.spec.samples.clone();
        let id = f.spec.id.clone();
        let format = Format::compile(f.spec).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert_eq!(format.match_rate(&samples), 1.0, "{id}");
    }
}
