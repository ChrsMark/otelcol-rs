use crate::{datapoint_count, Metrics, Processor};
use serde::Deserialize;
use std::time::Duration;

#[derive(Debug, Deserialize, Clone)]
#[serde(default)]
pub struct BatchConfig {
    /// Flush interval, e.g. "200ms", "1s". Upstream default: 200ms.
    pub timeout: String,
    /// Flush when this many data points are buffered. Upstream default: 8192.
    pub send_batch_size: usize,
}

impl Default for BatchConfig {
    fn default() -> Self {
        Self { timeout: "200ms".into(), send_batch_size: 8192 }
    }
}

pub struct Batch {
    cfg: BatchConfig,
    timeout: Duration,
    buf: Metrics,
    points: usize,
}

impl Batch {
    pub fn new(cfg: BatchConfig) -> anyhow::Result<Self> {
        let timeout = crate::config::parse_duration(&cfg.timeout)?;
        Ok(Self { cfg, timeout, buf: Vec::new(), points: 0 })
    }
}

impl Processor for Batch {
    fn process(&mut self, data: Metrics) -> Metrics {
        self.points += datapoint_count(&data);
        self.buf.extend(data);
        if self.cfg.send_batch_size > 0 && self.points >= self.cfg.send_batch_size {
            return self.flush();
        }
        Vec::new()
    }
    fn flush(&mut self) -> Metrics {
        self.points = 0;
        std::mem::take(&mut self.buf)
    }
    fn flush_interval(&self) -> Option<Duration> {
        Some(self.timeout)
    }
}
