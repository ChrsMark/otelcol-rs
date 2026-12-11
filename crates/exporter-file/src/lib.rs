//! `file` exporter: appends one OTLP/JSON `ExportMetricsServiceRequest` per line, like the
//! upstream file exporter. `path: stdout` writes to the process stdout. Used for correctness
//! comparison against the upstream collector.

use anyhow::{bail, Context};
use async_trait::async_trait;
use opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest;
use otelcol_core::{Exporter, Metrics};
use serde::Deserialize;
use std::io::Write;
use std::sync::Mutex;

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub path: String,
}

pub struct FileExporter {
    out: Mutex<Box<dyn Write + Send>>,
}

impl FileExporter {
    pub fn from_value(v: Option<&serde_yaml::Value>) -> anyhow::Result<Self> {
        let cfg: Config = match v {
            Some(v) => serde_yaml::from_value(v.clone()).context("file exporter config")?,
            None => bail!("file exporter: path is required"),
        };
        Self::new(&cfg.path)
    }

    pub fn new(path: &str) -> anyhow::Result<Self> {
        let out: Box<dyn Write + Send> = match path {
            "" => bail!("file exporter: path is required"),
            "stdout" => Box::new(std::io::stdout()),
            p => Box::new(std::io::BufWriter::new(
                std::fs::OpenOptions::new().create(true).append(true).open(p).with_context(|| format!("opening {p}"))?,
            )),
        };
        Ok(Self { out: Mutex::new(out) })
    }
}

#[async_trait]
impl Exporter for FileExporter {
    async fn export(&self, data: Metrics) -> anyhow::Result<()> {
        let mut line = serde_json::to_vec(&ExportMetricsServiceRequest { resource_metrics: data })?;
        line.push(b'\n');
        let mut out = self.out.lock().unwrap();
        out.write_all(&line)?;
        out.flush()?;
        Ok(())
    }

    async fn shutdown(&self) {
        let _ = self.out.lock().unwrap().flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn writes_json_lines() {
        let dir = std::env::temp_dir().join(format!("otelcol-rs-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("out.jsonl");
        let e = FileExporter::new(path.to_str().unwrap()).unwrap();
        let rm = otelcol_core::synthetic::build_batch(2, 1);
        e.export(rm.clone()).await.unwrap();
        e.export(rm).await.unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2);
        let v: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(v["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0]["name"], "synthetic.gauge");
        std::fs::remove_file(&path).unwrap();
    }
}
