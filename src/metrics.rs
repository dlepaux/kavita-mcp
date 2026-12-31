//! The eight counters of what went wrong, and what each tool call came to. Every series exists from
//! start-up at 0, so the first failure is an `increase()` the alert rules can see.

use std::time::Duration;

use prometheus::{
    Encoder, HistogramOpts, HistogramVec, IntCounterVec, Opts, Registry, TextEncoder,
};

pub const KAVITA_FAILURES: &str = "kavita_mcp_kavita_failures_total";
pub const REQUEST_FAILURES: &str = "kavita_mcp_request_failures_total";
pub const AUTH_FAILURES: &str = "kavita_mcp_auth_failures_total";
pub const SEARCH_SKIPPED: &str = "kavita_mcp_search_skipped_total";
pub const SEND_SKIPPED: &str = "kavita_mcp_send_skipped_total";
pub const LANGUAGE_SKIPPED: &str = "kavita_mcp_language_skipped_total";
pub const SENT: &str = "kavita_mcp_sent_total";
pub const STATE_FAILURES: &str = "kavita_mcp_state_failures_total";
pub const TOOL_CALLS: &str = "kavita_mcp_tool_calls_total";
pub const TOOL_SECONDS: &str = "kavita_mcp_tool_duration_seconds";
pub const TOOL_BYTES: &str = "kavita_mcp_tool_answer_bytes";

/// Each tool and what a call to it can come to. No alert reads these: `failed` and `incomplete` are
/// counted again, by cause, in the counters below, which have the rules. `found_more` is a page that
/// says there are others, `close` a search where no book matches every word, and `incomplete` an
/// answer that says some series could not be read. A send is one call for several books: `sent` is all of
/// them, `partial` some, and with none sent the outcome is the gravest one among them.
const TOOLS: [(&str, &[&str]); 2] = [
    (
        "search_library",
        &[
            "found",
            "found_more",
            "close",
            "not_found",
            "incomplete",
            "failed",
        ],
    ),
    (
        "send_to_kindle",
        &[
            "sent",
            "partial",
            "declined",
            "unanswered",
            "already_sent",
            "no_kindle",
            "unknown_handle",
            "which_kindle",
            "format",
            "too_large",
            "cannot_ask",
            "bad_count",
            "not_tried",
            "maybe_sent",
            "failed",
        ],
    ),
];

/// sent and send_skipped count books, not calls. send_skipped is user outcomes, not worth an alert;
/// search_skipped is worth one, because a drop means Kavita and the configured grant disagree.
/// language_skipped is a person answered in their profile's language instead of the one the model named:
/// rare, and each one is a language this build could add.
/// sent is the only success counter: without it a send Kavita accepted is invisible next to the skips
/// and faults. Its kind is the destination, never the person: identity stays out of every label.
const COUNTERS: [(&str, &str, &[&str]); 8] = [
    (
        KAVITA_FAILURES,
        "Kavita calls that failed",
        &[
            "unreachable",
            "http_5xx",
            "key_rejected",
            "kavita_refused",
            "email_off",
        ],
    ),
    (
        REQUEST_FAILURES,
        "send_to_kindle calls that could not ask",
        &["elicitation_unsupported"],
    ),
    (AUTH_FAILURES, "Refused bearers on /mcp", &["mcp_token"]),
    (
        SEARCH_SKIPPED,
        "Search results dropped by the configured library check",
        &["library_not_granted"],
    ),
    (
        SEND_SKIPPED,
        "Books send_to_kindle did not send, by user outcome",
        &[
            "unknown_handle",
            "no_kindle",
            "format",
            "too_large",
            "already_sent",
            "declined",
            "unanswered",
            "not_tried",
        ],
    ),
    (
        LANGUAGE_SKIPPED,
        "Tool calls whose named language this build has no locale for, so the profile's was used",
        &["unsupported_language"],
    ),
    (
        SENT,
        "Books Kavita accepted to send, by destination",
        &["kindle"],
    ),
    (
        STATE_FAILURES,
        "Reads and writes of the server's own state that failed, so past sends are or would be forgotten",
        &["sent_file"],
    ),
];

pub struct Metrics {
    registry: Registry,
    counters: Vec<(&'static str, IntCounterVec)>,
    calls: IntCounterVec,
    seconds: HistogramVec,
    bytes: HistogramVec,
}

/// The three series of the tools, each of them at 0 from the start.
fn tool_series(registry: &Registry) -> (IntCounterVec, HistogramVec, HistogramVec) {
    let calls = IntCounterVec::new(
        Opts::new(TOOL_CALLS, "Tool calls answered, by what they came to"),
        &["tool", "outcome"],
    )
    .expect("static counter definition is valid");
    let histogram = |name: &str, help: &str, buckets: &[f64]| {
        let opts = HistogramOpts::new(name, help).buckets(buckets.to_vec());
        HistogramVec::new(opts, &["tool"]).expect("static histogram definition is valid")
    };
    let seconds = histogram(
        TOOL_SECONDS,
        "Time a tool call took, without the wait for the person's confirmation",
        &[0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0],
    );
    let bytes = histogram(
        TOOL_BYTES,
        "Size of the text a tool call answered",
        &[256.0, 1024.0, 4096.0, 16384.0, 65536.0],
    );
    for (tool, outcomes) in TOOLS {
        for outcome in outcomes {
            calls.with_label_values(&[tool, *outcome]);
        }
        seconds.with_label_values(&[tool]);
        bytes.with_label_values(&[tool]);
    }
    for collector in [&seconds, &bytes] {
        registry
            .register(Box::new(collector.clone()))
            .expect("each histogram is registered once");
    }
    registry
        .register(Box::new(calls.clone()))
        .expect("each counter is registered once");
    (calls, seconds, bytes)
}

impl Metrics {
    #[must_use]
    pub fn new() -> Self {
        let registry = Registry::new();
        let counters = COUNTERS
            .iter()
            .map(|(name, help, kinds)| {
                let vec = IntCounterVec::new(Opts::new(*name, *help), &["kind"])
                    .expect("static counter definition is valid");
                registry
                    .register(Box::new(vec.clone()))
                    .expect("each counter is registered once");
                for kind in *kinds {
                    vec.with_label_values(&[*kind]);
                }
                (*name, vec)
            })
            .collect();
        let (calls, seconds, bytes) = tool_series(&registry);
        Self {
            registry,
            counters,
            calls,
            seconds,
            bytes,
        }
    }

    /// `kind` must be one of the counter's declared kinds: an undeclared one would make a series that
    /// no alert and no pre-registration knows about. Debug builds and tests panic on it.
    pub fn inc(&self, counter: &str, kind: &str) {
        debug_assert!(
            COUNTERS
                .iter()
                .any(|(n, _, kinds)| *n == counter && kinds.contains(&kind)),
            "undeclared counter kind {counter}{{{kind}}}"
        );
        if let Some((_, vec)) = self.counters.iter().find(|(n, _)| *n == counter) {
            vec.with_label_values(&[kind]).inc();
        }
    }

    /// One answered call. Like `inc`, only for a tool and an outcome declared above.
    pub fn answered(&self, tool: &str, outcome: &str, bytes: usize, took: Duration) {
        debug_assert!(
            TOOLS
                .iter()
                .any(|(t, outcomes)| *t == tool && outcomes.contains(&outcome)),
            "undeclared outcome {tool}{{{outcome}}}"
        );
        self.calls.with_label_values(&[tool, outcome]).inc();
        self.seconds
            .with_label_values(&[tool])
            .observe(took.as_secs_f64());
        #[allow(clippy::cast_precision_loss)] // an answer is far below 2^52 bytes
        self.bytes.with_label_values(&[tool]).observe(bytes as f64);
    }

    #[must_use]
    pub fn render(&self) -> String {
        let mut out = Vec::new();
        TextEncoder::new()
            .encode(&self.registry.gather(), &mut out)
            .expect("text encoding of counters cannot fail");
        String::from_utf8(out).expect("the text format is UTF-8")
    }
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_declared_series_exists_at_zero_from_start() {
        let text = Metrics::new().render();
        for (name, _, kinds) in COUNTERS {
            for kind in kinds {
                let line = format!("{name}{{kind=\"{kind}\"}} 0");
                assert!(text.contains(&line), "missing {line}");
            }
        }
        assert_eq!(COUNTERS.iter().map(|c| c.2.len()).sum::<usize>(), 19);
    }

    #[test]
    fn every_outcome_of_every_tool_starts_at_zero() {
        let render = Metrics::new().render();
        for (tool, outcomes) in TOOLS {
            for outcome in outcomes {
                let series = format!("{TOOL_CALLS}{{outcome=\"{outcome}\",tool=\"{tool}\"}} 0");
                assert!(render.contains(&series), "{series}");
            }
            for name in [TOOL_SECONDS, TOOL_BYTES] {
                let series = format!("{name}_count{{tool=\"{tool}\"}} 0");
                assert!(render.contains(&series), "{series}");
            }
        }
    }

    #[test]
    fn inc_counts_one() {
        let m = Metrics::new();
        m.inc(SEND_SKIPPED, "declined");
        assert!(m
            .render()
            .contains("kavita_mcp_send_skipped_total{kind=\"declined\"} 1"));
    }

    #[test]
    #[should_panic(expected = "undeclared")]
    fn an_undeclared_kind_panics_in_tests() {
        Metrics::new().inc(SEND_SKIPPED, "made_up");
    }
}
