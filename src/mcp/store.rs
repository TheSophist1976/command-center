//! Persistent auth state for the remote MCP endpoint: passphrase hash,
//! registered OAuth clients, auth codes and tokens, in one 0600 JSON file.
//! Secrets are stored only as hashes (argon2 for the passphrase, SHA-256 hex
//! for codes and tokens).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MIN_PASSPHRASE_LEN: usize = 12;
const CODE_TTL: i64 = 300;
const ACCESS_TTL: i64 = 3600;
const LOCKOUT_WINDOW: i64 = 900;
const LOCKOUT_FAILURES: usize = 5;
/// Rotated-out refresh records are kept (for reuse detection) this long past access expiry.
const RETIRED_KEEP: i64 = 30 * 24 * 3600;
/// A refresh token is valid this long from issuance; rotation issues a fresh period.
const REFRESH_TTL: i64 = 30 * 24 * 3600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Client {
    pub client_id: String,
    pub redirect_uris: Vec<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TokenPair {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: u64,
}

#[derive(Serialize, Deserialize)]
struct CodeRec {
    hash: String,
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    expires: i64,
}

#[derive(Serialize, Deserialize)]
struct TokenRec {
    client_id: String,
    access_hash: String,
    access_expires: i64,
    refresh_hash: String,
    /// Unix time after which the refresh token is no longer accepted.
    #[serde(default)]
    refresh_expires: i64,
    /// True once this refresh token has been exchanged; presenting it again is reuse.
    refresh_used: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Data {
    passphrase_hash: Option<String>,
    clients: Vec<Client>,
    codes: Vec<CodeRec>,
    tokens: Vec<TokenRec>,
    failures: Vec<i64>,
}

/// Error returned by `register_client_capped` when the cap is hit.
pub const CLIENT_CAP_REACHED: &str = "client cap reached";

pub struct Store {
    path: PathBuf,
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn sha256_hex(s: &str) -> String {
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{:02x}", b)).collect()
}

fn random_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|e| format!("Random source failed: {}", e))?;
    Ok(buf)
}

fn random_token() -> Result<String, String> {
    Ok(URL_SAFE_NO_PAD.encode(random_bytes::<32>()?))
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

impl Store {
    pub fn open(path: &Path) -> Store {
        Store { path: path.to_path_buf() }
    }

    /// `mcp-auth.json` next to the config file (honors `TASK_CONFIG_FILE`).
    pub fn default_path() -> Result<PathBuf, String> {
        let dir = crate::config::config_path()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .ok_or("Config directory unavailable on this platform".to_string())?;
        Ok(dir.join("mcp-auth.json"))
    }

    /// Advisory lock on a sibling `mcp-auth.lock`, held until the returned file is dropped.
    /// Works across processes (the CLI and `task serve`) and across handles in one process.
    fn lock(&self, exclusive: bool) -> Result<fs::File, String> {
        use std::os::unix::fs::OpenOptionsExt;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed to create directory: {}", e))?;
        }
        let f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(self.path.with_extension("lock"))
            .map_err(|e| format!("Failed to open MCP auth lock: {}", e))?;
        let r = if exclusive { f.lock() } else { f.lock_shared() };
        r.map_err(|e| format!("Failed to lock MCP auth file: {}", e))?;
        Ok(f)
    }

    fn load(&self) -> Result<Data, String> {
        match fs::read_to_string(&self.path) {
            Ok(s) => serde_json::from_str(&s).map_err(|e| format!("Corrupt MCP auth file: {}", e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Data::default()),
            Err(e) => Err(format!("Failed to read MCP auth file: {}", e)),
        }
    }

    fn save(&self, data: &Data) -> Result<(), String> {
        use std::os::unix::fs::OpenOptionsExt;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed to create directory: {}", e))?;
        }
        let json = serde_json::to_string_pretty(data).map_err(|e| e.to_string())?;
        let tmp = self.path.with_extension(format!(
            "json.{}.{}.tmp",
            std::process::id(),
            URL_SAFE_NO_PAD.encode(random_bytes::<6>()?)
        ));
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("Failed to write MCP auth file: {}", e))?;
        let written = f
            .write_all(json.as_bytes())
            .and_then(|_| f.sync_all())
            .map_err(|e| format!("Failed to write MCP auth file: {}", e));
        drop(f);
        let result = written.and_then(|_| {
            fs::rename(&tmp, &self.path).map_err(|e| format!("Failed to replace MCP auth file: {}", e))
        });
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    /// Load, mutate, and save. The closure's `Err` aborts without saving.
    fn update<T>(&self, f: impl FnOnce(&mut Data) -> Result<T, String>) -> Result<T, String> {
        let _guard = self.lock(true)?;
        let mut data = self.load()?;
        let out = f(&mut data)?;
        self.save(&data)?;
        Ok(out)
    }

    /// Load, mutate, and save only when the closure says so (second tuple field),
    /// whatever the result. A request that matches nothing must not touch the file.
    fn update_if<T>(&self, f: impl FnOnce(&mut Data) -> (Result<T, String>, bool)) -> Result<T, String> {
        let _guard = self.lock(true)?;
        let mut data = self.load()?;
        let (out, save) = f(&mut data);
        if save {
            self.save(&data)?;
        }
        out
    }

    fn read(&self) -> Data {
        let Ok(_guard) = self.lock(false) else { return Data::default() };
        self.load().unwrap_or_default()
    }

    // -- passphrase --

    pub fn set_passphrase(&self, pw: &str) -> Result<(), String> {
        if pw.chars().count() < MIN_PASSPHRASE_LEN {
            return Err(format!("Passphrase must be at least {} characters.", MIN_PASSPHRASE_LEN));
        }
        let salt = SaltString::encode_b64(&random_bytes::<16>()?).map_err(|e| e.to_string())?;
        let hash = Argon2::default()
            .hash_password(pw.as_bytes(), &salt)
            .map_err(|e| format!("Failed to hash passphrase: {}", e))?
            .to_string();
        self.update(|d| {
            d.passphrase_hash = Some(hash);
            Ok(())
        })
    }

    pub fn check_passphrase(&self, pw: &str) -> bool {
        let Some(stored) = self.read().passphrase_hash else { return false };
        let Ok(parsed) = PasswordHash::new(&stored) else { return false };
        Argon2::default().verify_password(pw.as_bytes(), &parsed).is_ok()
    }

    pub fn has_passphrase(&self) -> bool {
        self.read().passphrase_hash.is_some()
    }

    // -- clients --

    pub fn register_client(&self, redirect_uris: Vec<String>, name: Option<String>) -> Result<Client, String> {
        self.register_client_capped(usize::MAX, redirect_uris, name)
    }

    /// Registers a client only if fewer than `max` exist, checked inside the same locked
    /// load-modify-save. A full store yields `Err(CLIENT_CAP_REACHED)`.
    pub fn register_client_capped(&self, max: usize, redirect_uris: Vec<String>, name: Option<String>) -> Result<Client, String> {
        if redirect_uris.is_empty() {
            return Err("At least one redirect URI is required.".to_string());
        }
        let client = Client { client_id: random_token()?, redirect_uris, name };
        let c = client.clone();
        self.update(|d| {
            if d.clients.len() >= max {
                return Err(CLIENT_CAP_REACHED.to_string());
            }
            d.clients.push(c);
            Ok(())
        })?;
        Ok(client)
    }

    pub fn get_client(&self, id: &str) -> Option<Client> {
        self.read().clients.into_iter().find(|c| c.client_id == id)
    }

    // -- authorization codes --

    pub fn issue_code(&self, client_id: &str, redirect_uri: &str, code_challenge: &str) -> Result<String, String> {
        let code = random_token()?;
        let rec = CodeRec {
            hash: sha256_hex(&code),
            client_id: client_id.to_string(),
            redirect_uri: redirect_uri.to_string(),
            code_challenge: code_challenge.to_string(),
            expires: now() + CODE_TTL,
        };
        self.update(|d| {
            let t = now();
            d.codes.retain(|c| c.expires > t);
            d.codes.push(rec);
            Ok(())
        })?;
        Ok(code)
    }

    pub fn redeem_code(
        &self,
        code: &str,
        client_id: &str,
        redirect_uri: &str,
        code_verifier: &str,
    ) -> Result<TokenPair, String> {
        let hash = sha256_hex(code);
        self.update_if(|d| {
            let t = now();
            // Unknown code: nothing to burn, so nothing is written.
            let Some(idx) = d.codes.iter().position(|c| c.hash == hash) else {
                return (Err("invalid_grant".to_string()), false);
            };
            // Single use: removed (and saved) whether or not the checks below pass.
            let rec = d.codes.remove(idx);
            if rec.expires <= t
                || rec.client_id != client_id
                || rec.redirect_uri != redirect_uri
                || pkce_challenge(code_verifier) != rec.code_challenge
            {
                return (Err("invalid_grant".to_string()), true);
            }
            (mint(d, client_id, t), true)
        })
    }

    // -- tokens --

    pub fn refresh(&self, refresh_token: &str, client_id: &str) -> Result<TokenPair, String> {
        self.refresh_at(refresh_token, client_id, now())
    }

    fn refresh_at(&self, refresh_token: &str, client_id: &str, t: i64) -> Result<TokenPair, String> {
        let hash = sha256_hex(refresh_token);
        self.update_if(|d| {
            // Unknown token (or wrong client): nothing to change, nothing is written.
            let Some(idx) = d.tokens.iter().position(|r| r.refresh_hash == hash && r.client_id == client_id) else {
                return (Err("invalid_grant".to_string()), false);
            };
            if d.tokens[idx].refresh_used {
                // Reuse of a rotated-out token: assume theft, revoke the family.
                d.tokens.retain(|r| r.client_id != client_id);
                return (Err("invalid_grant".to_string()), true);
            }
            if d.tokens[idx].refresh_expires <= t {
                d.tokens.retain(|r| r.refresh_expires > t);
                return (Err("invalid_grant".to_string()), true);
            }
            d.tokens[idx].refresh_used = true;
            d.tokens.retain(|r| r.refresh_expires > t && !(r.refresh_used && r.access_expires + RETIRED_KEEP < t));
            (mint(d, client_id, t), true)
        })
    }

    pub fn verify_access(&self, token: &str) -> bool {
        self.verify_access_at(token, now())
    }

    pub fn verify_access_at(&self, token: &str, now: i64) -> bool {
        let hash = sha256_hex(token);
        self.read().tokens.iter().any(|r| r.access_hash == hash && r.access_expires > now)
    }

    /// Drops tokens, codes and clients (the passphrase is kept). Returns tokens removed.
    pub fn revoke_all(&self) -> Result<usize, String> {
        self.update(|d| {
            let n = d.tokens.len();
            d.tokens.clear();
            d.codes.clear();
            d.clients.clear();
            Ok(n)
        })
    }

    /// (registered clients, live access tokens) at `now`.
    pub fn counts_at(&self, now: i64) -> (usize, usize) {
        let d = self.read();
        (d.clients.len(), d.tokens.iter().filter(|r| r.access_expires > now).count())
    }

    // -- brute-force lockout --

    /// Callers should fail closed when this errors: the lockout would not be enforced.
    pub fn record_failure(&self, now: i64) -> Result<(), String> {
        self.update(|d| {
            d.failures.retain(|f| *f > now - LOCKOUT_WINDOW);
            d.failures.push(now);
            Ok(())
        })
    }

    pub fn locked_out(&self, now: i64) -> bool {
        self.read().failures.iter().filter(|f| **f > now - LOCKOUT_WINDOW).count() >= LOCKOUT_FAILURES
    }
}

fn mint(d: &mut Data, client_id: &str, t: i64) -> Result<TokenPair, String> {
    let access = random_token()?;
    let refresh = random_token()?;
    d.tokens.push(TokenRec {
        client_id: client_id.to_string(),
        access_hash: sha256_hex(&access),
        access_expires: t + ACCESS_TTL,
        refresh_hash: sha256_hex(&refresh),
        refresh_expires: t + REFRESH_TTL,
        refresh_used: false,
    });
    Ok(TokenPair { access_token: access, refresh_token: refresh, expires_in: ACCESS_TTL as u64 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("mcp-auth.json"));
        (dir, s)
    }

    fn challenge(v: &str) -> String {
        pkce_challenge(v)
    }

    fn client_and_pair(s: &Store) -> (Client, TokenPair) {
        let c = s.register_client(vec!["https://x/cb".into()], None).unwrap();
        let code = s.issue_code(&c.client_id, "https://x/cb", &challenge("verifier")).unwrap();
        let pair = s.redeem_code(&code, &c.client_id, "https://x/cb", "verifier").unwrap();
        (c, pair)
    }

    #[test]
    fn passphrase_roundtrip_and_min_length() {
        let (_d, s) = store();
        assert!(!s.has_passphrase());
        assert!(s.set_passphrase("short").is_err());
        assert!(!s.has_passphrase());
        s.set_passphrase("correct horse battery").unwrap();
        assert!(s.has_passphrase());
        assert!(s.check_passphrase("correct horse battery"));
        assert!(!s.check_passphrase("wrong horse battery!"));
    }

    #[test]
    fn file_is_0600_and_contains_no_plaintext() {
        let (d, s) = store();
        s.set_passphrase("correct horse battery").unwrap();
        let (_c, pair) = client_and_pair(&s);
        let code = {
            let c = s.register_client(vec!["https://x/cb".into()], None).unwrap();
            s.issue_code(&c.client_id, "https://x/cb", &challenge("v2")).unwrap()
        };
        let path = d.path().join("mcp-auth.json");
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        let content = fs::read_to_string(&path).unwrap();
        for secret in ["correct horse battery", &pair.access_token, &pair.refresh_token, &code] {
            assert!(!content.contains(secret), "plaintext secret found in file");
        }
        assert!(content.contains(&sha256_hex(&pair.access_token)));
    }

    #[test]
    fn code_is_single_use() {
        let (_d, s) = store();
        let c = s.register_client(vec!["https://x/cb".into()], None).unwrap();
        let code = s.issue_code(&c.client_id, "https://x/cb", &challenge("v")).unwrap();
        assert!(s.redeem_code(&code, &c.client_id, "https://x/cb", "v").is_ok());
        assert!(s.redeem_code(&code, &c.client_id, "https://x/cb", "v").is_err());
    }

    #[test]
    fn pkce_verifier_must_match_challenge() {
        let (_d, s) = store();
        let c = s.register_client(vec!["https://x/cb".into()], None).unwrap();
        let code = s.issue_code(&c.client_id, "https://x/cb", &challenge("right")).unwrap();
        assert!(s.redeem_code(&code, &c.client_id, "https://x/cb", "wrong").is_err());
        // The failed attempt burned the code.
        assert!(s.redeem_code(&code, &c.client_id, "https://x/cb", "right").is_err());
        let code = s.issue_code(&c.client_id, "https://x/cb", &challenge("right")).unwrap();
        assert!(s.redeem_code(&code, &c.client_id, "https://x/cb", "right").is_ok());
    }

    #[test]
    fn code_bound_to_client_and_redirect_uri() {
        let (_d, s) = store();
        let a = s.register_client(vec!["https://x/cb".into()], None).unwrap();
        let b = s.register_client(vec!["https://x/cb".into()], None).unwrap();
        let code = s.issue_code(&a.client_id, "https://x/cb", &challenge("v")).unwrap();
        assert!(s.redeem_code(&code, &b.client_id, "https://x/cb", "v").is_err());
        let code = s.issue_code(&a.client_id, "https://x/cb", &challenge("v")).unwrap();
        assert!(s.redeem_code(&code, &a.client_id, "https://evil/cb", "v").is_err());
        let code = s.issue_code(&a.client_id, "https://x/cb", &challenge("v")).unwrap();
        assert!(s.redeem_code(&code, &a.client_id, "https://x/cb", "v").is_ok());
    }

    #[test]
    fn refresh_rotates_and_old_refresh_reuse_revokes_family() {
        let (_d, s) = store();
        let (c, first) = client_and_pair(&s);
        let second = s.refresh(&first.refresh_token, &c.client_id).unwrap();
        assert_ne!(first.refresh_token, second.refresh_token);
        assert!(s.verify_access(&second.access_token));
        // Reusing the rotated-out token fails and revokes the whole family.
        assert!(s.refresh(&first.refresh_token, &c.client_id).is_err());
        assert!(!s.verify_access(&second.access_token));
        assert!(s.refresh(&second.refresh_token, &c.client_id).is_err());
    }

    #[test]
    fn refresh_requires_matching_client() {
        let (_d, s) = store();
        let (_c, pair) = client_and_pair(&s);
        assert!(s.refresh(&pair.refresh_token, "other-client").is_err());
        assert!(s.verify_access(&pair.access_token));
    }

    #[test]
    fn access_token_expires_after_an_hour() {
        let (_d, s) = store();
        let (_c, pair) = client_and_pair(&s);
        assert_eq!(pair.expires_in, 3600);
        let t = now();
        assert!(s.verify_access_at(&pair.access_token, t + 3598));
        assert!(!s.verify_access_at(&pair.access_token, t + 3601));
    }

    fn file_state(d: &tempfile::TempDir) -> (Vec<u8>, std::time::SystemTime) {
        let p = d.path().join("mcp-auth.json");
        (fs::read(&p).unwrap(), fs::metadata(&p).unwrap().modified().unwrap())
    }

    #[test]
    fn bogus_code_or_refresh_does_not_touch_the_file() {
        let (d, s) = store();
        let (c, _pair) = client_and_pair(&s);
        let before = file_state(&d);
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(s.redeem_code("no-such-code", &c.client_id, "https://x/cb", "v").is_err());
        assert!(s.refresh("no-such-refresh", &c.client_id).is_err());
        assert_eq!(file_state(&d), before);
    }

    #[test]
    fn refresh_token_expires_after_thirty_days_and_is_pruned() {
        let (_d, s) = store();
        let (c, pair) = client_and_pair(&s);
        let t = now();
        let day = 24 * 3600;
        // Still valid just inside 30 days; rotation issues a fresh 30 days.
        let second = s.refresh_at(&pair.refresh_token, &c.client_id, t + 30 * day - 5).unwrap();
        assert!(s.refresh_at(&second.refresh_token, &c.client_id, t + 59 * day).is_ok());
        // An unrotated token past 30 days is refused and its record pruned.
        let (c2, p2) = client_and_pair(&s);
        assert!(s.refresh_at(&p2.refresh_token, &c2.client_id, t + 30 * day + 5).is_err());
        assert!(s.read().tokens.iter().all(|r| r.client_id != c2.client_id));
    }

    #[test]
    fn revoke_all_invalidates_access_tokens() {
        let (_d, s) = store();
        s.set_passphrase("correct horse battery").unwrap();
        let (c, pair) = client_and_pair(&s);
        assert!(s.verify_access(&pair.access_token));
        assert_eq!(s.revoke_all().unwrap(), 1);
        assert!(!s.verify_access(&pair.access_token));
        assert!(s.get_client(&c.client_id).is_none());
        assert!(s.has_passphrase());
    }

    #[test]
    fn lockout_after_five_failures_in_window() {
        let (_d, s) = store();
        let t = 1_000_000;
        for i in 0..4 {
            s.record_failure(t + i).unwrap();
            assert!(!s.locked_out(t + i));
        }
        s.record_failure(t + 4).unwrap();
        assert!(s.locked_out(t + 5));
        assert!(!s.locked_out(t + 4 + 900));
    }

    #[test]
    fn default_path_is_next_to_config_file() {
        let p = Store::default_path().unwrap();
        assert_eq!(p.file_name().unwrap(), "mcp-auth.json");
    }

    #[test]
    fn concurrent_handles_stay_valid_and_revoke_sticks() {
        let (d, s) = store();
        let path = d.path().join("mcp-auth.json");
        let c = s.register_client(vec!["https://x/cb".into()], None).unwrap();
        let writers: Vec<_> = (0..4)
            .map(|_| {
                let (path, cid) = (path.clone(), c.client_id.clone());
                std::thread::spawn(move || {
                    let h = Store::open(&path);
                    for _ in 0..15 {
                        let code = h.issue_code(&cid, "https://x/cb", &challenge("v")).unwrap();
                        let _ = h.redeem_code(&code, &cid, "https://x/cb", "v");
                        h.record_failure(now()).unwrap();
                    }
                })
            })
            .collect();
        let revoker = {
            let path = path.clone();
            std::thread::spawn(move || {
                let h = Store::open(&path);
                for _ in 0..10 {
                    h.revoke_all().unwrap();
                }
            })
        };
        for w in writers {
            w.join().unwrap();
        }
        revoker.join().unwrap();
        serde_json::from_str::<serde_json::Value>(&fs::read_to_string(&path).unwrap()).unwrap();
        s.revoke_all().unwrap();
        assert_eq!(s.counts_at(now()), (0, 0));
    }

    fn second_fd(d: &tempfile::TempDir) -> fs::File {
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(d.path().join("mcp-auth.lock"))
            .unwrap()
    }

    #[test]
    fn exclusive_guard_blocks_other_fds_until_dropped() {
        use std::fs::TryLockError;
        let (d, s) = store();
        let guard = s.lock(true).unwrap();
        let other = second_fd(&d);
        assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
        assert!(matches!(other.try_lock_shared(), Err(TryLockError::WouldBlock)));
        drop(guard);
        assert!(other.try_lock().is_ok());
    }

    #[test]
    fn shared_guard_allows_readers_but_blocks_writers() {
        use std::fs::TryLockError;
        let (d, s) = store();
        let _guard = s.lock(false).unwrap();
        let other = second_fd(&d);
        assert!(other.try_lock_shared().is_ok());
        other.unlock().unwrap();
        assert!(matches!(other.try_lock(), Err(TryLockError::WouldBlock)));
    }

    #[test]
    fn no_stray_temp_files_after_writes() {
        let (d, s) = store();
        s.set_passphrase("correct horse battery").unwrap();
        let names: Vec<String> = fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| n == "mcp-auth.json" || n == "mcp-auth.lock"), "{:?}", names);
    }
}
