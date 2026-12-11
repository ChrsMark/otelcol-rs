//! Core pipeline model for otelcol-rs: component traits, upstream-shaped config,
//! batch processor, and the pipeline runner.

pub mod batch;
pub mod builder;
pub mod config;
pub mod golden;
pub mod pipeline;
pub mod synthetic;

pub use opentelemetry_proto::tonic::metrics::v1 as metrics_pb;
pub use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;

use async_trait::async_trait;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// A batch of metrics grouped per resource.
pub type Metrics = Vec<metrics_pb::ResourceMetrics>;

/// Number of data points in a batch (used for batching and self-telemetry).
pub fn datapoint_count(m: &Metrics) -> usize {
    use metrics_pb::metric::Data::*;
    m.iter()
        .flat_map(|r| &r.scope_metrics)
        .flat_map(|s| &s.metrics)
        .map(|metric| match &metric.data {
            Some(Gauge(g)) => g.data_points.len(),
            Some(Sum(s)) => s.data_points.len(),
            Some(Histogram(h)) => h.data_points.len(),
            Some(ExponentialHistogram(h)) => h.data_points.len(),
            Some(Summary(s)) => s.data_points.len(),
            None => 0,
        })
        .sum()
}

#[async_trait]
pub trait Receiver: Send {
    /// Run until `shutdown` is cancelled, sending produced metrics to `out`.
    async fn run(self: Box<Self>, out: mpsc::Sender<Metrics>, shutdown: CancellationToken) -> anyhow::Result<()>;
}

pub trait Processor: Send {
    fn process(&mut self, data: Metrics) -> Metrics;
    /// Emit anything buffered (called on interval tick and on shutdown).
    fn flush(&mut self) -> Metrics {
        Vec::new()
    }
    /// If set, the runner calls `flush` at this interval.
    fn flush_interval(&self) -> Option<Duration> {
        None
    }
}

#[async_trait]
pub trait Exporter: Send + Sync {
    async fn export(&self, data: Metrics) -> anyhow::Result<()>;
    async fn shutdown(&self) {}
}
