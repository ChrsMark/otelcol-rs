//! OTLP/HTTP (protobuf) metrics exporter, upstream `otlphttp`-shaped config.
//! Works against any OTLP/HTTP endpoint, e.g. Prometheus `/api/v1/otlp`.

use anyhow::{bail, Context};
use async_trait::async_trait;
use flate2::{write::GzEncoder, Compression};
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use otelcol_core::{config::parse_duration, Exporter, Metrics};
use prost::Message;
use serde::Deserialize;
use std::{collections::BTreeMap, io::Write, time::Duration};
use tracing::warn;

#[derive(Debug, Deserialize, Clone)]
#[serde(default)]
pub struct OtlpHttpConfig {
    /// Base endpoint; `/v1/metrics` is appended unless `metrics_endpoint` is set.
    pub endpoint: String,
    pub metrics_endpoint: Option<String>,
    pub headers: BTreeMap<String, String>,
    /// "gzip" (default upstream) or "none".
    pub compression: String,
    pub timeout: String,
    pub retry_on_failure: Retry,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(default)]
pub struct Retry {
    pub enabled: bool,
    pub initial_interval: String,
    pub max_interval: String,
    pub max_elapsed_time: String,
}

impl Default for Retry {
    fn default() -> Self {
        Self { enabled: true, initial_interval: "5s".into(), max_interval: "30s".into(), max_elapsed_time: "300s".into() }
    }
}

impl Default for OtlpHttpConfig {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            metrics_endpoint: None,
            headers: BTreeMap::new(),
            compression: "gzip".into(),
            timeout: "10s".into(),
            retry_on_failure: Retry::default(),
        }
    }
}

pub struct OtlpHttpExporter {
    client: reqwest::Client,
    url: String,
    headers: BTreeMap<String, String>,
    gzip: bool,
    retry: Retry,
}

impl OtlpHttpExporter {
    pub fn new(cfg: OtlpHttpConfig) -> anyhow::Result<Self> {
        let url = match (&cfg.metrics_endpoint, cfg.endpoint.as_str()) {
            (Some(u), _) => u.clone(),
            (None, "") => bail!("otlphttp: endpoint is required"),
            (None, e) => format!("{}/v1/metrics", e.trim_end_matches('/')),
        };
        let client = reqwest::Client::builder().timeout(parse_duration(&cfg.timeout)?).build()?;
        Ok(Self { client, url, headers: cfg.headers, gzip: cfg.compression == "gzip", retry: cfg.retry_on_failure })
    }

    pub fn from_value(v: Option<&serde_yaml::Value>) -> anyhow::Result<Self> {
        let cfg: OtlpHttpConfig = match v {
            Some(v) => serde_yaml::from_value(v.clone()).context("otlphttp config")?,
            None => OtlpHttpConfig::default(),
        };
        Self::new(cfg)
    }

    fn encode(&self, data: Metrics) -> anyhow::Result<Vec<u8>> {
        let body = ExportMetricsServiceRequest { resource_metrics: data }.encode_to_vec();
        if !self.gzip {
            return Ok(body);
        }
        let mut enc = GzEncoder::new(Vec::with_capacity(body.len() / 4), Compression::fast());
        enc.write_all(&body)?;
        Ok(enc.finish()?)
    }

    async fn send_once(&self, body: Vec<u8>) -> Result<(), (bool, anyhow::Error)> {
        let mut req = self.client.post(&self.url).header("Content-Type", "application/x-protobuf");
        if self.gzip {
            req = req.header("Content-Encoding", "gzip");
        }
        for (k, v) in &self.headers {
            req = req.header(k, v);
        }
        let resp = req.body(body).send().await.map_err(|e| (true, e.into()))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let text = resp.text().await.unwrap_or_default();
        // 429/502/503/504 and 5xx are retryable; other 4xx are permanent.
        let retryable = status.is_server_error() || status.as_u16() == 429;
        Err((retryable, anyhow::anyhow!("status {status}: {}", text.chars().take(200).collect::<String>())))
    }
}

#[async_trait]
impl Exporter for OtlpHttpExporter {
    async fn export(&self, data: Metrics) -> anyhow::Result<()> {
        let body = self.encode(data)?;
        let (mut delay, max_delay, max_elapsed) = (
            parse_duration(&self.retry.initial_interval)?,
            parse_duration(&self.retry.max_interval)?,
            parse_duration(&self.retry.max_elapsed_time)?,
        );
        let start = std::time::Instant::now();
        loop {
            match self.send_once(body.clone()).await {
                Ok(()) => return Ok(()),
                Err((retryable, e)) => {
                    if !retryable || !self.retry.enabled || start.elapsed() + delay > max_elapsed {
                        return Err(e);
                    }
                    warn!(error = %e, retry_in = ?delay, "export failed, retrying");
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(max_delay).max(Duration::from_millis(1));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_building() {
        let e = OtlpHttpExporter::new(OtlpHttpConfig { endpoint: "http://p:9090/api/v1/otlp/".into(), ..Default::default() }).unwrap();
        assert_eq!(e.url, "http://p:9090/api/v1/otlp/v1/metrics");
        assert!(OtlpHttpExporter::new(OtlpHttpConfig::default()).is_err());
    }

    #[test]
    fn encodes_gzip_roundtrip() {
        let e = OtlpHttpExporter::new(OtlpHttpConfig { endpoint: "http://x".into(), ..Default::default() }).unwrap();
        let gz = e.encode(vec![Default::default()]).unwrap();
        assert_eq!(&gz[..2], &[0x1f, 0x8b]);
    }

    /// End-to-end: export to a local HTTP listener and decode what it received.
    #[tokio::test]
    async fn posts_gzip_protobuf() {
        use flate2::read::GzDecoder;
        use std::io::Read;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let (head_end, content_len) = loop {
                let n = sock.read(&mut tmp).await.unwrap();
                buf.extend_from_slice(&tmp[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                    let cl = head.lines().find_map(|l| l.strip_prefix("content-length: ")).unwrap().trim().parse::<usize>().unwrap();
                    break (i + 4, cl);
                }
            };
            while buf.len() < head_end + content_len {
                let n = sock.read(&mut tmp).await.unwrap();
                buf.extend_from_slice(&tmp[..n]);
            }
            sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await.unwrap();
            (String::from_utf8_lossy(&buf[..head_end]).to_string(), buf[head_end..head_end + content_len].to_vec())
        });

        let e = OtlpHttpExporter::new(OtlpHttpConfig { endpoint: format!("http://{addr}/api/v1/otlp"), ..Default::default() }).unwrap();
        let rm = otelcol_core::synthetic::build_batch(3, 1);
        e.export(rm.clone()).await.unwrap();

        let (head, body) = server.await.unwrap();
        assert!(head.starts_with("POST /api/v1/otlp/v1/metrics "), "{head}");
        let lower = head.to_lowercase();
        assert!(lower.contains("content-type: application/x-protobuf"));
        assert!(lower.contains("content-encoding: gzip"));
        let mut raw = Vec::new();
        GzDecoder::new(&body[..]).read_to_end(&mut raw).unwrap();
        let req = ExportMetricsServiceRequest::decode(&raw[..]).unwrap();
        assert_eq!(req.resource_metrics, rm);
    }
}
