//! Synthetic receiver for smoke tests: emits a gauge with N series on an interval.

use crate::{config::parse_duration, metrics_pb as pb, Metrics, Receiver};
use anyhow::Context;
use async_trait::async_trait;
use opentelemetry_proto::tonic::common::v1::{any_value::Value, AnyValue, KeyValue};
use opentelemetry_proto::tonic::resource::v1::Resource;
use serde::Deserialize;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Deserialize, Clone)]
#[serde(default)]
pub struct SyntheticConfig {
    pub collection_interval: String,
    pub series: usize,
}

impl Default for SyntheticConfig {
    fn default() -> Self {
        Self { collection_interval: "10s".into(), series: 10 }
    }
}

pub struct Synthetic(SyntheticConfig);

impl Synthetic {
    pub fn from_value(v: Option<&serde_yaml::Value>) -> anyhow::Result<Self> {
        let cfg = match v {
            Some(v) => serde_yaml::from_value(v.clone()).context("synthetic config")?,
            None => SyntheticConfig::default(),
        };
        Ok(Self(cfg))
    }
}

fn kv(k: &str, v: &str) -> KeyValue {
    KeyValue { key: k.into(), value: Some(AnyValue { value: Some(Value::StringValue(v.into())) }), ..Default::default() }
}

pub fn build_batch(series: usize, tick: u64) -> Metrics {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
    let points = (0..series)
        .map(|i| pb::NumberDataPoint {
            attributes: vec![kv("series", &i.to_string())],
            time_unix_nano: now,
            value: Some(pb::number_data_point::Value::AsDouble((tick + i as u64) as f64)),
            ..Default::default()
        })
        .collect();
    vec![pb::ResourceMetrics {
        resource: Some(Resource { attributes: vec![kv("service.name", "otelcol-rs-synthetic")], ..Default::default() }),
        scope_metrics: vec![pb::ScopeMetrics {
            metrics: vec![pb::Metric {
                name: "synthetic.gauge".into(),
                unit: "1".into(),
                data: Some(pb::metric::Data::Gauge(pb::Gauge { data_points: points })),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    }]
}

#[async_trait]
impl Receiver for Synthetic {
    async fn run(self: Box<Self>, out: mpsc::Sender<Metrics>, shutdown: CancellationToken) -> anyhow::Result<()> {
        let mut t = tokio::time::interval(parse_duration(&self.0.collection_interval)?);
        let mut n = 0u64;
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => return Ok(()),
                _ = t.tick() => {
                    n += 1;
                    if out.send(build_batch(self.0.series, n)).await.is_err() { return Ok(()); }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn batch_has_series() {
        let b = super::build_batch(7, 1);
        assert_eq!(crate::datapoint_count(&b), 7);
    }
}
