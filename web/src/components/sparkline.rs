use leptos::prelude::*;

/// SVG `points` for a polyline that fills a `width` x `height` box, oldest value on the left.
/// Non-finite values count as the minimum. Fewer than two values give an empty string.
pub fn sparkline_points(values: &[f64], width: f64, height: f64) -> String {
    if values.len() < 2 {
        return String::new();
    }
    let finite = values.iter().copied().filter(|v| v.is_finite());
    let min = finite.clone().fold(f64::INFINITY, f64::min);
    let max = finite.fold(f64::NEG_INFINITY, f64::max);
    // `max - min` can overflow to infinity for extreme values; treat that like a flat line.
    let (min, range) = if min.is_finite() && max > min && (max - min).is_finite() {
        (min, max - min)
    } else {
        (0.0, 0.0)
    };
    let pad = 1.0;
    let usable = height - 2.0 * pad;
    let step = width / (values.len() - 1) as f64;
    values
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let share = if range > 0.0 && v.is_finite() {
                (v - min) / range
            } else if range > 0.0 {
                0.0
            } else {
                0.5
            };
            format!("{:.1},{:.1}", i as f64 * step, pad + usable * (1.0 - share))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Tiny line chart, e.g. lines/sec over the last 60 points.
#[component]
pub fn Sparkline(
    values: Vec<f64>,
    /// Read out by screen readers, e.g. "Lines per second, last 60 seconds".
    #[prop(into)]
    label: String,
    #[prop(default = 160.0)] width: f64,
    #[prop(default = 40.0)] height: f64,
) -> impl IntoView {
    let points = sparkline_points(&values, width, height);
    view! {
        <svg
            role="img"
            aria-label=label
            viewBox=format!("0 0 {width} {height}")
            width=width
            height=height
            class="overflow-visible text-cyan-400"
        >
            <polyline
                points=points
                fill="none"
                stroke="currentColor"
                stroke-width="1.5"
                stroke-linejoin="round"
                stroke-linecap="round"
                vector-effect="non-scaling-stroke"
            ></polyline>
        </svg>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_the_box() {
        assert_eq!(
            sparkline_points(&[0.0, 5.0, 10.0], 100.0, 12.0),
            "0.0,11.0 50.0,6.0 100.0,1.0"
        );
    }

    #[test]
    fn flat_and_short_series() {
        assert_eq!(
            sparkline_points(&[3.0, 3.0], 10.0, 10.0),
            "0.0,5.0 10.0,5.0"
        );
        assert_eq!(sparkline_points(&[3.0], 10.0, 10.0), "");
        assert_eq!(sparkline_points(&[], 10.0, 10.0), "");
    }

    #[test]
    fn extreme_range_does_not_produce_nan() {
        assert_eq!(
            sparkline_points(&[-f64::MAX, f64::MAX], 2.0, 12.0),
            "0.0,6.0 2.0,6.0"
        );
    }

    #[test]
    fn non_finite_is_minimum() {
        assert_eq!(
            sparkline_points(&[f64::NAN, 2.0, 4.0], 2.0, 12.0),
            "0.0,11.0 1.0,11.0 2.0,1.0"
        );
    }
}
