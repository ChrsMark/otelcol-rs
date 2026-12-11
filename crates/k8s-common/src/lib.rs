//! Shared Kubernetes helpers: client construction (in-cluster or kubeconfig).

pub mod image;
pub mod quantity;

use anyhow::Context;

/// Builds a client from the in-cluster service account, falling back to the local kubeconfig.
pub async fn client() -> anyhow::Result<kube::Client> {
    let cfg = kube::Config::infer().await.context("inferring kubernetes client config")?;
    kube::Client::try_from(cfg).context("building kubernetes client")
}
