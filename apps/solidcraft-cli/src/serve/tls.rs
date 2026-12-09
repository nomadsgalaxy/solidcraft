//! TLS in serve itself (docs/solidcraft-server.md "Standalone"), for a server with nothing in
//! front of it: a certificate and key from files (read again when the file changes, so a renewal
//! by `step ca renew` or certbot needs no restart), or certificates from an ACME CA (Let's Encrypt,
//! or an internal step-ca) through the TLS-ALPN-01 challenge on serve's own port. Without either,
//! serve speaks plain HTTP for a reverse proxy in front.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ClientHello, ResolvesServerCert, ServerConfig, ServerConnection};
use rustls::sign::CertifiedKey;

/// How often the certificate file is checked for a renewal.
const RELOAD_EVERY: Duration = Duration::from_secs(60);

/// A connection: plain, or TLS.
pub enum Stream {
    Plain(TcpStream),
    Tls(Box<rustls::StreamOwned<ServerConnection, TcpStream>>),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => s.get_ref(),
        }
    }
    /// The end of the response: TLS says goodbye, then the socket's write half closes.
    pub fn finish(&mut self) {
        if let Stream::Tls(s) = self {
            s.conn.send_close_notify();
            let _ = s.flush();
        }
        let _ = self.tcp().shutdown(std::net::Shutdown::Write);
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn load(cert: &Path, key: &Path) -> Result<CertifiedKey, String> {
    let certs = CertificateDer::pem_file_iter(cert)
        .and_then(|i| i.collect::<Result<Vec<_>, _>>())
        .map_err(|e| format!("--tls-cert {}: {e}", cert.display()))?;
    if certs.is_empty() {
        return Err(format!("--tls-cert {}: no certificate in it", cert.display()));
    }
    let k = PrivateKeyDer::from_pem_file(key).map_err(|e| format!("--tls-key {}: {e}", key.display()))?;
    let signing = provider().key_provider.load_private_key(k).map_err(|e| format!("--tls-key {}: {e}", key.display()))?;
    let ck = CertifiedKey::new(certs, signing);
    ck.keys_match().map_err(|e| format!("--tls-key {} doesn't go with --tls-cert {}: {e}", key.display(), cert.display()))?;
    Ok(ck)
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// The certificate from files, read again when the certificate file changes.
#[derive(Debug)]
struct FileCerts {
    cert: PathBuf,
    key: PathBuf,
    /// The key, the certificate file's time when read, when it was last checked.
    now: Mutex<(Arc<CertifiedKey>, Option<SystemTime>, Instant)>,
}

impl ResolvesServerCert for FileCerts {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let mut now = self.now.lock().ok()?;
        if now.2.elapsed() >= RELOAD_EVERY {
            now.2 = Instant::now();
            let m = modified(&self.cert);
            if m != now.1 {
                // A half-written renewal fails to load: the old certificate stays until it's whole.
                match load(&self.cert, &self.key) {
                    Ok(k) => {
                        *now = (Arc::new(k), m, Instant::now());
                        solidcraft_engine::note!("solidcraft serve: read the renewed certificate {}", self.cert.display());
                    }
                    Err(e) => solidcraft_engine::note!("solidcraft serve: kept the old certificate: {e}"),
                }
            }
        }
        Some(now.0.clone())
    }
}

/// Built-in TLS.
pub struct Tls {
    normal: Arc<ServerConfig>,
    /// ACME's TLS-ALPN-01 answers.
    challenge: Option<Arc<ServerConfig>>,
}

fn server_config(resolver: Arc<dyn ResolvesServerCert>) -> Result<ServerConfig, String> {
    let mut c = ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    c.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(c)
}

/// The ACME settings (`--acme-*`).
pub struct Acme {
    pub domains: Vec<String>,
    /// The CA's directory URL (Let's Encrypt's unless given).
    pub directory: Option<String>,
    /// `mailto:` addresses for the CA.
    pub contact: Vec<String>,
    /// A PEM file of the roots the CA itself is reached with (an internal step-ca).
    pub ca_file: Option<String>,
    /// The account key and certificates are kept here (in `--state`).
    pub cache: PathBuf,
}

impl Tls {
    /// TLS with the certificate and key in `cert` and `key` (PEM).
    pub fn files(cert: &Path, key: &Path) -> Result<Tls, String> {
        let k = load(cert, key)?;
        let resolver = FileCerts { cert: cert.into(), key: key.into(), now: Mutex::new((Arc::new(k), modified(cert), Instant::now())) };
        Ok(Tls { normal: Arc::new(server_config(Arc::new(resolver))?), challenge: None })
    }

    /// TLS with certificates from an ACME CA, ordered and renewed on a thread of their own.
    pub fn acme(a: Acme) -> Result<Tls, String> {
        use futures_lite::StreamExt as _;
        use rustls_acme::caches::DirCache;
        if a.domains.is_empty() {
            return Err("--acme-domain: name the server (cad.example.com)".into());
        }
        std::fs::create_dir_all(&a.cache).map_err(|e| format!("{}: {e}", a.cache.display()))?;
        let mut config = rustls_acme::AcmeConfig::new(&a.domains).contact(&a.contact).cache(DirCache::new(a.cache.clone()));
        config = match &a.directory {
            Some(d) => config.directory(d),
            None => config.directory_lets_encrypt(true),
        };
        if let Some(ca) = &a.ca_file {
            let mut roots = rustls::RootCertStore::empty();
            for c in CertificateDer::pem_file_iter(ca).map_err(|e| format!("--acme-ca-file {ca}: {e}"))? {
                roots.add(c.map_err(|e| format!("--acme-ca-file {ca}: {e}"))?).map_err(|e| format!("--acme-ca-file {ca}: {e}"))?;
            }
            let client = rustls::ClientConfig::builder_with_provider(provider())
                .with_safe_default_protocol_versions()
                .map_err(|e| e.to_string())?
                .with_root_certificates(roots)
                .with_no_client_auth();
            config = config.client_tls_config(Arc::new(client));
        }
        let state = config.state();
        let normal = server_config(state.resolver())?;
        let challenge = state.challenge_rustls_config_with_provider(provider());
        let mut state = Box::pin(state);
        std::thread::Builder::new()
            .name("serve-acme".into())
            .spawn(move || {
                futures_lite::future::block_on(async {
                    while let Some(event) = state.next().await {
                        match event {
                            Ok(ok) => solidcraft_engine::note!("solidcraft serve: ACME: {ok:?}"),
                            Err(e) => solidcraft_engine::note!("solidcraft serve: ACME failed (tried again later): {e:?}"),
                        }
                    }
                });
            })
            .map_err(|e| format!("could not start the ACME thread: {e}"))?;
        Ok(Tls { normal: Arc::new(normal), challenge: Some(challenge) })
    }

    /// The TLS side of a new connection; `Ok(None)` when it was the CA checking a challenge.
    pub fn accept(&self, mut tcp: TcpStream) -> std::io::Result<Option<Stream>> {
        let mut acceptor = rustls::server::Acceptor::default();
        let accepted = loop {
            if acceptor.read_tls(&mut tcp)? == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            match acceptor.accept() {
                Ok(Some(a)) => break a,
                Ok(None) => {}
                Err((e, mut alert)) => {
                    let _ = alert.write_all(&mut tcp);
                    return Err(std::io::Error::other(e));
                }
            }
        };
        let challenge = self.challenge.as_ref().filter(|_| rustls_acme::is_tls_alpn_challenge(&accepted.client_hello()));
        let mut conn = accepted.into_connection(Arc::clone(challenge.unwrap_or(&self.normal))).map_err(|(e, _)| std::io::Error::other(e))?;
        if challenge.is_some() {
            while conn.is_handshaking() {
                conn.complete_io(&mut tcp)?;
            }
            conn.send_close_notify();
            let _ = conn.complete_io(&mut tcp);
            return Ok(None);
        }
        Ok(Some(Stream::Tls(Box::new(rustls::StreamOwned::new(conn, tcp)))))
    }
}
