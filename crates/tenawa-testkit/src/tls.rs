//! A test-only encrypted front for a service that listens on loopback.
//!
//! The service under test listens on `127.0.0.1` without encryption, as it
//! always does; in real use a tunnel in front of it provides the outside
//! `https://` address. [`TlsFront`] stands in for that tunnel in tests: it
//! listens on `127.0.0.1:<port>` with a certificate made for the test,
//! takes the encryption off and passes the bytes on to the service.
//!
//! The certificate is issued by a certificate authority that exists only
//! in the test's scratch folder ([`TlsFront::ca_file`]). A program under
//! test trusts the front only when it is told to trust that authority the
//! proper way (a file of additional authorities); nothing here, and
//! nothing in the program, switches certificate checking off.
//!
//! The certificates are made with the `openssl` program at test time, so
//! no private key is kept in the repository. A test that needs the front
//! skips, and says so, when `openssl` is not installed
//! ([`TlsFront::available`]).

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio_rustls::TlsAcceptor;

const OPENSSL: &str = "openssl";

const AUTHORITY_CONFIG: &str = "[req]\ndistinguished_name = dn\nx509_extensions = v3_ca\nprompt = no\n\
[dn]\nCN = tenawa test authority\n\
[v3_ca]\nbasicConstraints = critical, CA:TRUE\nkeyUsage = critical, keyCertSign, cRLSign\nsubjectKeyIdentifier = hash\n";

const SERVER_CONFIG: &str = "[req]\ndistinguished_name = dn\nprompt = no\n[dn]\nCN = 127.0.0.1\n";

const SERVER_EXTENSIONS: &str = "basicConstraints = CA:FALSE\nkeyUsage = digitalSignature, keyEncipherment\n\
extendedKeyUsage = serverAuth\nsubjectAltName = IP:127.0.0.1, DNS:localhost\n";

/// What the front does with connections right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Line {
    /// Where the bytes go; `None`: nowhere yet.
    target: Option<SocketAddr>,
    /// Cut: nothing gets through, and what was open is closed.
    cut: bool,
    /// Counts the cuts, so that connections opened before one end with it.
    generation: u64,
}

/// See the module documentation. Stops when dropped.
#[derive(Debug)]
pub struct TlsFront {
    port: u16,
    folder: PathBuf,
    line: watch::Sender<Line>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    lock: Mutex<()>,
}

fn run(program: &str, folder: &Path, args: &[&str]) -> io::Result<()> {
    let output = Command::new(program).args(args).current_dir(folder).stdin(Stdio::null()).output()?;
    if output.status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "`{program} {}` failed: {}",
        args.first().copied().unwrap_or_default(),
        String::from_utf8_lossy(&output.stderr).trim()
    )))
}

/// Make a certificate authority `<name>-ca.pem` in `folder`, and with
/// `server` a certificate for `127.0.0.1` issued by it.
fn make_authority(folder: &Path, name: &str, server: bool) -> io::Result<()> {
    let file = |suffix: &str| format!("{name}-{suffix}");
    std::fs::write(folder.join(file("ca.cnf")), AUTHORITY_CONFIG)?;
    run(
        OPENSSL,
        folder,
        &[
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-sha256",
            "-days",
            "30",
            "-config",
            &file("ca.cnf"),
            "-keyout",
            &file("ca.key"),
            "-out",
            &file("ca.pem"),
        ],
    )?;
    if !server {
        return Ok(());
    }
    std::fs::write(folder.join(file("server.cnf")), SERVER_CONFIG)?;
    std::fs::write(folder.join(file("server.ext")), SERVER_EXTENSIONS)?;
    run(
        OPENSSL,
        folder,
        &[
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-sha256",
            "-config",
            &file("server.cnf"),
            "-keyout",
            &file("server.key"),
            "-out",
            &file("server.csr"),
        ],
    )?;
    run(
        OPENSSL,
        folder,
        &[
            "x509",
            "-req",
            "-sha256",
            "-days",
            "30",
            "-in",
            &file("server.csr"),
            "-CA",
            &file("ca.pem"),
            "-CAkey",
            &file("ca.key"),
            "-CAcreateserial",
            "-extfile",
            &file("server.ext"),
            "-out",
            &file("server.pem"),
        ],
    )
}

impl TlsFront {
    /// Whether the front can be started here (`openssl` is installed).
    pub fn available() -> bool {
        crate::program_installed(OPENSSL)
    }

    /// Start a front in `folder` (a scratch folder of the test): make the
    /// authority and the certificate there and listen on a port the
    /// operating system chooses. Until [`TlsFront::forward_to`] says where
    /// the bytes go, connections are closed.
    pub fn start(folder: &Path) -> io::Result<TlsFront> {
        std::fs::create_dir_all(folder)?;
        make_authority(folder, "front", true)?;
        // An authority that issued nothing: for tests of "not trusted".
        make_authority(folder, "other", false)?;
        let pem = |error: rustls::pki_types::pem::Error| io::Error::other(format!("{error:?}"));
        let chain: Vec<CertificateDer<'static>> =
            CertificateDer::pem_file_iter(folder.join("front-server.pem"))
                .map_err(pem)?
                .collect::<Result<_, _>>()
                .map_err(pem)?;
        let key = PrivateKeyDer::from_pem_file(folder.join("front-server.key")).map_err(pem)?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .map_err(io::Error::other)?;
        let acceptor = TlsAcceptor::from(Arc::new(config));

        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let (line, watched) = watch::channel(Line { target: None, cut: false, generation: 0 });
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let thread = std::thread::spawn(move || {
            runtime.block_on(async move {
                let Ok(listener) = TcpListener::from_std(listener) else { return };
                tokio::select! {
                    () = serve(listener, acceptor, watched) => {}
                    _ = stopped => {}
                }
            });
        });
        Ok(TlsFront {
            port,
            folder: folder.to_path_buf(),
            line,
            stop: Some(stop),
            thread: Some(thread),
            lock: Mutex::new(()),
        })
    }

    /// The encrypted address of the front: `https://127.0.0.1:<port>`.
    pub fn address(&self) -> String {
        format!("https://127.0.0.1:{}", self.port)
    }

    /// The port the front listens on.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The certificate authority that issued the front's certificate (PEM).
    /// A program that is to trust the front is told to trust this file.
    pub fn ca_file(&self) -> PathBuf {
        self.folder.join("front-ca.pem")
    }

    /// A certificate authority that did not issue the front's certificate.
    pub fn other_ca_file(&self) -> PathBuf {
        self.folder.join("other-ca.pem")
    }

    fn change(&self, change: impl FnOnce(&mut Line)) {
        let _one_at_a_time = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.line.send_modify(change);
    }

    /// Pass the bytes of every connection on to `target` (the loopback
    /// listener of the service under test).
    pub fn forward_to(&self, target: SocketAddr) {
        self.change(|line| line.target = Some(target));
    }

    /// Cut the line (`true`): open connections are closed and new ones get
    /// nothing, as if the outside address were out of reach. `false` lets
    /// connections through again.
    pub fn cut(&self, cut: bool) {
        self.change(|line| {
            line.cut = cut;
            line.generation += 1;
        });
    }
}

impl Drop for TlsFront {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn serve(listener: TcpListener, acceptor: TlsAcceptor, line: watch::Receiver<Line>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            continue;
        };
        let now = *line.borrow();
        let Some(target) = now.target.filter(|_| !now.cut) else {
            drop(stream);
            continue;
        };
        tokio::spawn(pass_on(stream, acceptor.clone(), target, line.clone(), now.generation));
    }
}

/// One connection: take the encryption off and pass the bytes on, until
/// either side closes or the line is cut.
async fn pass_on(
    stream: TcpStream,
    acceptor: TlsAcceptor,
    target: SocketAddr,
    mut line: watch::Receiver<Line>,
    generation: u64,
) {
    let passing = async {
        let mut outside = acceptor.accept(stream).await.ok()?;
        let mut inside = TcpStream::connect(target).await.ok()?;
        tokio::io::copy_bidirectional(&mut outside, &mut inside).await.ok()
    };
    tokio::select! {
        _ = passing => {}
        _ = line.wait_for(|line| line.generation != generation) => {}
    }
}
