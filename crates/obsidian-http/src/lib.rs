//! Shared certificate roots and redirect policy. Credentials and network
//! settings belong to the individual client, never to this builder.
mod key;
pub use key::ApiKeyFile;

pub fn client() -> Result<reqwest::ClientBuilder, &'static str> {
    // The slim reader image does not require a system CA bundle.
    let tls = rustls::ClientConfig::builder_with_provider(
        rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .map_err(|_| "Cannot initialize HTTPS")?
    .with_root_certificates(rustls::RootCertStore::from_iter(
        webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
    ))
    .with_no_client_auth();
    Ok(reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never()))
}
