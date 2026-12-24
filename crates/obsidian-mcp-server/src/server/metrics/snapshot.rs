use obsidian_cache::{CacheError, ResultCache};
use obsidian_search::{ImageProgress, IndexStatus};
use obsidian_sync::Observation;
use prometheus::{IntCounter, IntGauge, Opts, Registry, Result};
use std::time::SystemTime;

pub(super) struct Samples<'a> {
    registry: &'a Registry,
    vault: Option<&'a str>,
}

impl Samples<'_> {
    fn opts(&self, name: &str, help: &str) -> Opts {
        let opts = Opts::new(format!("obsidian_mcp_{name}"), help);
        match self.vault {
            Some(id) => opts.const_label("vault", id),
            None => opts,
        }
    }

    fn gauge(&self, name: &str, help: &str, value: i64) -> Result<()> {
        let metric = IntGauge::with_opts(self.opts(name, help))?;
        metric.set(value);
        self.registry.register(Box::new(metric))
    }

    fn counter(&self, name: &str, help: &str, value: u64) -> Result<()> {
        let metric = IntCounter::with_opts(self.opts(name, help))?;
        metric.inc_by(value);
        self.registry.register(Box::new(metric))
    }

    pub(super) fn vault(
        registry: &Registry,
        id: &str,
        index: &IndexStatus,
        images: &ImageProgress,
        videos: &obsidian_search::VideoProgress,
        sync: &Observation,
        ready: bool,
    ) -> Result<()> {
        let s = Samples {
            registry,
            vault: Some(id),
        };
        s.gauge("vault_ready", "Reader can serve this vault.", ready.into())?;
        s.gauge(
            "index_stale",
            "Latest scan incomplete or stalled.",
            index.stale().into(),
        )?;
        s.gauge(
            "index_scan_failures",
            "Failures in the latest scan.",
            index.failures as i64,
        )?;
        s.gauge(
            "indexed_pages",
            "Indexed Markdown notes.",
            index.markdown_notes as i64,
        )?;
        s.gauge(
            "indexed_files",
            "Indexed UTF-8 files including Markdown.",
            index.eligible_files as i64,
        )?;
        if let Some(time) = index.last_complete_scan_at {
            s.gauge(
                "index_last_success_timestamp_seconds",
                "Unix time of the last complete scan.",
                seconds(time),
            )?;
        }
        let state = IntGauge::with_opts(
            s.opts("sync_state", "Latest observed Sync state.")
                .const_label("state", sync.state),
        )?;
        state.set(1);
        registry.register(Box::new(state))?;
        if let Some(time) = sync.last_success_at {
            s.gauge(
                "sync_last_success_timestamp_seconds",
                "Unix time of last observed Sync success.",
                time.as_second(),
            )?;
        }
        s.gauge(
            "video_metadata_enabled",
            "Automatic video metadata enabled.",
            videos.enabled.into(),
        )?;
        for (state, count) in [
            ("ready", videos.ready),
            ("failed", videos.failed),
            ("unavailable", videos.unavailable),
            ("pending", videos.pending),
        ] {
            let gauge = IntGauge::with_opts(
                s.opts(
                    "video_metadata_videos",
                    "Distinct video IDs by lookup state.",
                )
                .const_label("state", state),
            )?;
            gauge.set(count as i64);
            registry.register(Box::new(gauge))?;
        }
        s.counter(
            "video_cache_hits_total",
            "Video metadata cache hits.",
            videos.cache_hits,
        )?;
        s.counter(
            "video_provider_attempts_total",
            "Video metadata API requests.",
            videos.provider_attempts,
        )?;
        let analysis = &videos.analysis;
        s.gauge(
            "video_analysis_enabled",
            "Automatic video analysis enabled.",
            analysis.enabled.into(),
        )?;
        for (state, count) in [
            ("ready", analysis.ready),
            ("pending", analysis.pending),
            ("skipped", analysis.skipped),
            ("deferred", analysis.deferred),
            ("failed", analysis.failed),
        ] {
            let gauge = IntGauge::with_opts(
                s.opts(
                    "video_analysis_videos",
                    "Distinct videos by analysis state.",
                )
                .const_label("state", state),
            )?;
            gauge.set(count as i64);
            registry.register(Box::new(gauge))?;
        }
        s.counter(
            "video_analysis_cache_hits_total",
            "Video analysis cache hits.",
            analysis.cache_hits,
        )?;
        s.counter(
            "video_analysis_provider_attempts_total",
            "Video analysis API requests.",
            analysis.provider_attempts,
        )?;
        s.counter(
            "video_analysis_tokens_total",
            "Total tokens reported by the video analysis provider.",
            analysis.total_tokens,
        )?;
        s.gauge(
            "image_analysis_enabled",
            "Automatic image analysis enabled.",
            index.image_analysis.into(),
        )?;
        s.gauge(
            "image_references",
            "Image embeds including repeated references.",
            index.image_references as i64,
        )?;
        for (state, count) in [
            ("completed", index.image_descriptions),
            ("pending", images.pending),
            ("failed", images.failed),
            ("skipped", images.skipped),
        ] {
            let metric = IntGauge::with_opts(
                s.opts("image_analysis_embeds", "Current embeds by analysis state.")
                    .const_label("state", state),
            )?;
            metric.set(count as i64);
            registry.register(Box::new(metric))?;
        }
        s.gauge(
            "image_analysis_failed_permanently",
            "Subset of failed image embeds with no scheduled retry.",
            images.failed_permanently as i64,
        )?;
        if let Some(time) = images.next_retry {
            s.gauge(
                "image_next_retry_timestamp_seconds",
                "Unix time of earliest scheduled retry.",
                seconds(time),
            )?;
        }
        let work = index.image_activity;
        s.counter(
            "image_cache_hits_total",
            "Image descriptions and input rejections reused from cache.",
            work.cache_hits,
        )?;
        s.counter(
            "image_provider_attempts_total",
            "Image provider calls attempted by the worker.",
            work.provider_attempts,
        )?;
        s.counter(
            "image_provider_errors_total",
            "Image provider calls returning errors.",
            work.provider_errors,
        )
    }

    pub(super) fn redis(registry: &Registry) -> Result<()> {
        let s = Samples {
            registry,
            vault: None,
        };
        let stats = ResultCache::configured().and_then(|cache| cache.stats());
        if matches!(stats, Err(CacheError::Disabled)) {
            return Ok(());
        }
        s.gauge(
            "redis_up",
            "Redis statistics available.",
            stats.is_ok().into(),
        )?;
        let Ok(stats) = stats else { return Ok(()) };
        s.gauge(
            "redis_memory_used_bytes",
            "Redis allocated memory.",
            stats.memory as i64,
        )?;
        s.gauge(
            "redis_memory_max_bytes",
            "Redis configured memory limit.",
            stats.max_memory as i64,
        )?;
        s.gauge(
            "redis_keys",
            "Keys including reservations.",
            stats.keys as i64,
        )?;
        s.gauge(
            "redis_connected_clients",
            "Connected Redis clients including this collector.",
            stats.clients as i64,
        )?;
        s.gauge(
            "redis_aof_last_write_ok",
            "Last Redis append-only file write succeeded.",
            stats.aof_write_ok.into(),
        )?;
        s.counter(
            "redis_commands_processed_total",
            "Commands processed by Redis.",
            stats.commands,
        )?;
        s.counter(
            "redis_keyspace_hits_total",
            "Redis keyspace hits across all commands.",
            stats.hits,
        )?;
        s.counter(
            "redis_keyspace_misses_total",
            "Redis keyspace misses across all commands.",
            stats.misses,
        )?;
        s.counter(
            "redis_evicted_keys_total",
            "Keys evicted by Redis.",
            stats.evictions,
        )
    }
}

fn seconds(time: SystemTime) -> i64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
