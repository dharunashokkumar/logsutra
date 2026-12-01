//! Accuracy against LogHub ground truth (Zhu et al.): on the `Content` column, so headers play no
//! part, with default Drain parameters for every file.

use std::{collections::HashMap, path::Path};

use anyhow::Context;
use sutra_core::{
    drain::{Drain, DrainConfig},
    mask::mask,
};
use sutra_types::AccuracyRow;

pub const SETS: [&str; 4] = ["Apache", "OpenSSH", "Hadoop", "Zookeeper"];

/// `Content`, `EventId` and `EventTemplate` of every row.
pub fn rows(dir: &Path, set: &str) -> anyhow::Result<Vec<(String, String, String)>> {
    let path = dir.join(format!("{set}_2k.log_structured.csv"));
    let mut reader = csv::Reader::from_path(&path).with_context(|| path.display().to_string())?;
    let headers = reader.headers()?.clone();
    let column = |name: &str| {
        let at = headers.iter().position(|h| h == name);
        at.with_context(|| format!("{}: no {name} column", path.display()))
    };
    let (content, event, template) = (
        column("Content")?,
        column("EventId")?,
        column("EventTemplate")?,
    );
    reader
        .records()
        .map(|r| {
            let r = r?;
            let cell = |i: usize| r.get(i).unwrap_or_default().to_owned();
            Ok((cell(content), cell(event), cell(template)))
        })
        .collect()
}

pub fn accuracy(dir: &Path) -> anyhow::Result<Vec<AccuracyRow>> {
    SETS.iter()
        .map(|set| {
            let rows = rows(dir, set)?;
            let mut drain = Drain::new("eval", DrainConfig::default());
            let matches: Vec<_> = rows.iter().map(|(c, ..)| drain.insert(&mask(c))).collect();
            // Templates generalize as lines arrive: a line has the final one of its group.
            let last: HashMap<&str, &str> = matches
                .iter()
                .map(|m| (m.template_id.as_str(), m.template.as_str()))
                .collect();
            let ours: Vec<_> = matches
                .iter()
                .map(|m| {
                    (
                        m.template_id.clone(),
                        last[m.template_id.as_str()].to_owned(),
                    )
                })
                .collect();
            let truth: Vec<_> = rows
                .iter()
                .map(|(_, e, t)| (e.clone(), t.clone()))
                .collect();
            Ok(AccuracyRow {
                dataset: (*set).to_owned(),
                lines: rows.len() as u64,
                grouping_accuracy: grouping_accuracy(&ours, &truth),
                parsing_accuracy: parsing_accuracy(&ours, &truth),
            })
        })
        .collect()
}

type Parsed = (String, String);

/// Share of lines whose group holds exactly the lines of their ground-truth group.
fn grouping_accuracy(ours: &[Parsed], truth: &[Parsed]) -> f64 {
    fn groups(list: &[Parsed]) -> HashMap<&str, Vec<usize>> {
        let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, (id, _)) in list.iter().enumerate() {
            groups.entry(id).or_default().push(i);
        }
        groups
    }
    let (found, real) = (groups(ours), groups(truth));
    let right: usize = found
        .values()
        .filter(|lines| real[truth[lines[0]].0.as_str()] == **lines)
        .map(Vec::len)
        .sum();
    right as f64 / ours.len() as f64
}

/// Share of lines whose template is the ground truth, after `normalize`.
fn parsing_accuracy(ours: &[Parsed], truth: &[Parsed]) -> f64 {
    let same = |(a, b): &(&Parsed, &Parsed)| normalize(&a.1) == normalize(&b.1);
    ours.iter().zip(truth).filter(same).count() as f64 / ours.len() as f64
}

/// Ground truth differs from file to file in whitespace and in how it writes one value with parts,
/// such as an address with a port. Both sides lose that: blanks are single, and `<*>` directly
/// after `<*>`, or joined to it by one of `.:/,`, is one `<*>`.
fn normalize(template: &str) -> String {
    const SLOT: &str = "<*>";
    let mut text = template.split_whitespace().collect::<Vec<_>>().join(" ");
    loop {
        let mut next = text.replace("<*><*>", SLOT);
        for joint in ['.', ':', '/', ','] {
            next = next.replace(&format!("{SLOT}{joint}{SLOT}"), SLOT);
        }
        if next == text {
            return text;
        }
        text = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(ours: &[(&str, &str)], truth: &[(&str, &str)]) -> (f64, f64) {
        let own = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(id, t)| (id.to_string(), t.to_string()))
                .collect()
        };
        let (ours, truth) = (own(ours), own(truth));
        (
            grouping_accuracy(&ours, &truth),
            parsing_accuracy(&ours, &truth),
        )
    }

    #[test]
    fn identical_parsing_is_perfect() {
        let t = [("a", "x <*>"), ("a", "x <*>"), ("b", "y")];
        assert_eq!(score(&t, &t), (1.0, 1.0));
    }

    #[test]
    fn a_group_counts_only_if_it_holds_exactly_the_same_lines() {
        let truth = [("a", "x"), ("a", "x"), ("b", "y"), ("b", "y")];
        // `a` is split, `b` is whole.
        let split = [("1", "x"), ("2", "x"), ("3", "y"), ("3", "y")];
        assert_eq!(score(&split, &truth), (0.5, 1.0));
        // All in one.
        let merged = [("1", "x"); 4];
        assert_eq!(score(&merged, &truth), (0.0, 0.5));
    }

    #[test]
    fn templates_are_compared_after_the_same_normalization() {
        for (a, b) in [
            ("x  y ", "x y"),
            ("a <*><*> b", "a <*> b"),
            ("at <*>:<*>", "at <*>"),
            ("at <*>.<*>.<*>", "at <*>"),
            ("p <*>/<*>", "p <*>"),
        ] {
            assert_eq!(normalize(a), normalize(b), "{a} {b}");
        }
        for (a, b) in [
            // Two params are not one, and literals stay literal.
            ("a <*> <*>", "a <*>"),
            ("a <*> b", "a x b"),
            ("a <*>ms", "a <*>"),
            ("A", "a"),
        ] {
            assert_ne!(normalize(a), normalize(b), "{a} {b}");
        }
    }
}
