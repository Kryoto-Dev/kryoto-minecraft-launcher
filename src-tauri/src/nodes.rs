//! App updates from the Kryoto Nodes, for when this app's own update source
//! (GitHub, kryo.to) does not answer (kryoto-node docs/CONTRACT.md, decisions
//! 19 to 21; NODES-SPEC.md, "App updates and our own code host").
//!
//! 1. The newest valid signed directory: kryo.to `GET /api/nodes/directory`,
//!    then the directory Worker (a setting) and the hosts the directory names,
//!    then the nodes' own `GET /directory`, then the copy kept on disk and the
//!    one built into the release. Everything in it is signed by a key the
//!    built-in root delegated, so who serves it does not matter.
//! 2. `catalog.apps.<app>.<platform>` in its catalog root.
//! 3. Only when that version is newer than the running one: `app/<sha256>`
//!    from the nodes (on every node; best placement first), over TLS pinned to
//!    each node's signed key; when every node fails, through the directory's
//!    `signers` (a link to Kryoto's own storage). Checked against its SHA-256
//!    and size either way.
//! 4. The caller hands the file to the app's own installer path, which keeps
//!    its own signature check (the Tauri updater's minisign signature; the
//!    APK's signing key on Android). A file that fails it is never installed.
//!
//! The verifying half is a port of the minimum of kryoto-depot's `nodes.rs`
//! (Kryoto Desktop's `crates/kryoto-depot`), which stays the reference: this
//! repo builds on its own, without Desktop's checkout. The same file is in
//! kryoto-minecraft-launcher (`src-tauri/src/nodes.rs`) and kryoto-mobile
//! (`mobile/src-tauri/src/nodes.rs`); change both, and keep the tests passing
//! against the fixtures in `tests/nodes/` (copied from kryoto-depot's tests).
//!
//! Times are whole seconds since 1970 (UTC).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The root public keys built into the apps (kryoto-depot `ROOT_KEYS`). Empty
/// until the owner makes the root key; with none, a release build takes no
/// directory and never updates from the nodes.
/// Kryoto's root, made 2026-12-27 (public key 863e0032...7801af).
pub const ROOT_KEYS: &[[u8; 32]] = &[[
    0x86, 0x3e, 0x00, 0x32, 0x9c, 0x87, 0xd4, 0xd8, 0x3a, 0xd7, 0xf7, 0x38, 0x27, 0xee, 0x51, 0x47,
    0xac, 0xea, 0x3b, 0x62, 0x88, 0x43, 0xa0, 0xf3, 0x7c, 0x9a, 0x52, 0x93, 0x24, 0x78, 0x01, 0xaf,
]];

/// kryoto-depot's development root: debug builds and tests only.
pub const DEV_ROOT_SEED: [u8; 32] = *b"kryoto-nodes-development-root-k!";

/// The root keys this build trusts: [`ROOT_KEYS`], and in debug builds the
/// development root too. No setting or environment variable changes this in a
/// release build (CONTRACT.md, decision 11).
pub fn trusted_roots() -> Vec<[u8; 32]> {
    #[allow(unused_mut)]
    let mut roots = ROOT_KEYS.to_vec();
    if cfg!(debug_assertions) {
        if let Some(dev) = public_key_of(&DEV_ROOT_SEED) {
            roots.push(dev);
        }
    }
    roots
}

/// kryo.to, asked first.
pub const SITE: &str = "https://kryo.to";

const MAX_DELEGATION_SECS: u64 = 120 * 86_400;
const MAX_DIRECTORY_SECS: u64 = 15 * 86_400;
const MAX_CERT_SECS: u64 = 8 * 86_400;
/// The biggest directory read (kryoto-depot `MAX_ENVELOPE`).
const MAX_DIRECTORY_BYTES: usize = 8 << 20;
/// The biggest app file taken.
pub const MAX_APP_BYTES: u64 = 512 << 20;
/// Nodes asked for their directory when nothing else answers.
const NODES_ASKED: usize = 4;
/// Nodes tried for an app file before giving up.
const NODES_TRIED: usize = 8;

/// Seconds since 1970 (UTC).
pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
}

/// 64 lowercase hex digits as 32 bytes.
pub fn key_from_hex(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut out = [0u8; 32];
    hex::decode_to_slice(text, &mut out).ok()?;
    Some(out)
}

fn public_key_of(seed: &[u8; 32]) -> Option<[u8; 32]> {
    let pair = ring::signature::Ed25519KeyPair::from_seed_unchecked(seed).ok()?;
    let mut out = [0u8; 32];
    out.copy_from_slice(ring::signature::KeyPair::public_key(&pair).as_ref());
    Some(out)
}

/* ── envelopes ─────────────────────────────────────────────────────── */

/// `{"payload": base64url(canonical JSON), "sig": base64url(Ed25519), "key": hex}`.
/// Checked over the payload bytes as received, never a rebuilt payload
/// (CONTRACT.md, decision 1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    pub payload: String,
    pub sig: String,
    pub key: String,
}

impl Envelope {
    fn signer(&self) -> Option<[u8; 32]> {
        key_from_hex(&self.key)
    }

    fn verified_bytes(&self, trusted: &[[u8; 32]]) -> Result<Vec<u8>, String> {
        if self.payload.len() > MAX_DIRECTORY_BYTES * 4 / 3 + 4 {
            return Err("it is too big".into());
        }
        let key = self.signer().ok_or("its key is not a key")?;
        if !trusted.contains(&key) {
            return Err("it is not signed by a key Kryoto trusts".into());
        }
        let bytes = b64()
            .decode(&self.payload)
            .map_err(|_| "its payload is not base64url")?;
        let sig = b64()
            .decode(&self.sig)
            .map_err(|_| "its signature is not base64url")?;
        if sig.len() != 64
            || UnparsedPublicKey::new(&ED25519, key)
                .verify(&bytes, &sig)
                .is_err()
        {
            return Err("its signature does not match".into());
        }
        Ok(bytes)
    }

    /// The payload as `T`: signed by one of `trusted`, of type `t`, version 1.
    fn open<T: DeserializeOwned>(&self, trusted: &[[u8; 32]], t: &str) -> Result<T, String> {
        let bytes = self.verified_bytes(trusted)?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| "its payload is not JSON")?;
        if value.get("t").and_then(Value::as_str) != Some(t) {
            return Err(format!("it is not a {t}"));
        }
        if value.get("v").and_then(Value::as_u64) != Some(1) {
            return Err(format!("a {t} of a version this app does not know"));
        }
        serde_json::from_value(value).map_err(|e| format!("a {t} that does not read: {e}"))
    }
}

#[derive(Deserialize)]
struct Delegation {
    key: String,
    not_before: u64,
    not_after: u64,
}

fn delegated_key(delegation: &Envelope, roots: &[[u8; 32]], now: u64) -> Result<[u8; 32], String> {
    let d: Delegation = delegation.open(roots, "delegation")?;
    if d.not_after <= d.not_before || d.not_after - d.not_before > MAX_DELEGATION_SECS {
        return Err("a delegation longer than 120 days".into());
    }
    if now < d.not_before || now > d.not_after {
        return Err("the directory key's delegation is not valid now".into());
    }
    key_from_hex(&d.key).ok_or_else(|| "a delegation to something that is not a key".into())
}

/* ── node certificates ─────────────────────────────────────────────── */

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct NodeCert {
    pub node: String,
    pub url: String,
    pub tls_spki_sha256: String,
    pub weight: f64,
    pub not_after: u64,
}

impl NodeCert {
    fn node_key(&self) -> Option<[u8; 32]> {
        key_from_hex(&self.node)
    }

    pub fn spki(&self) -> Option<[u8; 32]> {
        key_from_hex(&self.tls_spki_sha256)
    }

    fn usable(&self) -> bool {
        self.node_key().is_some()
            && self.spki().is_some()
            && self.weight.is_finite()
            && self.weight > 0.0
            && self.weight <= 1e9
            && node_url_ok(&self.url)
    }
}

/// `https://<host>[:<port>]`, nothing more (kryoto-depot `node_url_ok`).
pub fn node_url_ok(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty() || rest.len() > 260 {
        return false;
    }
    let port = if let Some(v6) = rest.strip_prefix('[') {
        let Some((inside, after)) = v6.split_once(']') else {
            return false;
        };
        if inside.is_empty()
            || !inside
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return false;
        }
        match after {
            "" => None,
            a => match a.strip_prefix(':') {
                Some(p) => Some(p),
                None => return false,
            },
        }
    } else {
        let (host, port) = match rest.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (rest, None),
        };
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return false;
        }
        port
    };
    match port {
        None => true,
        Some(p) => {
            !p.is_empty()
                && p.len() <= 5
                && p.bytes().all(|b| b.is_ascii_digit())
                && p.parse::<u16>().is_ok_and(|n| n > 0)
        }
    }
}

/* ── the catalog root and its apps ────────────────────────────────── */

/// One app's newest version for one platform (CONTRACT.md, decision 20).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppRelease {
    pub version: String,
    #[serde(default)]
    pub pub_date: String,
    #[serde(default)]
    pub notes: String,
    /// `app/<sha256 of the file>`.
    pub object: String,
    pub size: u64,
    /// The Tauri updater's minisign signature of the file; empty for an APK.
    #[serde(default)]
    pub signature: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct CatalogRoot {
    #[serde(default)]
    apps: BTreeMap<String, BTreeMap<String, AppRelease>>,
}

/* ── the directory ────────────────────────────────────────────────── */

#[derive(Debug, Clone, Deserialize)]
struct Directory {
    seq: u64,
    issued: u64,
    expires: u64,
    #[serde(default)]
    hosts: Vec<String>,
    /// Where a Mocha link for a key is signed when no node has it (decision 24).
    #[serde(default)]
    signers: Vec<String>,
    replicas: usize,
    #[serde(default)]
    nodes: Vec<Envelope>,
    #[serde(default)]
    revoked: Vec<String>,
    #[serde(default)]
    catalog: Option<Envelope>,
}

/// How a directory travels (kryoto-depot `SignedDirectory`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignedDirectory {
    pub directory: Envelope,
    pub delegation: Envelope,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delegations: Vec<Envelope>,
}

/// A directory that passed every check.
#[derive(Debug, Clone)]
pub struct CheckedDirectory {
    pub seq: u64,
    pub expires: u64,
    pub hosts: Vec<String>,
    pub signers: Vec<String>,
    /// Signed, usable, not revoked, valid when the directory was issued.
    pub nodes: Vec<NodeCert>,
    apps: BTreeMap<String, BTreeMap<String, AppRelease>>,
    /// The signed form, to keep on disk.
    pub signed: SignedDirectory,
}

impl SignedDirectory {
    /// kryoto-depot `SignedDirectory::check`, keeping what an app update needs.
    pub fn check(&self, roots: &[[u8; 32]], now: u64) -> Result<CheckedDirectory, String> {
        let signer = delegated_key(&self.delegation, roots, now)?;
        let mut keys = vec![signer];
        for d in &self.delegations {
            if let Ok(k) = delegated_key(d, roots, now) {
                if !keys.contains(&k) {
                    keys.push(k);
                }
            }
        }
        let directory: Directory = self.directory.open(&[signer], "directory")?;
        if directory.expires <= directory.issued
            || directory.expires - directory.issued > MAX_DIRECTORY_SECS
        {
            return Err("a directory issued for longer than 14 days".into());
        }
        if directory.issued > now + 86_400 {
            return Err("a directory issued in the future".into());
        }
        if directory.replicas == 0 {
            return Err("a directory with no replicas".into());
        }
        let revoked: HashSet<&str> = directory.revoked.iter().map(String::as_str).collect();
        let mut seen = HashSet::new();
        let nodes = directory
            .nodes
            .iter()
            .filter_map(|env| env.open::<NodeCert>(&keys, "node-cert").ok())
            .filter(|c| {
                c.usable()
                    && !revoked.contains(c.node.as_str())
                    && c.not_after >= directory.issued
                    && c.not_after <= directory.issued + MAX_CERT_SECS
            })
            .filter(|c| seen.insert(c.node.clone()))
            .collect();
        let catalog = match &directory.catalog {
            Some(env) => env.open::<CatalogRoot>(&keys, "catalog-root")?,
            None => CatalogRoot::default(),
        };
        Ok(CheckedDirectory {
            seq: directory.seq,
            expires: directory.expires,
            hosts: directory.hosts,
            signers: directory.signers,
            nodes,
            apps: catalog.apps,
            signed: self.clone(),
        })
    }
}

impl CheckedDirectory {
    /// `catalog.apps.<app>.<platform>`, the first of `platforms` it names, when
    /// its object is an `app/` key. Never Forge's (CONTRACT.md, decision 20).
    pub fn app_release(&self, app: &str, platforms: &[String]) -> Option<(String, AppRelease)> {
        let by_platform = self.apps.get(app)?;
        platforms.iter().find_map(|p| {
            by_platform
                .get(p)
                .filter(|r| {
                    is_app_key(&r.object)
                        && r.size > 0
                        && r.size <= MAX_APP_BYTES
                        && !r.version.is_empty()
                })
                .map(|r| (p.clone(), r.clone()))
        })
    }

    /// Every node, the best for `key` first. `app/` objects are on every node,
    /// so after the placement's holders the rest still have it.
    pub fn nodes_for(&self, key: &str) -> Vec<&NodeCert> {
        let weighted: Vec<([u8; 32], f64)> = self
            .nodes
            .iter()
            .filter_map(|n| Some((n.node_key()?, n.weight)))
            .collect();
        holders(key, &weighted, weighted.len())
            .into_iter()
            .filter_map(|k| {
                let hex = hex::encode(k);
                self.nodes.iter().find(|n| n.node == hex)
            })
            .collect()
    }
}

/* ── placement (kryoto-depot, same vectors) ───────────────────────── */

fn unit_hash(key: &str, node: &[u8; 32]) -> f64 {
    let mut input = Vec::with_capacity(key.len() + 32);
    input.extend_from_slice(key.as_bytes());
    input.extend_from_slice(node);
    let digest = sha256(&input);
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest[..8]);
    let x = u64::from_be_bytes(first) >> 11;
    (x as f64 + 0.5) / 9_007_199_254_740_992.0
}

/// Weighted rendezvous hashing: the `replicas` best nodes for `key`, best
/// first; equal scores by public key, lowest first.
pub fn holders(key: &str, nodes: &[([u8; 32], f64)], replicas: usize) -> Vec<[u8; 32]> {
    let mut scored: Vec<(f64, [u8; 32])> = nodes
        .iter()
        .filter(|(_, w)| w.is_finite() && *w > 0.0)
        .map(|(n, w)| (-*w / unit_hash(key, n).ln(), *n))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.dedup_by(|a, b| a.1 == b.1);
    scored.into_iter().take(replicas).map(|(_, n)| n).collect()
}

/// `app/<64 lowercase hex>` (CONTRACT.md, decision 19).
pub fn is_app_key(key: &str) -> bool {
    key.strip_prefix("app/")
        .is_some_and(|h| key_from_hex(h).is_some())
}

/* ── versions ─────────────────────────────────────────────────────── */

/// Whether `candidate` is a newer version than `running`: `1.2.3`, with an
/// optional `-pre.release` part below the plain release (numbers compared as
/// numbers), a leading `v` ignored. Anything else is never newer.
pub fn is_newer(candidate: &str, running: &str) -> bool {
    fn parts(v: &str) -> Option<([u64; 3], Vec<String>)> {
        let v = v.trim().trim_start_matches('v');
        let v = v.split('+').next()?;
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, p.split('.').map(str::to_string).collect()),
            None => (v, Vec::new()),
        };
        let nums: Vec<u64> = core
            .split('.')
            .map(|n| n.parse().ok())
            .collect::<Option<_>>()?;
        if nums.len() != 3 {
            return None;
        }
        Some(([nums[0], nums[1], nums[2]], pre))
    }
    let (Some((a, ap)), Some((b, bp))) = (parts(candidate), parts(running)) else {
        return false;
    };
    if a != b {
        return a > b;
    }
    match (ap.is_empty(), bp.is_empty()) {
        (true, true) => false,
        (true, false) => true,
        (false, true) => false,
        (false, false) => {
            for (x, y) in ap.iter().zip(bp.iter()) {
                let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if order != std::cmp::Ordering::Equal {
                    return order == std::cmp::Ordering::Greater;
                }
            }
            ap.len() > bp.len()
        }
    }
}

/* ── pinned TLS ───────────────────────────────────────────────────── */

pub mod tls {
    //! A node on a home line shows a certificate it made itself: it is taken
    //! only when the SHA-256 of its public key (the DER SubjectPublicKeyInfo)
    //! is the pin its signed node certificate names. No CA, name or date
    //! check; the handshake's own signature proves the node holds that key
    //! (Desktop's `src-tauri/src/nodes/tls.rs`).

    use std::sync::Arc;

    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, Error, SignatureScheme};

    #[derive(Debug)]
    pub struct Pinned {
        spki_sha256: [u8; 32],
        provider: Arc<CryptoProvider>,
    }

    /// The SHA-256 of a certificate's SubjectPublicKeyInfo (with its outer SEQUENCE).
    pub fn spki_sha256(cert: &CertificateDer<'_>) -> Option<[u8; 32]> {
        let parsed = webpki::EndEntityCert::try_from(cert).ok()?;
        Some(super::sha256(parsed.subject_public_key_info().as_ref()))
    }

    impl ServerCertVerifier for Pinned {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _name: &ServerName<'_>,
            _ocsp: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, Error> {
            match spki_sha256(end_entity) {
                Some(got) if got == self.spki_sha256 => Ok(ServerCertVerified::assertion()),
                Some(_) => Err(Error::General(
                    "the node's key is not the one its certificate names".into(),
                )),
                None => Err(Error::General(
                    "the node's certificate does not read".into(),
                )),
            }
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            verify_tls12_signature(
                message,
                cert,
                dss,
                &self.provider.signature_verification_algorithms,
            )
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, Error> {
            verify_tls13_signature(
                message,
                cert,
                dss,
                &self.provider.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.provider
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    /// A TLS config that takes only the certificate whose key hashes to `spki_sha256`.
    pub fn pinned_config(spki_sha256: [u8; 32]) -> rustls::ClientConfig {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = Arc::new(Pinned {
            spki_sha256,
            provider: provider.clone(),
        });
        let mut config = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .expect("TLS versions")
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        config
    }
}

/// An HTTP client for one node: pinned, no redirects, no proxy.
fn node_client(spki: [u8; 32], user_agent: &str) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .use_preconfigured_tls(tls::pinned_config(spki))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .user_agent(user_agent)
        .build()
        .map_err(|e| e.to_string())
}

/* ── how the app connects ─────────────────────────────────────────── */

/// The player's choice in "How Kryoto connects" (kryoto-node docs/CONNECTING.md),
/// asked once on the first start and kept in Settings. `Auto` uses the Kryoto
/// Nodes as this file describes; `Kryoto` ("Only Kryoto's servers") never
/// connects to a player's PC: no directory, no node, no catalog copy and no
/// update from the nodes. The app's own sources (kryo.to, GitHub) are not
/// touched by either.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Connect {
    #[default]
    Auto,
    Kryoto,
}

impl Connect {
    /// The setting's stored word: `"kryoto"` is Only Kryoto's servers;
    /// anything else (none, an older app's, junk) is Automatic, the default.
    pub fn from_setting(value: &str) -> Connect {
        if value.trim().eq_ignore_ascii_case("kryoto") {
            Connect::Kryoto
        } else {
            Connect::Auto
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Connect::Auto => "auto",
            Connect::Kryoto => "kryoto",
        }
    }

    /// Whether the Kryoto Nodes (and the directory that names them) may be asked.
    pub fn uses_nodes(self) -> bool {
        self == Connect::Auto
    }
}

/// Why nothing came from the nodes under [`Connect::Kryoto`].
pub const KRYOTO_ONLY: &str = "Only Kryoto's servers is chosen, so the Kryoto Nodes are not asked.";

/* ── finding the directory ────────────────────────────────────────── */

/// Where the directory is looked for.
pub struct Sources {
    /// Settings > How Kryoto connects: under [`Connect::Kryoto`] nothing here is asked.
    pub connect: Connect,
    /// kryo.to (normally [`SITE`]).
    pub site: String,
    /// The directory Worker's address from Settings; empty for none.
    pub worker: String,
    /// The newest directory kept on disk (read, and written when a newer one comes).
    pub kept: PathBuf,
    /// The copy built into the release (`null` until the owner's root key exists).
    pub built_in: &'static str,
    pub user_agent: String,
}

/// An address a directory may come from: `https://` only; `http://localhost`
/// in a debug build (CONTRACT.md, decision 12).
pub fn host_ok(url: &str) -> bool {
    url.starts_with("https://")
        || (cfg!(debug_assertions)
            && (url.starts_with("http://localhost") || url.starts_with("http://127.0.0.1")))
}

async fn read_directory(res: reqwest::Response) -> Result<SignedDirectory, String> {
    if !res.status().is_success() {
        return Err(format!("answered {}", res.status().as_u16()));
    }
    if res
        .content_length()
        .is_some_and(|n| n > MAX_DIRECTORY_BYTES as u64)
    {
        return Err("too big".into());
    }
    let mut res = res;
    let mut out = Vec::new();
    while let Some(piece) = res.chunk().await.map_err(|e| e.to_string())? {
        out.extend_from_slice(&piece);
        if out.len() > MAX_DIRECTORY_BYTES {
            return Err("too big".into());
        }
    }
    serde_json::from_slice(&out).map_err(|_| "not a directory".to_string())
}

/// The newest of `best` and `signed`, when `signed` checks out.
fn take(
    best: &mut Option<CheckedDirectory>,
    signed: SignedDirectory,
    roots: &[[u8; 32]],
    now: u64,
) -> bool {
    match signed.check(roots, now) {
        Ok(c) if best.as_ref().is_none_or(|b| c.seq > b.seq) => {
            *best = Some(c);
            true
        }
        _ => false,
    }
}

/// The newest valid directory from every source, in the contract's order;
/// `Err` says why there is none. Kept on disk when it is newer than the copy there.
/// Under [`Connect::Kryoto`] nothing is asked or read: there is none.
pub async fn newest_directory(sources: &Sources) -> Result<CheckedDirectory, String> {
    if !sources.connect.uses_nodes() {
        return Err(KRYOTO_ONLY.into());
    }
    let roots = trusted_roots();
    if roots.is_empty() {
        return Err("This build has no Kryoto Nodes root key yet.".into());
    }
    let now = now();
    let mut best: Option<CheckedDirectory> = None;
    if let Ok(Some(signed)) = serde_json::from_str::<Option<SignedDirectory>>(sources.built_in) {
        take(&mut best, signed, &roots, now);
    }
    let kept_seq = match std::fs::read_to_string(&sources.kept)
        .ok()
        .and_then(|t| serde_json::from_str::<SignedDirectory>(&t).ok())
    {
        Some(signed) => {
            take(&mut best, signed.clone(), &roots, now);
            signed.check(&roots, now).ok().map(|c| c.seq)
        }
        None => None,
    };

    let site = reqwest::Client::builder()
        .user_agent(&sources.user_agent)
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("{}/api/nodes/directory", sources.site.trim_end_matches('/'));
    let from_site = match site.get(&url).send().await {
        Ok(res) => read_directory(res)
            .await
            .map(|signed| take(&mut best, signed, &roots, now))
            .is_ok(),
        Err(_) => false,
    };

    if !from_site {
        // kryo.to did not answer: the Worker and the hosts, then the nodes, side by side.
        let mut hosts: Vec<String> = Some(sources.worker.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty() && host_ok(u))
            .into_iter()
            .collect();
        if let Some(b) = &best {
            hosts.extend(
                b.hosts
                    .iter()
                    .filter(|u| u.starts_with("https://"))
                    .map(|u| u.trim_end_matches('/').to_string()),
            );
        }
        let mut seen = HashSet::new();
        hosts.retain(|h| seen.insert(h.clone()));
        let mut asks = tokio::task::JoinSet::new();
        for host in hosts {
            let client = site.clone();
            asks.spawn(async move {
                read_directory(
                    client
                        .get(format!("{host}/directory"))
                        .send()
                        .await
                        .map_err(|e| e.to_string())?,
                )
                .await
            });
        }
        if let Some(b) = &best {
            for node in b.nodes.iter().take(NODES_ASKED) {
                let (url, pin, ua) = (node.url.clone(), node.spki(), sources.user_agent.clone());
                asks.spawn(async move {
                    let client = node_client(pin.ok_or("no pin")?, &ua)?;
                    let res = tokio::time::timeout(
                        Duration::from_secs(20),
                        client.get(format!("{url}/directory")).send(),
                    )
                    .await
                    .map_err(|_| "no answer".to_string())?
                    .map_err(|e| e.to_string())?;
                    read_directory(res).await
                });
            }
        }
        while let Some(done) = asks.join_next().await {
            if let Ok(Ok(signed)) = done {
                take(&mut best, signed, &roots, now);
            }
        }
    }

    let best = best.ok_or("No Kryoto Nodes directory could be had.")?;
    if kept_seq.is_none_or(|s| best.seq > s) {
        if let Ok(text) = serde_json::to_string(&best.signed) {
            if let Some(dir) = sources.kept.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let tmp = sources.kept.with_extension("tmp");
            let _ = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &sources.kept));
        }
    }
    Ok(best)
}

/* ── fetching an app file ─────────────────────────────────────────── */

/// Fetch `release.object` into `dest`: from the nodes, best placement first,
/// each over its pinned TLS; when every node failed, through the directory's
/// signers (a Mocha link for the key, no pass needed for `app/`: CONTRACT.md,
/// decisions 24 and 30). Either way the bytes are checked against the
/// object's SHA-256 and the release's size; nothing is left at `dest` unless
/// they matched.
pub async fn fetch_app(
    directory: &CheckedDirectory,
    release: &AppRelease,
    dest: &Path,
    user_agent: &str,
) -> Result<(), String> {
    if !is_app_key(&release.object) || release.size == 0 || release.size > MAX_APP_BYTES {
        return Err("The catalog names something that is not an app file.".into());
    }
    let want = key_from_hex(&release.object["app/".len()..]).ok_or("not an app key")?;
    let mut last = String::from("the directory lists no nodes and no signers");
    for node in directory
        .nodes_for(&release.object)
        .into_iter()
        .take(NODES_TRIED)
    {
        match fetch_from(node, release, want, dest, user_agent).await {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
    }
    for signer in directory.signers.iter().filter(|s| host_ok(s)) {
        match fetch_signed(signer, release, want, dest, user_agent).await {
            Ok(()) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(format!(
        "Neither the Kryoto Nodes nor Kryoto's storage gave the update ({last})."
    ))
}

async fn fetch_from(
    node: &NodeCert,
    release: &AppRelease,
    want: [u8; 32],
    dest: &Path,
    user_agent: &str,
) -> Result<(), String> {
    let client = node_client(node.spki().ok_or("no pin")?, user_agent)?;
    let url = format!("{}/o/{}", node.url, release.object);
    let res = tokio::time::timeout(Duration::from_secs(20), client.get(&url).send())
        .await
        .map_err(|_| "no answer".to_string())?
        .map_err(|e| e.to_string())?;
    save_checked(res, release, want, dest).await
}

/// `POST <signer> {keys:["app/<sha>"]}` without a pass, then the link it
/// answers, over ordinary TLS (it is Kryoto's storage, not a node).
async fn fetch_signed(
    signer: &str,
    release: &AppRelease,
    want: [u8; 32],
    dest: &Path,
    user_agent: &str,
) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Signed {
        #[serde(default)]
        links: BTreeMap<String, String>,
    }
    let client = reqwest::Client::builder()
        .user_agent(user_agent)
        .connect_timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())?;
    let res = tokio::time::timeout(
        Duration::from_secs(20),
        client
            .post(signer)
            .json(&serde_json::json!({ "keys": [release.object] }))
            .send(),
    )
    .await
    .map_err(|_| "the signer did not answer".to_string())?
    .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("the signer answered {}", res.status().as_u16()));
    }
    let signed: Signed = tokio::time::timeout(Duration::from_secs(20), res.json())
        .await
        .map_err(|_| "the signer stopped".to_string())?
        .map_err(|_| "the signer's answer does not read".to_string())?;
    let link = signed
        .links
        .get(&release.object)
        .filter(|l| host_ok(l))
        .ok_or("the signer has no link for it")?;
    let res = tokio::time::timeout(Duration::from_secs(20), client.get(link).send())
        .await
        .map_err(|_| "no answer".to_string())?
        .map_err(|e| e.to_string())?;
    save_checked(res, release, want, dest).await
}

/// The body of `res` into `dest`, only when it is exactly the release's size
/// and its SHA-256 is `want`.
async fn save_checked(
    mut res: reqwest::Response,
    release: &AppRelease,
    want: [u8; 32],
    dest: &Path,
) -> Result<(), String> {
    use std::io::Write as _;
    if !res.status().is_success() {
        return Err(format!("answered {}", res.status().as_u16()));
    }
    if res.content_length().is_some_and(|n| n != release.size) {
        return Err("the wrong size".into());
    }
    let part = dest.with_extension("part");
    let result = async {
        let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
        let mut got = 0u64;
        loop {
            let piece = tokio::time::timeout(Duration::from_secs(30), res.chunk())
                .await
                .map_err(|_| "it stopped sending".to_string())?
                .map_err(|e| e.to_string())?;
            let Some(piece) = piece else { break };
            got += piece.len() as u64;
            if got > release.size {
                return Err("more than its size".to_string());
            }
            hash.update(&piece);
            file.write_all(&piece).map_err(|e| e.to_string())?;
        }
        if got != release.size {
            return Err("it stopped early".into());
        }
        if hash.finish().as_ref() != want {
            return Err("damaged: its SHA-256 is not its name".into());
        }
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        let _ = std::fs::remove_file(dest);
        std::fs::rename(&part, dest).map_err(|e| e.to_string())
    }
    .await;
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// What the app's own update path needs, found through the nodes.
#[derive(Debug, Clone)]
pub struct Found {
    pub platform: String,
    pub release: AppRelease,
    pub directory: Arc<CheckedDirectory>,
}

/// The directory, then `apps.<app>.<one of platforms>`, when newer than `running`.
/// Under [`Connect::Kryoto`] there is no update from the nodes (`None`): the
/// app's own update source is the only one.
pub async fn find_update(
    sources: &Sources,
    app: &str,
    platforms: &[String],
    running: &str,
) -> Result<Option<Found>, String> {
    if !sources.connect.uses_nodes() {
        return Ok(None);
    }
    let directory = newest_directory(sources).await?;
    let Some((platform, release)) = directory.app_release(app, platforms) else {
        return Ok(None);
    };
    if !is_newer(&release.version, running) {
        return Ok(None);
    }
    Ok(Some(Found {
        platform,
        release,
        directory: Arc::new(directory),
    }))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const DEV_DIRECTORY_SEED: [u8; 32] = *b"kryoto-nodes-development-dir-ky!";

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("nodes")
    }

    /// kryoto-depot `canonical_json` for the payloads these tests sign.
    fn canonical(v: &Value) -> String {
        match v {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
                format!(
                    "{{{}}}",
                    keys.iter()
                        .map(|k| format!("{}:{}", Value::String((*k).clone()), canonical(&map[*k])))
                        .collect::<Vec<_>>()
                        .join(",")
                )
            }
            Value::Array(items) => format!(
                "[{}]",
                items.iter().map(canonical).collect::<Vec<_>>().join(",")
            ),
            other => other.to_string(),
        }
    }

    pub fn sign(payload: &Value, seed: &[u8; 32]) -> Envelope {
        let pair = ring::signature::Ed25519KeyPair::from_seed_unchecked(seed).unwrap();
        let bytes = canonical(payload).into_bytes();
        Envelope {
            payload: b64().encode(&bytes),
            sig: b64().encode(pair.sign(&bytes).as_ref()),
            key: hex::encode(ring::signature::KeyPair::public_key(&pair).as_ref()),
        }
    }

    /// A directory signed by the development keys, as kryo.to would sign it.
    pub fn directory(
        seq: u64,
        now: u64,
        nodes: &[(&[u8; 32], &str, [u8; 32])],
        apps: Value,
    ) -> SignedDirectory {
        directory_with_signers(seq, now, nodes, apps, &[])
    }

    /// [`directory`] naming `signers`.
    pub fn directory_with_signers(
        seq: u64,
        now: u64,
        nodes: &[(&[u8; 32], &str, [u8; 32])],
        apps: Value,
        signers: &[String],
    ) -> SignedDirectory {
        let dir_key = hex::encode(public_key_of(&DEV_DIRECTORY_SEED).unwrap());
        let delegation = sign(
            &serde_json::json!({"t": "delegation", "v": 1, "key": dir_key, "not_before": now - 1000, "not_after": now + 86_400 * 30}),
            &DEV_ROOT_SEED,
        );
        let certs: Vec<Envelope> = nodes
            .iter()
            .map(|(seed, url, spki)| {
                let node = hex::encode(public_key_of(seed).unwrap());
                sign(&serde_json::json!({"t": "node-cert", "v": 1, "node": node, "keeper": "k", "url": url, "tls_spki_sha256": hex::encode(spki), "region": "", "weight": 500, "max_players": 8, "not_after": now + 86_400, "public_tls": false}), &DEV_DIRECTORY_SEED)
            })
            .collect();
        let catalog = sign(
            &serde_json::json!({"t": "catalog-root", "v": 1, "seq": seq, "issued": now, "index": format!("catalog/{}", "1".repeat(64)), "images": 0, "apps": apps}),
            &DEV_DIRECTORY_SEED,
        );
        let directory = sign(
            &serde_json::json!({"t": "directory", "v": 1, "seq": seq, "issued": now, "expires": now + 86_400 * 14, "sites": ["https://kryo.to"], "hosts": [], "signers": signers, "replicas": 3, "nodes": certs, "revoked": [], "catalog": catalog, "settings": {}}),
            &DEV_DIRECTORY_SEED,
        );
        SignedDirectory {
            directory,
            delegation,
            delegations: vec![],
        }
    }

    #[test]
    fn opens_the_sites_envelopes() {
        let text = std::fs::read_to_string(fixtures().join("nodes-envelope-fixture.json"))
            .expect("the fixture");
        let file: Value = serde_json::from_str(&text).unwrap();
        let now = file["now"].as_u64().unwrap();
        let env = |name: &str| {
            serde_json::from_value::<Envelope>(file["envelopes"][name]["envelope"].clone()).unwrap()
        };
        let roots = trusted_roots();
        let dir_key = delegated_key(&env("delegation"), &roots, now).expect("the delegation opens");
        assert_eq!(
            hex::encode(dir_key),
            file["keys"]["directory"].as_str().unwrap()
        );
        let signed = SignedDirectory {
            directory: env("directory"),
            delegation: env("delegation"),
            delegations: vec![],
        };
        let checked = signed
            .check(&roots, now)
            .expect("the site's directory checks out");
        assert!(checked.seq > 0);
        // A directory key is not a root.
        assert!(delegated_key(&env("delegation"), &[dir_key], now).is_err());
        // The catalog root without `apps` reads as having none.
        assert!(checked
            .app_release("launcher", &["windows-x86_64".into()])
            .is_none());
    }

    #[test]
    fn placement_matches_the_vectors() {
        let text =
            std::fs::read_to_string(fixtures().join("nodes-vectors.json")).expect("the vectors");
        let file: Value = serde_json::from_str(&text).unwrap();
        let cases = file["cases"].as_array().unwrap();
        assert!(!cases.is_empty());
        for case in cases {
            let nodes: Vec<([u8; 32], f64)> = case["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|n| {
                    (
                        key_from_hex(n["node"].as_str().unwrap()).unwrap(),
                        n["weight"].as_f64().unwrap(),
                    )
                })
                .collect();
            let want: Vec<String> = case["holders"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| h.as_str().unwrap().to_string())
                .collect();
            let got: Vec<String> = holders(
                case["key"].as_str().unwrap(),
                &nodes,
                case["replicas"].as_u64().unwrap() as usize,
            )
            .into_iter()
            .map(hex::encode)
            .collect();
            assert_eq!(got, want, "{}", case["name"]);
        }
    }

    #[test]
    fn reads_the_apps_and_refuses_what_is_wrong() {
        let now = now();
        let sha = "ab".repeat(32);
        let apps = serde_json::json!({
            "launcher": {"windows-x86_64": {"version": "9.0.0", "pub_date": "2026-12-27T00:00:00Z", "notes": "n", "object": format!("app/{sha}"), "size": 10, "signature": "sig"}},
            "mobile": {"android-arm64-v8a": {"version": "1.0.0", "object": "packs/".to_string() + &sha, "size": 10, "signature": ""}},
        });
        let signed = directory(
            5,
            now,
            &[(&[1; 32], "https://203.0.113.5:7443", [9; 32])],
            apps,
        );
        let checked = signed.check(&trusted_roots(), now).unwrap();
        let (platform, r) = checked
            .app_release(
                "launcher",
                &["windows-x86_64-nsis".into(), "windows-x86_64".into()],
            )
            .unwrap();
        assert_eq!(
            (platform.as_str(), r.version.as_str(), r.size),
            ("windows-x86_64", "9.0.0", 10)
        );
        // Not an app/ key: never taken.
        assert!(checked
            .app_release("mobile", &["android-arm64-v8a".into()])
            .is_none());
        assert!(checked
            .app_release("forge", &["windows-x86_64".into()])
            .is_none());
        assert_eq!(checked.nodes.len(), 1);
        // Signed by a key the root never delegated: refused.
        let mut forged = signed.clone();
        forged.directory = sign(
            &serde_json::json!({"t": "directory", "v": 1, "seq": 6, "issued": now, "expires": now + 1000, "replicas": 3}),
            &[7; 32],
        );
        assert!(forged.check(&trusted_roots(), now).is_err());
        // Nothing trusted, nothing taken.
        assert!(signed.check(&[], now).is_err());
    }

    #[test]
    fn newer_versions() {
        assert!(is_newer("0.1.7", "0.1.6"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.1.6", "0.1.6"));
        assert!(!is_newer("0.1.5", "0.1.6"));
        assert!(is_newer("0.3.6", "0.3.6-preview.12"));
        assert!(!is_newer("0.3.6-preview.12", "0.3.6"));
        assert!(is_newer("0.3.6-preview.12", "0.3.6-preview.9"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert!(!is_newer("1.2", "0.1.0"));
    }

    #[test]
    fn app_keys_only() {
        assert!(is_app_key(&format!("app/{}", "0".repeat(64))));
        assert!(!is_app_key(&format!("app/{}", "A".repeat(64))));
        assert!(!is_app_key(&format!("backup/{}", "0".repeat(64))));
        assert!(!is_app_key("app/../x"));
    }

    #[test]
    fn directory_addresses() {
        assert!(host_ok("https://dir.example"));
        assert!(!host_ok("ftp://x"));
        assert_eq!(host_ok("http://localhost:8787"), cfg!(debug_assertions));
        assert!(!node_url_ok("https://x:1/path"));
    }

    /// A stand-in node over HTTPS with its own certificate: the app file comes
    /// over the pinned connection and is checked; a damaged copy, a node with
    /// another key or a wrong size never lands.
    #[test]
    fn fetches_from_a_stand_in_node_over_pinned_tls() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let body = b"a signed installer".to_vec();
            let sha = hex::encode(sha256(&body));
            let good = stand_in::Node::start(body.clone()).await;
            let damaged = stand_in::Node::start(b"a damaged installer".to_vec()).await;
            let now = now();
            let release = AppRelease {
                version: "9.0.0".into(),
                pub_date: String::new(),
                notes: String::new(),
                object: format!("app/{sha}"),
                size: body.len() as u64,
                signature: String::new(),
            };
            let dir = tempfile_dir();
            let dest = dir.join("update.bin");

            // The good node alone: fetched and checked.
            let checked = directory(
                1,
                now,
                &[(&[1; 32], &good.url, good.spki)],
                serde_json::json!({}),
            )
            .check(&trusted_roots(), now)
            .unwrap();
            fetch_app(&checked, &release, &dest, "test")
                .await
                .expect("fetched");
            assert_eq!(std::fs::read(&dest).unwrap(), body);
            std::fs::remove_file(&dest).unwrap();

            // The damaged one alone: refused, nothing left behind.
            let checked = directory(
                2,
                now,
                &[(&[2; 32], &damaged.url, damaged.spki)],
                serde_json::json!({}),
            )
            .check(&trusted_roots(), now)
            .unwrap();
            let err = fetch_app(&checked, &release, &dest, "test")
                .await
                .unwrap_err();
            assert!(err.contains("size") || err.contains("damaged"), "{err}");
            assert!(!dest.exists() && !dest.with_extension("part").exists());

            // The good node named with another node's pin: the handshake fails.
            let checked = directory(
                3,
                now,
                &[(&[1; 32], &good.url, damaged.spki)],
                serde_json::json!({}),
            )
            .check(&trusted_roots(), now)
            .unwrap();
            assert!(fetch_app(&checked, &release, &dest, "test").await.is_err());
            assert!(!dest.exists());

            // Both: whichever comes first, the good copy lands.
            let checked = directory(
                4,
                now,
                &[
                    (&[2; 32], &damaged.url, damaged.spki),
                    (&[1; 32], &good.url, good.spki),
                ],
                serde_json::json!({}),
            )
            .check(&trusted_roots(), now)
            .unwrap();
            fetch_app(&checked, &release, &dest, "test")
                .await
                .expect("the good node");
            assert_eq!(std::fs::read(&dest).unwrap(), body);
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    /// Every node fails: the directory's signer gives a link to Kryoto's
    /// storage, asked without a pass, and the file from there is checked the
    /// same way (a damaged one never lands).
    #[test]
    fn falls_back_to_the_signers_when_every_node_fails() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let body = b"a signed installer".to_vec();
            let sha = hex::encode(sha256(&body));
            let release = AppRelease {
                version: "9.0.0".into(),
                pub_date: String::new(),
                notes: String::new(),
                object: format!("app/{sha}"),
                size: body.len() as u64,
                signature: String::new(),
            };
            let damaged = stand_in::Node::start(b"a damaged installer".to_vec()).await;
            let good = stand_in::Signer::start(release.object.clone(), body.clone()).await;
            let bad =
                stand_in::Signer::start(release.object.clone(), b"a damaged installer!".to_vec())
                    .await;
            let now = now();
            let dir = tempfile_dir();
            let dest = dir.join("update.bin");

            // The node is damaged, the first signer's file too, the second one's is right.
            let signed = directory_with_signers(
                1,
                now,
                &[(&[2; 32], &damaged.url, damaged.spki)],
                serde_json::json!({}),
                &[bad.url.clone(), good.url.clone()],
            );
            let checked = signed.check(&trusted_roots(), now).unwrap();
            assert_eq!(checked.signers.len(), 2);
            fetch_app(&checked, &release, &dest, "test")
                .await
                .expect("through the signer");
            assert_eq!(std::fs::read(&dest).unwrap(), body);
            let asked = good.asked();
            assert_eq!(asked.len(), 1);
            assert_eq!(asked[0].0, serde_json::json!({ "keys": [release.object] }));
            assert!(!asked[0].1, "an app/ key is asked for without a pass");
            std::fs::remove_file(&dest).unwrap();

            // Only the damaged signer: refused, nothing left behind.
            let checked = directory_with_signers(
                2,
                now,
                &[],
                serde_json::json!({}),
                std::slice::from_ref(&bad.url),
            )
            .check(&trusted_roots(), now)
            .unwrap();
            assert!(fetch_app(&checked, &release, &dest, "test").await.is_err());
            assert!(!dest.exists() && !dest.with_extension("part").exists());

            // A signer address that is not https (outside a debug build's localhost) is never asked.
            let checked = directory_with_signers(
                3,
                now,
                &[],
                serde_json::json!({}),
                &["ftp://x/nodes/sign".into()],
            )
            .check(&trusted_roots(), now)
            .unwrap();
            assert!(fetch_app(&checked, &release, &dest, "test").await.is_err());
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    /// The whole chain with kryo.to down: the kept directory names a node,
    /// the node serves a newer directory, its catalog names a newer launcher.
    #[test]
    fn finds_an_update_through_a_node_when_the_site_is_down() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let now = now();
            let sha = "cd".repeat(32);
            let apps = serde_json::json!({"launcher": {"windows-x86_64": {"version": "9.9.9", "object": format!("app/{sha}"), "size": 3, "signature": "s"}}});
            // The node serves directory 8, which names itself.
            let node = stand_in::Node::start(Vec::new()).await;
            let newer = directory(8, now, &[(&[1; 32], &node.url, node.spki)], apps);
            node.set_directory(serde_json::to_vec(&newer).unwrap());
            let older = directory(7, now, &[(&[1; 32], &node.url, node.spki)], serde_json::json!({}));
            let dir = tempfile_dir();
            let kept = dir.join("directory.json");
            std::fs::write(&kept, serde_json::to_string(&older).unwrap()).unwrap();
            let sources = Sources { connect: Connect::Auto, site: "https://127.0.0.1:9".into(), worker: String::new(), kept: kept.clone(), built_in: "null", user_agent: "test".into() };
            let found = find_update(&sources, "launcher", &["windows-x86_64".into()], "0.1.6").await.unwrap().expect("an update");
            assert_eq!((found.release.version.as_str(), found.directory.seq), ("9.9.9", 8));
            // The newer directory was kept.
            let kept_now: SignedDirectory = serde_json::from_str(&std::fs::read_to_string(&kept).unwrap()).unwrap();
            assert_eq!(kept_now, newer);
            // Not newer than the running version: nothing.
            assert!(find_update(&sources, "launcher", &["windows-x86_64".into()], "9.9.9").await.unwrap().is_none());
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    /// The setting's words: only "kryoto" is Only Kryoto's servers; none or junk is Automatic.
    #[test]
    fn connect_reads_the_setting() {
        assert_eq!(Connect::from_setting("kryoto"), Connect::Kryoto);
        assert_eq!(Connect::from_setting(" Kryoto "), Connect::Kryoto);
        for other in ["auto", "", "nodes", "kryoto-only", "KRYO"] {
            assert_eq!(Connect::from_setting(other), Connect::Auto, "{other:?}");
        }
        assert_eq!(Connect::default(), Connect::Auto);
        for c in [Connect::Auto, Connect::Kryoto] {
            assert_eq!(Connect::from_setting(c.as_str()), c);
            assert_eq!(serde_json::to_value(c).unwrap(), serde_json::json!(c.as_str()));
        }
        assert!(Connect::Auto.uses_nodes() && !Connect::Kryoto.uses_nodes());
    }

    /// Only Kryoto's servers: the same setup that finds an update through a
    /// node above finds nothing, asks no node (the kept directory stays the
    /// older one, so the node's newer one was never fetched) and gives no
    /// directory. Back on Automatic, the node is used again.
    #[test]
    fn only_kryotos_servers_never_asks_a_node() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let now = now();
            let sha = "cd".repeat(32);
            let apps = serde_json::json!({"launcher": {"windows-x86_64": {"version": "9.9.9", "object": format!("app/{sha}"), "size": 3, "signature": "s"}}});
            let node = stand_in::Node::start(Vec::new()).await;
            let newer = directory(8, now, &[(&[1; 32], &node.url, node.spki)], apps);
            node.set_directory(serde_json::to_vec(&newer).unwrap());
            let older = directory(7, now, &[(&[1; 32], &node.url, node.spki)], serde_json::json!({}));
            let dir = tempfile_dir();
            let kept = dir.join("directory.json");
            let older_text = serde_json::to_string(&older).unwrap();
            std::fs::write(&kept, &older_text).unwrap();
            // The built-in copy names the node too: it is not read either.
            let built_in: &'static str = Box::leak(serde_json::to_string(&newer).unwrap().into_boxed_str());
            let mut sources = Sources { connect: Connect::Kryoto, site: "https://127.0.0.1:9".into(), worker: node.url.clone(), kept: kept.clone(), built_in, user_agent: "test".into() };

            assert!(find_update(&sources, "launcher", &["windows-x86_64".into()], "0.1.6").await.unwrap().is_none());
            assert_eq!(newest_directory(&sources).await.unwrap_err(), KRYOTO_ONLY);
            assert_eq!(std::fs::read_to_string(&kept).unwrap(), older_text, "the kept directory is untouched");

            sources.connect = Connect::Auto;
            let found = find_update(&sources, "launcher", &["windows-x86_64".into()], "0.1.6").await.unwrap().expect("an update");
            assert_eq!(found.directory.seq, 8);
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    fn tempfile_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kryoto-nodes-test-{}-{}",
            std::process::id(),
            rand_suffix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn rand_suffix() -> String {
        let mut b = [0u8; 8];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).unwrap();
        hex::encode(b)
    }

    /// A stand-in Kryoto Node: HTTPS with a certificate made for the test,
    /// `GET /o/<key>` answers the body, `GET /directory` the directory set.
    pub mod stand_in {
        use std::sync::{Arc, Mutex};

        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        pub struct Node {
            pub url: String,
            pub spki: [u8; 32],
            directory: Arc<Mutex<Vec<u8>>>,
        }

        /// A stand-in for dl.kryo.to's `/nodes/sign` and Mocha, plain HTTP on
        /// 127.0.0.1 (a debug build takes that): `POST /nodes/sign` answers a
        /// link for `key`, `GET /mocha/file` the body. It notes each sign
        /// request's body and whether it carried an Authorization header.
        pub struct Signer {
            pub url: String,
            asked: Arc<Mutex<Vec<(serde_json::Value, bool)>>>,
        }

        impl Signer {
            pub async fn start(key: String, body: Vec<u8>) -> Signer {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
                let asked = Arc::new(Mutex::new(Vec::new()));
                let (noted, link) = (asked.clone(), format!("{base}/mocha/file"));
                tokio::spawn(async move {
                    while let Ok((mut socket, _)) = listener.accept().await {
                        let (key, body, noted, link) =
                            (key.clone(), body.clone(), noted.clone(), link.clone());
                        tokio::spawn(async move {
                            let mut got = Vec::new();
                            let mut buf = [0u8; 4096];
                            let head_end = loop {
                                match socket.read(&mut buf).await {
                                    Ok(0) | Err(_) => return,
                                    Ok(n) => got.extend_from_slice(&buf[..n]),
                                }
                                if let Some(i) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                                    break i + 4;
                                }
                            };
                            let head =
                                String::from_utf8_lossy(&got[..head_end]).to_ascii_lowercase();
                            let length: usize = head
                                .lines()
                                .find_map(|l| l.strip_prefix("content-length:"))
                                .and_then(|v| v.trim().parse().ok())
                                .unwrap_or(0);
                            while got.len() < head_end + length {
                                match socket.read(&mut buf).await {
                                    Ok(0) | Err(_) => return,
                                    Ok(n) => got.extend_from_slice(&buf[..n]),
                                }
                            }
                            let answer = if head.starts_with("post /nodes/sign ") {
                                let sent: serde_json::Value =
                                    serde_json::from_slice(&got[head_end..head_end + length])
                                        .unwrap_or_default();
                                noted
                                    .lock()
                                    .unwrap()
                                    .push((sent, head.contains("\nauthorization:")));
                                serde_json::to_vec(
                                    &serde_json::json!({ "links": { key: link }, "failed": [] }),
                                )
                                .unwrap()
                            } else if head.starts_with("get /mocha/file ") {
                                body
                            } else {
                                let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                                return;
                            };
                            let _ = socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", answer.len()).as_bytes()).await;
                            let _ = socket.write_all(&answer).await;
                            let _ = socket.shutdown().await;
                        });
                    }
                });
                Signer {
                    url: format!("{base}/nodes/sign"),
                    asked,
                }
            }

            pub fn asked(&self) -> Vec<(serde_json::Value, bool)> {
                self.asked.lock().unwrap().clone()
            }
        }

        impl Node {
            pub async fn start(body: Vec<u8>) -> Node {
                let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
                let der = cert.cert.der().clone();
                let spki = super::super::tls::spki_sha256(&der).unwrap();
                let key =
                    rustls::pki_types::PrivateKeyDer::Pkcs8(cert.key_pair.serialize_der().into());
                let config = rustls::ServerConfig::builder_with_provider(Arc::new(
                    rustls::crypto::ring::default_provider(),
                ))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![der], key)
                .unwrap();
                let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let url = format!(
                    "https://127.0.0.1:{}",
                    listener.local_addr().unwrap().port()
                );
                let directory = Arc::new(Mutex::new(Vec::new()));
                let served = directory.clone();
                tokio::spawn(async move {
                    while let Ok((socket, _)) = listener.accept().await {
                        let (acceptor, body, served) =
                            (acceptor.clone(), body.clone(), served.clone());
                        tokio::spawn(async move {
                            let Ok(mut tls) = acceptor.accept(socket).await else {
                                return;
                            };
                            let mut head = Vec::new();
                            let mut buf = [0u8; 1024];
                            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                                match tls.read(&mut buf).await {
                                    Ok(0) | Err(_) => return,
                                    Ok(n) => head.extend_from_slice(&buf[..n]),
                                }
                            }
                            let line = String::from_utf8_lossy(&head)
                                .lines()
                                .next()
                                .unwrap_or_default()
                                .to_string();
                            let path = line.split(' ').nth(1).unwrap_or_default().to_string();
                            let answer = if path == "/directory" {
                                served.lock().unwrap().clone()
                            } else if path.starts_with("/o/app/") {
                                body
                            } else {
                                let _ = tls.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                                return;
                            };
                            let _ = tls.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", answer.len()).as_bytes()).await;
                            let _ = tls.write_all(&answer).await;
                            let _ = tls.shutdown().await;
                        });
                    }
                });
                Node {
                    url,
                    spki,
                    directory,
                }
            }

            pub fn set_directory(&self, bytes: Vec<u8>) {
                *self.directory.lock().unwrap() = bytes;
            }
        }
    }
}
