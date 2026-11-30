//! Minimal blocking HTTP GET used to refresh the filter lists (ureq + Windows schannel via native-tls).

use std::io::Read;
use std::time::Duration;

use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

pub(crate) const USER_AGENT: &str = "Pelagic/1.0";

/// Downloads `url`, reading at most `limit` bytes (more than that is returned as-is, truncated to `limit`, so the
/// caller can tell a too-big body by its length). Errors are returned as text.
pub(crate) fn get(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    let mut resp = agent
        .get(url)
        .header("User-Agent", USER_AGENT)
        .call()
        .map_err(|e| e.to_string())?;
    let mut data = Vec::new();
    resp.body_mut()
        .with_config()
        .reader()
        .take(limit)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    Ok(data)
}
