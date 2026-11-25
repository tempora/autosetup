//! Signed self-updates from GitHub Releases (tauri-plugin-updater, NSIS).
//!
//! build.ps1 puts the release signing key's public half (its .pub file) into
//! the updater config of a release build; without it, and in the debug
//! flavour, updates are off. The manifest (`latest.json`, written by
//! build.ps1) is fetched with a short
//! timeout; a release is offered only when its version is newer and its
//! installer's signature, including the version it was signed for, checks
//! out. The startup check runs once in the background after STARTUP_DELAY
//! and never blocks or complains when offline; a manual check reports what
//! happened. A version the driver dismissed is not announced again, though
//! it stays installable from About. Installing runs the NSIS installer in
//! passive mode, which closes the app and starts the new version.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Runtime};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::app::App;

pub const TIMEOUT: Duration = Duration::from_secs(8);
pub const STARTUP_DELAY: Duration = Duration::from_secs(5);
const DISMISSED: &str = "update_dismissed";

// Whether this build can update: a release build with a public key in its updater config.
pub fn configured<R: Runtime>(app: &AppHandle<R>) -> bool {
    !cfg!(feature = "debug-build")
        && app.config().plugins.0.get("updater").and_then(|u| u.get("pubkey")).and_then(serde_json::Value::as_str).is_some_and(|k| !k.trim().is_empty())
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Offer {
    pub version: String,
    pub notes: Option<String>,
    pub date: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct UpdateState {
    pub enabled: bool,
    pub current: String,
    pub checking: bool,
    pub checked: bool,
    pub available: Option<Offer>,
    // The offered version was dismissed: About shows it, the header doesn't.
    pub dismissed: bool,
    pub error: Option<String>,
    // Download progress 0..1 while installing.
    pub installing: Option<f64>,
}

#[derive(Default)]
pub struct Updates {
    state: Mutex<UpdateState>,
    pending: Mutex<Option<Update>>,
}

impl Updates {
    pub fn new(current: &str) -> Self {
        Self { state: Mutex::new(UpdateState { current: current.into(), ..UpdateState::default() }), pending: Mutex::new(None) }
    }

    pub fn enable(&self, on: bool) {
        self.state().enabled = on;
    }

    pub fn state(&self) -> MutexGuard<'_, UpdateState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

// Asks the configured endpoint for a newer signed release.
pub async fn fetch<R: Runtime>(app: &AppHandle<R>) -> Result<Option<Update>, String> {
    let updater = app.updater_builder().timeout(TIMEOUT).build().map_err(|e| e.to_string())?;
    updater.check().await.map_err(|e| e.to_string())
}

/* Checks and records the result.  `quiet` (startup): a failure is kept for
   About but not shown as an error state change the header reacts to.  */
pub async fn check<R: Runtime>(app: &AppHandle<R>, core: &Arc<App>, updates: &Updates, quiet: bool) -> UpdateState {
    if !updates.state().enabled {
        return updates.state().clone();
    }
    updates.state().checking = true;
    let result = fetch(app).await;
    let dismissed: Option<String> = core.store().setting(DISMISSED).ok().flatten();
    let mut st = updates.state();
    st.checking = false;
    st.checked = true;
    match result {
        Ok(found) => {
            st.error = None;
            st.available = found.as_ref().map(|u| Offer {
                version: u.version.clone(),
                notes: u.body.clone().filter(|b| !b.trim().is_empty()),
                date: u.date.map(|d| d.date().to_string()),
            });
            st.dismissed = st.available.as_ref().is_some_and(|o| dismissed.as_deref() == Some(o.version.as_str()));
            *updates.pending.lock().unwrap_or_else(|e| e.into_inner()) = found;
        }
        Err(e) if quiet => st.error = Some(e),
        Err(e) => {
            st.error = Some(e);
            st.available = None;
        }
    }
    st.clone()
}

pub fn dismiss(core: &App, updates: &Updates) -> Result<UpdateState, String> {
    let mut st = updates.state();
    if let Some(o) = &st.available {
        core.store().put_setting(DISMISSED, &o.version).map_err(|e| e.to_string())?;
        st.dismissed = true;
    }
    Ok(st.clone())
}

// Downloads and verifies the pending release, then hands over to its installer.
pub async fn install(updates: &Updates) -> Result<(), String> {
    let update = updates.pending.lock().unwrap_or_else(|e| e.into_inner()).clone().ok_or("No update to install; check again")?;
    updates.state().installing = Some(0.0);
    let mut done = 0usize;
    let bytes = update
        .download(
            |chunk, total| {
                done += chunk;
                if let Some(t) = total.filter(|&t| t > 0) {
                    updates.state().installing = Some(done as f64 / t as f64);
                }
            },
            || {},
        )
        .await;
    let bytes = match bytes {
        Ok(b) => b,
        Err(e) => {
            let mut st = updates.state();
            st.installing = None;
            st.error = Some(e.to_string());
            return Err(e.to_string());
        }
    };
    update.install(bytes).map_err(|e| {
        updates.state().installing = None;
        e.to_string()
    })
}

#[cfg(test)]
mod tests {
    /* The updater as configured here (tauri.conf.json's updater block, with
       requireSignedVersion) against a local server: a newer signed release
       is offered and verifies; an equal or older one isn't offered; a
       tampered installer, a signature for another version, a manifest that
       doesn't parse and an endpoint that doesn't answer all fail without
       hanging. Keys and signatures are made in the test.  */

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use base64::Engine;
    use serde_json::{json, Value};
    use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime};
    use tauri::{App, Url};
    use tauri_plugin_updater::UpdaterExt;

    const CURRENT: &str = "0.5.0";
    const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

    struct Keys {
        public: String,
        kp: minisign::KeyPair,
    }

    fn keys() -> Keys {
        let kp = minisign::KeyPair::generate_unencrypted_keypair().unwrap();
        let public = B64.encode(kp.pk.to_box().unwrap().to_string());
        Keys { public, kp }
    }

    // A signature as the Tauri CLI writes it: version in the trusted comment.
    fn sign(k: &Keys, data: &[u8], version: &str) -> String {
        let comment = format!("timestamp:1795600000\tfile:autosetup_{version}_x64-setup.exe\tversion:{version}");
        let sig = minisign::sign(Some(&k.kp.pk), &k.kp.sk, std::io::Cursor::new(data), Some(&comment), Some("signature from tauri secret key")).unwrap();
        B64.encode(sig.to_string())
    }

    // Serves `/latest.json` and `/setup.exe` until dropped; returns the base URL.
    fn serve(manifest: Vec<u8>, payload: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (manifest, payload) = (Arc::new(manifest), Arc::new(payload));
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]);
                let body: &[u8] = if head.starts_with("GET /latest.json") { &manifest } else { &payload };
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
                let _ = s.write_all(body);
            }
        });
        base
    }

    fn manifest(base: &str, version: &str, signature: &str) -> Vec<u8> {
        json!({
            "version": version,
            "notes": "Changelog\n- Fixed something",
            "pub_date": "2026-11-25T12:00:00Z",
            "platforms": {"windows-x86_64": {"signature": signature, "url": format!("{base}/setup.exe")}}
        })
        .to_string()
        .into_bytes()
    }

    fn app() -> App<MockRuntime> {
        app_at(CURRENT)
    }

    // A mock app at `version` with the shipped updater config, made to accept plain http for the local server.
    fn app_at(version: &str) -> App<MockRuntime> {
        let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let mut updater = conf["plugins"]["updater"].clone();
        updater["dangerousInsecureTransportProtocol"] = json!(true);
        let mut ctx = mock_context(noop_assets());
        ctx.package_info_mut().version = version.parse().unwrap();
        ctx.config_mut().plugins.0.insert("updater".into(), updater);
        mock_builder().plugin(tauri_plugin_updater::Builder::new().build()).build(ctx).unwrap()
    }

    fn check(app: &App<MockRuntime>, key: &str, endpoint: &str) -> Result<Option<tauri_plugin_updater::Update>, String> {
        let updater = app
            .updater_builder()
            .endpoints(vec![Url::parse(endpoint).unwrap()])
            .unwrap()
            .pubkey(key)
            .timeout(Duration::from_secs(2))
            .build()
            .unwrap();
        tauri::async_runtime::block_on(updater.check()).map_err(|e| e.to_string())
    }

    fn download(u: &tauri_plugin_updater::Update) -> Result<Vec<u8>, String> {
        tauri::async_runtime::block_on(u.download(|_, _| {}, || {})).map_err(|e| e.to_string())
    }

    #[test]
    fn shipped_config_requires_signed_versions_and_passive_install() {
        let conf: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let u = &conf["plugins"]["updater"];
        assert_eq!(u["requireSignedVersion"], true);
        assert_eq!(u["windows"]["installMode"], "passive");
        assert!(u["endpoints"][0].as_str().unwrap().starts_with("https://"));
        assert_eq!(conf["bundle"]["createUpdaterArtifacts"], true);
        assert_eq!(conf["bundle"]["targets"], json!(["nsis"]));
    }

    #[test]
    fn a_newer_signed_release_is_offered_and_its_installer_verifies() {
        let k = keys();
        let payload = b"MZ pretend installer".to_vec();
        let sig = sign(&k, &payload, "0.5.1");
        let base = serve(Vec::new(), payload.clone());
        let base = serve(manifest(&base, "0.5.1", &sig), payload.clone());
        let app = app();
        let u = check(&app, &k.public, &format!("{base}/latest.json")).unwrap().expect("0.5.1 offered over 0.5.0");
        assert_eq!((u.version.as_str(), u.current_version.as_str()), ("0.5.1", CURRENT));
        assert_eq!(u.body.as_deref(), Some("Changelog\n- Fixed something"));
        assert_eq!(download(&u).unwrap(), payload);
    }

    #[test]
    fn equal_and_older_versions_are_not_offered() {
        let k = keys();
        let app = app();
        for v in [CURRENT, "0.4.9", "0.5.0-beta.1"] {
            let base = serve(manifest("http://127.0.0.1:9", v, &sign(&k, b"x", v)), Vec::new());
            assert!(check(&app, &k.public, &format!("{base}/latest.json")).unwrap().is_none(), "{v} offered over {CURRENT}");
        }
    }

    #[test]
    fn tampered_installers_and_mismatched_signatures_are_refused() {
        let (k, other) = (keys(), keys());
        let app = app();
        let good = b"MZ real installer".to_vec();
        for (why, served, sig) in [
            ("tampered installer", b"MZ evil installer".to_vec(), sign(&k, &good, "0.5.1")),
            ("signed for another version", good.clone(), sign(&k, &good, "0.4.0")),
            ("signed with another key", good.clone(), sign(&other, &good, "0.5.1")),
        ] {
            let files = serve(Vec::new(), served);
            let base = serve(manifest(&files, "0.5.1", &sig), Vec::new());
            let u = check(&app, &k.public, &format!("{base}/latest.json")).unwrap().expect("offered");
            assert!(download(&u).is_err(), "{why} accepted");
        }
    }

    #[test]
    fn a_broken_manifest_or_a_silent_endpoint_fails_quickly() {
        let k = keys();
        let app = app();
        let base = serve(b"<html>not json</html>".to_vec(), Vec::new());
        assert!(check(&app, &k.public, &format!("{base}/latest.json")).is_err());
        // Accepts the connection and never answers.
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = silent.local_addr().unwrap();
        std::thread::spawn(move || {
            let _held: Vec<_> = silent.incoming().flatten().take(4).collect();
            std::thread::sleep(Duration::from_secs(30));
        });
        let t = Instant::now();
        assert!(check(&app, &k.public, &format!("http://{addr}/latest.json")).is_err());
        assert!(t.elapsed() < Duration::from_secs(6), "waited {:?}", t.elapsed());
        // Nothing listening.
        let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert!(check(&app, &k.public, &format!("http://{closed}/latest.json")).is_err());
    }

    /* What build.ps1 made (AUTOSETUP_TEST_BUNDLE: the nsis folder; AUTOSETUP_TEST_PUBKEY: the
       signing key's .pub file): an older app is offered this version from the real
       latest.json and accepts the real installer's signature. Only the download URL is
       pointed at a local server.  */
    #[test]
    #[ignore = "needs a release bundle from build.ps1 (AUTOSETUP_TEST_BUNDLE, AUTOSETUP_TEST_PUBKEY)"]
    fn the_built_manifest_and_installer_update_an_older_app() {
        let dir = std::path::PathBuf::from(std::env::var("AUTOSETUP_TEST_BUNDLE").expect("AUTOSETUP_TEST_BUNDLE"));
        let key = std::fs::read_to_string(std::env::var("AUTOSETUP_TEST_PUBKEY").expect("AUTOSETUP_TEST_PUBKEY")).unwrap().trim().to_string();
        let raw = std::fs::read(dir.join("latest.json")).unwrap();
        assert_ne!(&raw[..3], b"\xEF\xBB\xBF", "latest.json starts with a byte order mark");
        let mut m: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(m["version"], env!("CARGO_PKG_VERSION"));
        assert!(m["notes"].as_str().is_some_and(|n| !n.is_empty()), "no release notes");
        let url = m["platforms"]["windows-x86_64"]["url"].as_str().unwrap().to_string();
        let name = url.rsplit('/').next().unwrap();
        assert!(url.starts_with(&format!("https://github.com/tempora/autosetup/releases/download/v{}/", env!("CARGO_PKG_VERSION"))), "{url}");
        let exe = std::fs::read(dir.join(name)).unwrap();
        let files = serve(Vec::new(), exe.clone());
        m["platforms"]["windows-x86_64"]["url"] = json!(format!("{files}/setup.exe"));
        let base = serve(m.to_string().into_bytes(), Vec::new());
        let app = app_at("0.0.1");
        let u = check(&app, &key, &format!("{base}/latest.json")).unwrap().expect("offered to 0.0.1");
        assert_eq!(u.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(download(&u).unwrap().len(), exe.len());
        println!("{name}: {} bytes, signature and signed version accepted", exe.len());
    }
}
