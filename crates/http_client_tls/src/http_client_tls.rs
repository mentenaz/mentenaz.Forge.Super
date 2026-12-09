use std::sync::OnceLock;

use rustls::ClientConfig;
#[cfg(not(target_os = "android"))]
use rustls_platform_verifier::ConfigVerifierExt;

static TLS_CONFIG: OnceLock<rustls::ClientConfig> = OnceLock::new();

fn config_with_roots(roots: rustls::RootCertStore) -> ClientConfig {
    ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth()
}

fn webpki_fallback() -> ClientConfig {
    config_with_roots(rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    })
}

/// Reads the device's trusted CA certificates directly from the filesystem.
///
/// `rustls-platform-verifier`'s Android path calls back into the JVM through
/// `ndk-context`, which nothing in this app registers, so it is skipped here
/// rather than risk it failing in an unknown way. These are the two
/// locations Android keeps its trusted roots: the newer, updatable one
/// first, the pre-Android-14 fallback second. Returns `None` only if neither
/// yields a single usable certificate, so the caller can fall back further.
#[cfg(target_os = "android")]
fn android_root_store() -> Option<rustls::RootCertStore> {
    let mut store = rustls::RootCertStore::empty();
    let mut found_any = false;

    for dir in [
        "/apex/com.android.conscrypt/cacerts",
        "/system/etc/security/cacerts",
    ] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(pem) = std::fs::read(entry.path()) else {
                continue;
            };
            let mut reader = std::io::Cursor::new(pem);
            for cert in rustls_pemfile::certs(&mut reader).flatten() {
                if store.add(cert).is_ok() {
                    found_any = true;
                }
            }
        }
        if found_any {
            break;
        }
    }

    found_any.then_some(store)
}

pub fn tls_config() -> ClientConfig {
    TLS_CONFIG
        .get_or_init(|| {
            // rustls uses the `aws_lc_rs` provider by default
            // This only errors if the default provider has already
            // been installed. We can ignore this `Result`.
            rustls::crypto::aws_lc_rs::default_provider()
                .install_default()
                .ok();

            #[cfg(target_os = "android")]
            {
                android_root_store().map(config_with_roots).unwrap_or_else(|| {
                    log::error!(
                        "found no Android system CA certificates, falling back to bundled webpki roots"
                    );
                    webpki_fallback()
                })
            }

            #[cfg(not(target_os = "android"))]
            {
                ClientConfig::with_platform_verifier().unwrap_or_else(|error| {
                    log::error!(
                        "failed to load platform TLS certificate verifier, falling back to bundled webpki roots: {error}"
                    );
                    webpki_fallback()
                })
            }
        })
        .clone()
}
