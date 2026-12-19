//! Tool measurements live for the reader lifetime. Other series are snapshots
//! so a missing observation or unavailable Redis never repeats stale values.
mod snapshot;

use std::{collections::BTreeMap, sync::Arc, time::Instant};

use super::Server;
use prometheus::{HistogramOpts, HistogramVec, IntCounterVec, Opts, Registry, TextEncoder};
use serde_json::Value;
use snapshot::Samples;

pub(super) struct Metrics {
    ids: BTreeMap<String, String>,
    calls: IntCounterVec,
    latency: HistogramVec,
}

pub(super) struct Call<'a> {
    metrics: &'a Metrics,
    tool: &'a str,
    vault: &'a str,
    start: Instant,
}

impl Metrics {
    pub(super) fn begin<'a>(&'a self, tool: &'a str, vault: Option<&Value>) -> Call<'a> {
        // Only names from the router and configured vaults are eligible labels.
        let vault = match vault {
            None | Some(Value::Null) => "global",
            Some(value) => value
                .as_str()
                .and_then(|v| self.ids.get(v))
                .map_or("unknown", String::as_str),
        };
        Call {
            metrics: self,
            tool,
            vault,
            start: Instant::now(),
        }
    }
}

impl Call<'_> {
    pub(super) fn finish(self, ok: bool) {
        self.metrics
            .latency
            .with_label_values(&[self.tool])
            .observe(self.start.elapsed().as_secs_f64());
        self.metrics
            .calls
            .with_label_values(&[self.tool, self.vault, if ok { "success" } else { "error" }])
            .inc();
    }
}

impl Server {
    pub fn with_metrics(mut self) -> prometheus::Result<Self> {
        let ids = self
            .vaults
            .keys()
            .enumerate()
            .map(|(i, v)| (v.clone(), (i + 1).to_string()))
            .collect();
        self.metrics = Some(Arc::new(Metrics {
            ids,
            calls: IntCounterVec::new(
                Opts::new(
                    "obsidian_mcp_tool_calls_total",
                    "Completed MCP tool calls by outcome and requested scope.",
                ),
                &["tool", "vault", "result"],
            )?,
            latency: HistogramVec::new(
                HistogramOpts::new(
                    "obsidian_mcp_tool_duration_seconds",
                    "Time spent dispatching and running a tool.",
                )
                .buckets(vec![
                    0.0001, 0.0005, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1., 5., 10.,
                ]),
                &["tool"],
            )?,
        }));
        Ok(self)
    }

    /// May block on the status directory and local Unix socket.
    pub fn metrics_text(&self) -> Option<String> {
        let metrics = self.metrics.as_ref()?;
        let registry = Registry::new();
        registry.register(Box::new(metrics.calls.clone())).ok()?;
        registry.register(Box::new(metrics.latency.clone())).ok()?;
        for (name, id) in &metrics.ids {
            let (status, progress) = self.search.sync_progress(name).ok()?;
            let report = self.sync_status.observe(name);
            let ready = Self::data_ready(&status, self.headless.contains(name), &report);
            let videos = self.search.video_progress(name).ok()?;
            Samples::vault(&registry, id, &status, &progress, &videos, &report, ready).ok()?;
        }
        Samples::redis(&registry).ok()?;
        TextEncoder::new().encode_to_string(&registry.gather()).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use obsidian_vaults::Vaults;
    use std::fs;

    #[test]
    fn optional_snapshot_separates_notes_files_and_safe_scopes_across_sessions() {
        let root = tempfile::tempdir().unwrap();
        let names = vec!["PrivateA".to_owned(), "PrivateB".to_owned()];
        for name in &names {
            let dir = root.path().join(name);
            fs::create_dir_all(dir.join(".obsidian")).unwrap();
            fs::write(dir.join("Private.md"), "![](Private.png)").unwrap();
            fs::write(dir.join("Private.txt"), "Private").unwrap();
        }
        let server = Server::new(Vaults::new(names).unwrap().mount(root.path()).unwrap()).unwrap();
        assert!(server.metrics_text().is_none());
        let server = server.with_metrics().unwrap();
        let session = server.clone();
        let metrics = session.metrics.as_ref().unwrap();
        metrics
            .begin("read_file", Some(&Value::from("PrivateB")))
            .finish(true);
        metrics
            .begin("read_file", Some(&Value::from("PrivateC")))
            .finish(false);
        let text = server.metrics_text().unwrap();
        assert!(!text.contains("Private"));
        assert!(text.contains(r#"obsidian_mcp_indexed_pages{vault="1"} 1"#));
        assert!(text.contains(r#"obsidian_mcp_indexed_files{vault="2"} 2"#));
        assert!(text.contains(r#"obsidian_mcp_image_references{vault="1"} 1"#));
        assert!(text.contains(
            r#"obsidian_mcp_tool_calls_total{result="success",tool="read_file",vault="2"} 1"#
        ));
        assert!(text.contains(
            r#"obsidian_mcp_tool_calls_total{result="error",tool="read_file",vault="unknown"} 1"#
        ));
        assert!(text.contains(r#"obsidian_mcp_tool_duration_seconds_count{tool="read_file"} 2"#));
    }
}
