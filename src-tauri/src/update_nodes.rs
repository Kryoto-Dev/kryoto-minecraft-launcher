//! Updates through the Kryoto Nodes, when GitHub does not answer.
//!
//! The updater plugin asks GitHub (`plugins.updater` in tauri.conf.json). When
//! that check fails and How Kryoto connects is Automatic, the shell asks
//! here: [`crate::nodes`] finds the newest signed directory, reads
//! `apps.launcher.<platform>` from its catalog root and, only when that version
//! is newer than this one, fetches `app/<sha256>` from the nodes over pinned
//! TLS and checks its hash.
//!
//! The checked file then goes through the updater plugin's own path, unchanged:
//! a one-off HTTPS address on 127.0.0.1 (a certificate made for this run, the
//! client pinned to it) answers the plugin's check with the release's manifest
//! and its download with the file. The plugin verifies the minisign signature
//! against the key built into this app (and the signed version), exactly as for
//! GitHub's copy, and installs nothing that fails. The update goes into the
//! resource table the plugin's own `check` uses, so the shell installs it with
//! `downloadAndInstall` (src/lib/updates.ts), as Kryoto Desktop's
//! `update_mirror.rs` does with kryo.to's copy.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use tauri::{Manager, ResourceId, State, Webview};
use tauri_plugin_updater::UpdaterExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::nodes;

/// The app's name in the catalog root's `apps` (CONTRACT.md, decision 20).
const APP: &str = "launcher";

const USER_AGENT: &str = concat!("KryotoMinecraftLauncher/", env!("CARGO_PKG_VERSION"));

/// The copy built into this release: `null` until the owner's root key exists.
const BUILT_IN: &str = include_str!("../resources/nodes-directory.json");

/// What the updater plugin's `check` answers, so `new Update(...)` in the shell takes it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    rid: ResourceId,
    current_version: String,
    version: String,
    date: Option<String>,
    body: Option<String>,
    raw_json: serde_json::Value,
}

/// The catalog's platform names for this build, the most exact first: the
/// updater's `{os}-{arch}-{installer}`, then `{os}-{arch}` (the updater looks
/// them up in that order in a `latest.json`).
fn platforms() -> Vec<String> {
    use tauri::utils::config::BundleType;
    let Some(target) = tauri_plugin_updater::target() else { return Vec::new() };
    let installer = match tauri::utils::platform::bundle_type() {
        Some(BundleType::Nsis) => Some("nsis"),
        Some(BundleType::Msi) => Some("msi"),
        Some(BundleType::Deb) => Some("deb"),
        Some(BundleType::Rpm) => Some("rpm"),
        Some(BundleType::AppImage) => Some("appimage"),
        Some(BundleType::App) => Some("app"),
        _ => None,
    };
    installer.map(|i| format!("{target}-{i}")).into_iter().chain([target]).collect()
}

/// The manifest the local address answers the plugin's check with: the
/// "dynamic" form (one platform, already chosen), the file at `url`.
fn manifest(release: &nodes::AppRelease, url: &str) -> serde_json::Value {
    let mut m = serde_json::json!({ "version": release.version, "notes": release.notes, "url": url, "signature": release.signature });
    if !release.pub_date.is_empty() {
        m["pub_date"] = serde_json::Value::String(release.pub_date.clone());
    }
    m
}

/// Check for an update through the Kryoto Nodes. The shell's own view only.
#[tauri::command]
pub async fn update_check_nodes(webview: Webview, app: State<'_, crate::App>) -> Result<Option<Found>, String> {
    if webview.label() != "main" {
        return Err("Only the app itself checks for updates.".into());
    }
    let settings = kryoto_mc::settings::load(&app.core.paths);
    // Settings > About > How Kryoto connects: Only Kryoto's servers asks no node.
    let connect = nodes::Connect::from_setting(&settings.connect);
    if !connect.uses_nodes() {
        return Ok(None);
    }
    let folder = app.core.paths.root.join("nodes");
    let sources = nodes::Sources { connect, site: nodes::SITE.into(), worker: settings.nodes_directory_url.clone(), kept: folder.join("directory.json"), built_in: BUILT_IN, user_agent: USER_AGENT.into() };
    let running = webview.app_handle().package_info().version.to_string();
    let Some(found) = nodes::find_update(&sources, APP, &platforms(), &running).await? else { return Ok(None) };
    let file = folder.join("update.bin");
    if !already_have(&file, &found.release) {
        nodes::fetch_app(&found.directory, &found.release, &file, USER_AGENT).await?;
    }
    let local = Local::start(file, found.release.clone()).await?;
    let (endpoint, pin) = (local.manifest_url(), local.spki);
    serve(local);

    let tls = nodes::tls::pinned_config(pin);
    let updater = webview
        .updater_builder()
        .endpoints(vec![endpoint.parse().map_err(|e: url::ParseError| e.to_string())?])
        .and_then(|b| b.header("User-Agent", USER_AGENT))
        .map_err(|e| e.to_string())?
        .configure_client(move |b| b.no_proxy().tls_backend_preconfigured(tls.clone()))
        .build()
        .map_err(|e| e.to_string())?;
    let update = tokio::time::timeout(Duration::from_secs(25), updater.check()).await.map_err(|_| "The update check timed out.".to_string())?.map_err(|e| e.to_string())?;
    let Some(update) = update else { return Ok(None) };
    kryoto_mc::logging::write(&app.core.paths, "info", "update", &format!("found {} through the Kryoto Nodes (GitHub could not be reached), {} from directory {}{}", update.version, found.platform, found.directory.seq, if found.directory.expires < nodes::now() { " (out of date)" } else { "" }));
    Ok(Some(Found {
        current_version: update.current_version.clone(),
        version: update.version.clone(),
        date: update.raw_json["pub_date"].as_str().map(String::from),
        body: update.body.clone(),
        raw_json: update.raw_json.clone(),
        rid: webview.resources_table().add(update),
    }))
}

/// Whether `file` is already this release's file (a second check, or a retry
/// after a failed install): its size and SHA-256 match.
fn already_have(file: &Path, release: &nodes::AppRelease) -> bool {
    let Some(want) = release.object.strip_prefix("app/").and_then(nodes::key_from_hex) else { return false };
    match std::fs::read(file) {
        Ok(bytes) => bytes.len() as u64 == release.size && nodes::sha256(&bytes) == want,
        Err(_) => false,
    }
}

/* ── the local address ────────────────────────────────────────────── */

/// The running local address; a new check replaces it.
static SERVING: Mutex<Option<tauri::async_runtime::JoinHandle<()>>> = Mutex::new(None);

fn serve(local: Local) {
    let task = tauri::async_runtime::spawn(local.run());
    if let Some(old) = SERVING.lock().unwrap_or_else(|p| p.into_inner()).replace(task) {
        old.abort();
    }
}

/// HTTPS on 127.0.0.1 for the updater plugin alone: `/latest.json` and
/// `/app/<sha256>`, nothing else, to nobody but this machine.
struct Local {
    listener: tokio::net::TcpListener,
    acceptor: tokio_rustls::TlsAcceptor,
    port: u16,
    spki: [u8; 32],
    file: PathBuf,
    release: nodes::AppRelease,
}

impl Local {
    async fn start(file: PathBuf, release: nodes::AppRelease) -> Result<Local, String> {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).map_err(|e| e.to_string())?;
        let der = cert.cert.der().clone();
        let spki = nodes::tls::spki_sha256(&der).ok_or("the local certificate does not read")?;
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(cert.key_pair.serialize_der().into());
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|e| e.to_string())?
            .with_no_client_auth()
            .with_single_cert(vec![der], key)
            .map_err(|e| e.to_string())?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        Ok(Local { listener, acceptor: tokio_rustls::TlsAcceptor::from(Arc::new(config)), port, spki, file, release })
    }

    fn manifest_url(&self) -> String {
        format!("https://127.0.0.1:{}/latest.json", self.port)
    }

    fn file_url(&self) -> String {
        format!("https://127.0.0.1:{}/{}", self.port, self.release.object)
    }

    async fn run(self) {
        let manifest = serde_json::to_vec(&manifest(&self.release, &self.file_url())).unwrap_or_default();
        let file_path = format!("/{}", self.release.object);
        let shared = Arc::new((manifest, file_path, self.file, self.release.size));
        while let Ok((socket, peer)) = self.listener.accept().await {
            if !peer.ip().is_loopback() {
                continue;
            }
            let (acceptor, shared) = (self.acceptor.clone(), shared.clone());
            tauri::async_runtime::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(600), answer(acceptor, socket, &shared.0, &shared.1, &shared.2, shared.3)).await;
            });
        }
    }
}

async fn answer(acceptor: tokio_rustls::TlsAcceptor, socket: tokio::net::TcpStream, manifest: &[u8], file_path: &str, file: &Path, size: u64) -> std::io::Result<()> {
    let mut tls = acceptor.accept(socket).await?;
    let mut head = Vec::new();
    let mut buf = [0u8; 2048];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = tls.read(&mut buf).await?;
        if n == 0 || head.len() > 16 << 10 {
            return Ok(());
        }
        head.extend_from_slice(&buf[..n]);
    }
    let line = String::from_utf8_lossy(&head).lines().next().unwrap_or_default().to_string();
    let mut words = line.split(' ');
    let (method, path) = (words.next().unwrap_or_default(), words.next().unwrap_or_default());
    if method != "GET" {
        return tls.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
    }
    if path == "/latest.json" {
        tls.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", manifest.len()).as_bytes()).await?;
        tls.write_all(manifest).await?;
    } else if path == file_path {
        let mut f = tokio::fs::File::open(file).await?;
        tls.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n").as_bytes()).await?;
        let mut chunk = vec![0u8; 64 << 10];
        loop {
            let n = f.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            tls.write_all(&chunk[..n]).await?;
        }
    } else {
        tls.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
    }
    tls.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_copy_reads() {
        assert!(serde_json::from_str::<Option<nodes::SignedDirectory>>(BUILT_IN).is_ok());
    }

    #[test]
    fn platforms_end_with_the_updaters_target() {
        let p = platforms();
        assert_eq!(p.last().cloned(), tauri_plugin_updater::target());
    }

    #[test]
    fn the_manifest_is_the_updaters_dynamic_form() {
        let release = nodes::AppRelease { version: "9.0.0".into(), pub_date: String::new(), notes: "n".into(), object: format!("app/{}", "a".repeat(64)), size: 3, signature: "sig".into() };
        let m = manifest(&release, "https://127.0.0.1:1/app/x");
        assert_eq!(m["url"], "https://127.0.0.1:1/app/x");
        assert!(m.get("pub_date").is_none(), "an empty date is left out, not sent as an unreadable one");
    }

    /// The whole hand-over: a node serves the file, the hash is checked, and the
    /// updater plugin's own check and download (its minisign check included)
    /// take it from the local address. A file signed with another key is
    /// refused by the plugin, never handed back.
    #[test]
    fn the_updater_plugin_takes_the_checked_file_and_refuses_a_bad_signature() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let body = b"pretend installer".to_vec();
            let sha = hex::encode(nodes::sha256(&body));
            let node = nodes::tests::stand_in::Node::start(body.clone()).await;
            let now = nodes::now();
            let directory = nodes::tests::directory(1, now, &[(&[1; 32], &node.url, node.spki)], serde_json::json!({})).check(&nodes::trusted_roots(), now).unwrap();
            let dir = std::env::temp_dir().join(format!("kryoto-update-nodes-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("update.bin");
            let (pubkey, signature) = signed(&body);
            let release = nodes::AppRelease { version: "99.0.0".into(), pub_date: "2026-12-27T00:00:00Z".into(), notes: "notes".into(), object: format!("app/{sha}"), size: body.len() as u64, signature };
            nodes::fetch_app(&directory, &release, &file, "test").await.unwrap();
            assert!(already_have(&file, &release));

            for (key, good) in [(pubkey.clone(), true), (signed(b"other").0, false)] {
                let local = Local::start(file.clone(), release.clone()).await.unwrap();
                let (endpoint, pin) = (local.manifest_url(), local.spki);
                let task = tokio::spawn(local.run());
                let mut context = tauri::test::mock_context(tauri::test::noop_assets());
                context.config_mut().plugins.0.insert("updater".into(), serde_json::json!({ "pubkey": key }));
                let app = tauri::test::mock_builder().plugin(tauri_plugin_updater::Builder::new().build()).build(context).unwrap();
                let tls = nodes::tls::pinned_config(pin);
                let updater = app.updater_builder().endpoints(vec![endpoint.parse().unwrap()]).unwrap().configure_client(move |b| b.no_proxy().tls_backend_preconfigured(tls.clone())).build().unwrap();
                let update = updater.check().await.unwrap().expect("the local manifest names a newer version");
                assert_eq!(update.version, "99.0.0");
                let got = update.download(|_, _| {}, || {}).await;
                if good {
                    assert_eq!(got.unwrap(), body);
                } else {
                    assert!(got.is_err(), "a file signed with another key must be refused");
                }
                task.abort();
            }
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    /// A minisign key pair and a signature of `data`, as base64 of the public
    /// key file and of the signature file (what tauri.conf.json and
    /// `latest.json` carry). Made by hand so the test needs no signing tool:
    /// minisign's plain Ed25519 form ("Ed"), which the updater accepts as it
    /// does the prehashed one.
    fn signed(data: &[u8]) -> (String, String) {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD;
        let mut seed = [0u8; 32];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut seed).unwrap();
        let pair = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        let key_id = [7u8; 8];
        let pk = [&b"Ed"[..], &key_id, ring::signature::KeyPair::public_key(&pair).as_ref()].concat();
        let pubkey_file = format!("untrusted comment: minisign public key\n{}\n", b64.encode(&pk));
        let sig = pair.sign(data);
        let trusted = "timestamp:1798000000\tfile:update.bin";
        let global = pair.sign(&[sig.as_ref(), trusted.as_bytes()].concat());
        let sig_line = [&b"Ed"[..], &key_id, sig.as_ref()].concat();
        let sig_file = format!("untrusted comment: signature\n{}\ntrusted comment: {trusted}\n{}\n", b64.encode(&sig_line), b64.encode(global.as_ref()));
        (b64.encode(pubkey_file), b64.encode(sig_file))
    }
}
