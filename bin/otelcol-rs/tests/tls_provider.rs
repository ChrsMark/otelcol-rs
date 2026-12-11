//! Regression: kube (aws-lc-rs) and reqwest (rustls) must resolve to exactly one rustls crypto
//! provider, otherwise the binary panics on startup ("Could not automatically determine the
//! process-level CryptoProvider") as soon as any TLS client is built.

#[test]
fn single_rustls_crypto_provider() {
    // Panics if zero or more than one provider feature is enabled in the dependency graph.
    let _ = rustls::ClientConfig::builder();
}
