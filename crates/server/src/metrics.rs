// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! Hand-rolled Prometheus text exposition — the metric set the design spec
//! lists: request counts, latency histogram, worker-queue depth, 503 count,
//! plus build info.
//!
//! Zero dependencies, zero knobs. `iiif_build_info` joined that set when
//! versioned artifacts started shipping: once a release can be pulled by tag,
//! "which build is actually running?" has to be answerable from monitoring
//! rather than by shelling into a container that has no shell.

use core::{
    fmt::{self, Display, Write as _},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

/// Upper bounds (seconds) of the latency histogram buckets, plus +Inf.
const BUCKETS: [f64; 10] = [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 10.0];

/// Process-lifetime counters. All relaxed: metrics never synchronize
/// anything.
#[derive(Debug, Default)]
#[expect(
    clippy::module_name_repetitions,
    reason = "`metrics::Metrics` is the registry itself; `metrics::Registry` \
              would name a Prometheus concept this type is not, and the \
              crate calls it `Metrics` throughout."
)]
pub struct Metrics {
    /// info.json requests served, whichever API version.
    requests_info: AtomicU64,
    /// Image requests served, whichever API version.
    requests_image: AtomicU64,
    /// Everything else: health, metrics, redirects, unroutable paths.
    requests_other: AtomicU64,
    /// Responses with a 2xx status.
    responses_2xx: AtomicU64,
    /// Responses with a 3xx status.
    responses_3xx: AtomicU64,
    /// Responses with a 4xx status.
    responses_4xx: AtomicU64,
    /// Responses with a 5xx status.
    responses_5xx: AtomicU64,
    /// Requests refused by the admission bound, counted separately from
    /// the 5xx total so backpressure stays distinguishable from failure.
    overload_503: AtomicU64,
    /// Observations per bound in [`BUCKETS`], each counted once, in the
    /// first bucket that holds it.
    latency_buckets: [AtomicU64; BUCKETS.len()],
    /// Observations past the last bound: only `+Inf` holds them.
    latency_overflow: AtomicU64,
    /// Total observed latency in microseconds — the histogram's `_sum`.
    latency_sum_micros: AtomicU64,
}

/// Which request family a hit belongs to, for the counter labels.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Family {
    /// info.json requests.
    Info,
    /// Image (pixel) requests.
    Image,
    /// Everything else (health, favicon, errors).
    Other,
}

/// Write one metric: what it is, and each of its samples, by the suffix and the
/// labels that follow its name. Its name is given once, for every line.
#[expect(
    clippy::let_underscore_must_use,
    reason = "the discarded `fmt::Result`s are `writeln!` into a `String`, \
              which cannot fail — `drop()` is refused there in turn, because \
              `fmt::Result` is `Copy` and dropping it is a no-op \
              (`dropping_copy_types`, measured)."
)]
fn write_metric<L, V>(
    out: &mut String,
    name: &str,
    kind: &str,
    help: &str,
    samples: impl IntoIterator<Item = (L, V)>,
) where
    L: Display,
    V: Display,
{
    let _: fmt::Result = writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}");
    for (labels, value) in samples {
        let _: fmt::Result = writeln!(out, "{name}{labels} {value}");
    }
}

impl Metrics {
    /// Record one finished request in its family's counters/histogram.
    #[inline]
    pub fn observe(&self, family: Family, status: u16, elapsed: Duration) {
        match family {
            Family::Info => &self.requests_info,
            Family::Image => &self.requests_image,
            Family::Other => &self.requests_other,
        }
        .fetch_add(1, Ordering::Relaxed);
        match status {
            200..=299 => &self.responses_2xx,
            300..=399 => &self.responses_3xx,
            400..=499 => &self.responses_4xx,
            _ => &self.responses_5xx,
        }
        .fetch_add(1, Ordering::Relaxed);
        if status == 503 {
            self.overload_503.fetch_add(1, Ordering::Relaxed);
        }
        let seconds = elapsed.as_secs_f64();
        BUCKETS
            .iter()
            .zip(&self.latency_buckets)
            .find(|&(&bound, _)| seconds <= bound)
            .map_or(&self.latency_overflow, |(_, bucket)| bucket)
            .fetch_add(1, Ordering::Relaxed);
        let micros = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        self.latency_sum_micros.fetch_add(micros, Ordering::Relaxed);
    }

    /// The samples of the latency histogram, each by what follows its name.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "the cumulative counts only ever add counters that already \
                  fit u64."
    )]
    fn latency_samples(&self) -> Vec<(String, String)> {
        let mut cumulative = 0_u64;
        let mut samples = Vec::new();
        for (bound, bucket) in BUCKETS.iter().zip(&self.latency_buckets) {
            cumulative += bucket.load(Ordering::Relaxed);
            samples.push((format!("_bucket{{le=\"{bound}\"}}"), cumulative.to_string()));
        }
        // Every observation is in `+Inf`, so that bucket is the count too.
        cumulative += self.latency_overflow.load(Ordering::Relaxed);
        let sum = Duration::from_micros(self.latency_sum_micros.load(Ordering::Relaxed));
        samples.extend([
            ("_bucket{le=\"+Inf\"}".to_owned(), cumulative.to_string()),
            (
                "_sum".to_owned(),
                format!("{}.{:06}", sum.as_secs(), sum.subsec_micros()),
            ),
            ("_count".to_owned(), cumulative.to_string()),
        ]);
        samples
    }

    /// Render the Prometheus text format. `in_flight` and `queued` are
    /// point-in-time gauges the caller derives from its semaphores.
    #[must_use = "this only reads the counters: none is reset, and the text is not sent"]
    #[inline]
    pub fn render(&self, in_flight: usize, queued: usize) -> String {
        let mut out = String::with_capacity(2048);
        let read = |(labels, counter): (&'static str, &AtomicU64)| {
            (labels, counter.load(Ordering::Relaxed))
        };
        // Build metadata as the conventional info-gauge: identity lives in the
        // labels, the value is always 1.
        write_metric(
            &mut out,
            "iiif_build_info",
            "gauge",
            "Build identity of the running binary; the value is always 1.",
            [(
                format!(
                    "{{version=\"{}\",revision=\"{}\"}}",
                    crate::VERSION,
                    crate::REVISION
                ),
                1_u8,
            )],
        );
        write_metric(
            &mut out,
            "iiif_requests_total",
            "counter",
            "Requests received, by endpoint family.",
            [
                ("{family=\"info\"}", &self.requests_info),
                ("{family=\"image\"}", &self.requests_image),
                ("{family=\"other\"}", &self.requests_other),
            ]
            .map(read),
        );
        write_metric(
            &mut out,
            "iiif_responses_total",
            "counter",
            "Responses sent, by status class.",
            [
                ("{class=\"2xx\"}", &self.responses_2xx),
                ("{class=\"3xx\"}", &self.responses_3xx),
                ("{class=\"4xx\"}", &self.responses_4xx),
                ("{class=\"5xx\"}", &self.responses_5xx),
            ]
            .map(read),
        );
        write_metric(
            &mut out,
            "iiif_overload_total",
            "counter",
            "Requests shed with 503.",
            [("", self.overload_503.load(Ordering::Relaxed))],
        );
        write_metric(
            &mut out,
            "iiif_request_duration_seconds",
            "histogram",
            "Request latency.",
            self.latency_samples(),
        );
        write_metric(
            &mut out,
            "iiif_decode_in_flight",
            "gauge",
            "Decodes currently executing.",
            [("", in_flight)],
        );
        write_metric(
            &mut out,
            "iiif_decode_queued",
            "gauge",
            "Requests admitted and waiting for a worker.",
            [("", queued)],
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use core::time::Duration;

    use super::{Family, Metrics};

    #[test]
    fn every_observation_lands_in_its_own_counters() {
        let metrics = Metrics::default();
        for (family, status, micros) in [
            // A latency equal to a bound belongs to that bound's bucket.
            (Family::Info, 200, 5_000),
            (Family::Info, 304, 5_001),
            (Family::Image, 200, 700_000),
            (Family::Image, 299, 700_000),
            (Family::Image, 503, 2_500_000),
            (Family::Image, 500, 9_000_000),
            (Family::Other, 303, 20),
            (Family::Other, 399, 30),
            (Family::Other, 400, 40),
            (Family::Other, 404, 50),
            (Family::Other, 405, 60),
            (Family::Other, 499, 10_000_001),
        ] {
            metrics.observe(family, status, Duration::from_micros(micros));
        }
        let text = metrics.render(3, 7);
        let samples: Vec<&str> = text
            .lines()
            .filter(|line| !line.starts_with('#') && !line.starts_with("iiif_build_info"))
            .collect();
        assert_eq!(
            samples,
            [
                "iiif_requests_total{family=\"info\"} 2",
                "iiif_requests_total{family=\"image\"} 4",
                "iiif_requests_total{family=\"other\"} 6",
                "iiif_responses_total{class=\"2xx\"} 3",
                "iiif_responses_total{class=\"3xx\"} 3",
                "iiif_responses_total{class=\"4xx\"} 4",
                "iiif_responses_total{class=\"5xx\"} 2",
                "iiif_overload_total 1",
                "iiif_request_duration_seconds_bucket{le=\"0.005\"} 6",
                "iiif_request_duration_seconds_bucket{le=\"0.01\"} 7",
                "iiif_request_duration_seconds_bucket{le=\"0.025\"} 7",
                "iiif_request_duration_seconds_bucket{le=\"0.05\"} 7",
                "iiif_request_duration_seconds_bucket{le=\"0.1\"} 7",
                "iiif_request_duration_seconds_bucket{le=\"0.25\"} 7",
                "iiif_request_duration_seconds_bucket{le=\"0.5\"} 7",
                "iiif_request_duration_seconds_bucket{le=\"1\"} 9",
                "iiif_request_duration_seconds_bucket{le=\"2.5\"} 10",
                "iiif_request_duration_seconds_bucket{le=\"10\"} 11",
                "iiif_request_duration_seconds_bucket{le=\"+Inf\"} 12",
                "iiif_request_duration_seconds_sum 22.910202",
                "iiif_request_duration_seconds_count 12",
                "iiif_decode_in_flight 3",
                "iiif_decode_queued 7",
            ]
        );
    }
}
