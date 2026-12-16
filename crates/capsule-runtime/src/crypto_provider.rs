//! The process-wide rustls crypto provider.

/// Installs rustls's ring provider as the process default, so every TLS client in the process
/// (a capsule's outbound HTTPS, the inference gateway's upstream, `mur`'s own HTTP client)
/// uses ring.
///
/// Call it at the start of `main` in every binary that links this crate and can reach TLS,
/// before any TLS use. Without it rustls chooses the default from its crate features, and panics
/// on the first TLS connection when those features name more than one provider, which any
/// dependency in the build can cause. A second call does nothing.
pub fn install_process_default() {
    // An `Err` means a default is already installed; only this function installs one.
    let _ = rustls::crypto::ring::default_provider().install_default();
}
