//! Who may drive this abe (`ABE_LEADER`, abe >= 0.14).
//!
//! `none` (the default): abe works on its own, as before: any client with a
//! certificate from `ABE_TLS_CA` may call it. `log` and `require`: abe
//! answers the current leader of the cluster that drives it (xdebbie) and
//! nobody else. `log` checks every request and logs what `require` would
//! refuse, but answers anyway; it is the step before `require`.
//!
//! The leader names itself with `POST /leader {term, cert}`: its
//! certificate (chained to `ABE_LEADER_CA`, default `ABE_TLS_CA`) and its
//! election term, a number and a UUID (the UUID the winning box made for
//! that election). abe keeps the record on disk and only ever moves it
//! forward: a higher number replaces it; the same number is accepted only
//! from the same UUID and certificate (a repeat), never from anyone else.
//!
//! Every other request carries three headers, signed with the leader's key
//! (ECDSA P-256, SHA-256, DER):
//!
//! - `X-Abe-Term`: `NUMBER/UUID`, the term it acts in;
//! - `X-Abe-Time`: Unix seconds; more than [`SKEW_SECS`] off is refused;
//! - `X-Abe-Signature`: base64 of the signature over [`signing_input`].
//!
//! A deposed leader signs with an old term (409, naming the current one);
//! anyone else cannot sign at all (401).

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::Duration,
};

use axum::{
    body::Body,
    extract::Request,
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine;
use log::{info, warn};
use rustls::pki_types::{CertificateDer, UnixTime};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// How far a request's `X-Abe-Time` may be from abe's clock.
pub const SKEW_SECS: i64 = 60;
/// The largest request body checked (claims and releases are tiny).
const MAX_BODY: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// abe on its own: mutual TLS only.
    None,
    /// Check and log, answer anyway.
    Log,
    /// Answer the current leader only.
    Require,
}

impl Mode {
    pub fn parse(s: &str) -> Result<Mode, String> {
        match s.trim() {
            "" | "none" | "off" => Ok(Mode::None),
            "log" => Ok(Mode::Log),
            "require" => Ok(Mode::Require),
            o => Err(format!("ABE_LEADER={o:?}: use none, log or require")),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Mode::None => "none",
            Mode::Log => "log",
            Mode::Require => "require",
        }
    }
}

/// `ABE_LEADER`, read once (main checks it at startup).
pub fn mode() -> Mode {
    static M: OnceLock<Mode> = OnceLock::new();
    *M.get_or_init(|| {
        Mode::parse(&std::env::var("ABE_LEADER").unwrap_or_default()).unwrap_or(Mode::Require)
    })
}

/// An election term: ordered by `number`; `id` is the winner's UUID for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Term {
    pub number: u64,
    pub id: Uuid,
}

impl Term {
    pub fn header(&self) -> String {
        format!("{}/{}", self.number, self.id)
    }
    pub fn parse(s: &str) -> Option<Term> {
        let (n, id) = s.trim().split_once('/')?;
        Some(Term {
            number: n.parse().ok()?,
            id: Uuid::parse_str(id).ok()?,
        })
    }
}

impl std::fmt::Display for Term {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.header())
    }
}

/// The leader as abe knows it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub term: Term,
    /// Its certificate, PEM.
    pub cert: String,
    /// SHA-256 of the certificate (DER), hex.
    pub fingerprint: String,
    /// When abe accepted this term (RFC 3339).
    pub since: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Decision {
    /// A newer term (or the first): record it.
    Accept,
    /// The term already recorded, from the same certificate: nothing to do.
    Same,
    /// An older term, or the same number from another UUID or certificate.
    Refuse,
}

/// Pure, for tests: may `term` from the certificate `fp` replace `cur`?
pub fn decide(cur: Option<&Record>, term: &Term, fp: &str) -> Decision {
    match cur {
        None => Decision::Accept,
        Some(c) if term.number > c.term.number => Decision::Accept,
        Some(c) if *term == c.term && fp == c.fingerprint => Decision::Same,
        Some(_) => Decision::Refuse,
    }
}

/// What the signature covers: `ABE1`, the method, the path and query, the
/// body's SHA-256 (hex), the time and the term, one per line.
pub fn signing_input(
    method: &str,
    path_and_query: &str,
    body: &[u8],
    time: i64,
    term: &Term,
) -> Vec<u8> {
    format!(
        "ABE1\n{method}\n{path_and_query}\n{}\n{time}\n{}",
        hex(&sha256(body)),
        term.header()
    )
    .into_bytes()
}

pub fn sha256(b: &[u8]) -> Vec<u8> {
    aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, b)
        .as_ref()
        .to_vec()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The first certificate in `pem`, DER.
pub fn cert_der(pem: &str) -> Result<CertificateDer<'static>, String> {
    rustls_pemfile::certs(&mut pem.as_bytes())
        .next()
        .ok_or("no certificate in the PEM")?
        .map_err(|e| format!("bad certificate PEM: {e}"))
}

/// `cert` chains to one of `roots` (for client use, at `now`), and `sig`
/// is its key's signature over `input`.
pub fn verify(
    cert: &CertificateDer<'_>,
    roots: &[CertificateDer<'static>],
    input: &[u8],
    sig: &[u8],
    now: UnixTime,
) -> Result<(), String> {
    let ee = webpki::EndEntityCert::try_from(cert).map_err(|e| format!("certificate: {e}"))?;
    let anchors: Vec<_> = roots
        .iter()
        .filter_map(|r| webpki::anchor_from_trusted_cert(r).ok())
        .collect();
    ee.verify_for_usage(
        webpki::ALL_VERIFICATION_ALGS,
        &anchors,
        &[],
        now,
        webpki::KeyUsage::client_auth(),
        None,
        None,
    )
    .map_err(|e| format!("certificate not from ABE_LEADER_CA: {e}"))?;
    ee.verify_signature(webpki::aws_lc_rs::ECDSA_P256_SHA256, input, sig)
        .map_err(|e| format!("signature: {e}"))
}

/// The record on disk and the CA it is checked against.
pub struct Store {
    path: PathBuf,
    roots: Vec<CertificateDer<'static>>,
    cur: Mutex<Option<Record>>,
}

impl Store {
    /// Load the record at `path` (none yet is fine; one that does not parse
    /// is an error: abe must not forget its leader and accept an old one).
    pub fn open(path: PathBuf, ca_pem: &str) -> Result<Store, String> {
        let roots: Vec<CertificateDer<'static>> = rustls_pemfile::certs(&mut ca_pem.as_bytes())
            .collect::<Result<_, _>>()
            .map_err(|e| format!("ABE_LEADER_CA: {e}"))?;
        if roots.is_empty() {
            return Err("ABE_LEADER_CA has no certificate".into());
        }
        let cur = match std::fs::read(&path) {
            Ok(b) => Some(serde_json::from_slice(&b).map_err(|e| {
                format!(
                    "{}: {e} (move it aside to forget the leader)",
                    path.display()
                )
            })?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Store {
            path,
            roots,
            cur: Mutex::new(cur),
        })
    }

    pub fn current(&self) -> Option<Record> {
        self.cur.lock().unwrap().clone()
    }

    fn save(&self, r: &Record) -> Result<(), String> {
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let b = serde_json::to_vec_pretty(r).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, b).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| format!("{}: {e}", self.path.display()))
    }

    /// `POST /leader`: the request is signed by the certificate it names.
    pub fn register(
        &self,
        req: &Register,
        sig: &Signed,
        body: &[u8],
        path_q: &str,
        now: i64,
    ) -> Result<Record, Refusal> {
        if sig.term != req.term {
            return Err(Refusal::bad(format!(
                "X-Abe-Term {} is not the term registered ({})",
                sig.term, req.term
            )));
        }
        check_time(sig.time, now)?;
        let der = cert_der(&req.cert).map_err(Refusal::bad)?;
        let input = signing_input("POST", path_q, body, sig.time, &sig.term);
        verify(&der, &self.roots, &input, &sig.signature, unix(now))
            .map_err(Refusal::unauthorized)?;
        let fp = hex(&sha256(&der));
        let mut cur = self.cur.lock().unwrap();
        match decide(cur.as_ref(), &req.term, &fp) {
            Decision::Same => Ok(cur.clone().unwrap()),
            Decision::Refuse => Err(Refusal::stale(cur.as_ref().unwrap())),
            Decision::Accept => {
                let r = Record {
                    term: req.term.clone(),
                    cert: req.cert.clone(),
                    fingerprint: fp,
                    since: chrono::Utc::now().to_rfc3339(),
                };
                self.save(&r).map_err(Refusal::internal)?;
                info!(
                    "leader: term {} ({}), was {}",
                    r.term,
                    &r.fingerprint[..16],
                    cur.as_ref()
                        .map(|c| c.term.to_string())
                        .unwrap_or_else(|| "none".into())
                );
                *cur = Some(r.clone());
                Ok(r)
            }
        }
    }

    /// Any other request: signed by the recorded leader, in its term.
    pub fn check(
        &self,
        method: &str,
        path_q: &str,
        body: &[u8],
        sig: Option<&Signed>,
        now: i64,
    ) -> Result<(), Refusal> {
        let cur = self.current().ok_or_else(|| {
            Refusal(
                StatusCode::SERVICE_UNAVAILABLE,
                "no leader has registered yet (POST /leader)".into(),
                None,
            )
        })?;
        let sig = sig.ok_or_else(|| {
            Refusal::unauthorized(
                "unsigned: X-Abe-Term, X-Abe-Time and X-Abe-Signature are required".into(),
            )
        })?;
        if sig.term != cur.term {
            return Err(Refusal::stale(&cur));
        }
        check_time(sig.time, now)?;
        let der = cert_der(&cur.cert).map_err(Refusal::internal)?;
        let input = signing_input(method, path_q, body, sig.time, &sig.term);
        verify(&der, &self.roots, &input, &sig.signature, unix(now)).map_err(Refusal::unauthorized)
    }
}

fn unix(now: i64) -> UnixTime {
    UnixTime::since_unix_epoch(Duration::from_secs(now.max(0) as u64))
}

fn check_time(t: i64, now: i64) -> Result<(), Refusal> {
    if (t - now).abs() > SKEW_SECS {
        return Err(Refusal::unauthorized(format!(
            "X-Abe-Time {t} is {}s from abe's clock (at most {SKEW_SECS}s)",
            t - now
        )));
    }
    Ok(())
}

/// `POST /leader`'s body.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Register {
    pub term: Term,
    /// The leader's certificate, PEM.
    pub cert: String,
}

/// A request's signature headers.
#[derive(Clone, Debug)]
pub struct Signed {
    pub term: Term,
    pub time: i64,
    pub signature: Vec<u8>,
}

impl Signed {
    /// None when none of the three headers is there; an error when they
    /// are there but bad.
    pub fn from_headers(h: &HeaderMap) -> Result<Option<Signed>, Refusal> {
        let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok());
        let (t, ts, s) = (get("x-abe-term"), get("x-abe-time"), get("x-abe-signature"));
        if t.is_none() && ts.is_none() && s.is_none() {
            return Ok(None);
        }
        let bad = |w: &str| Refusal::unauthorized(format!("bad or missing {w}"));
        Ok(Some(Signed {
            term: t
                .and_then(Term::parse)
                .ok_or_else(|| bad("X-Abe-Term (NUMBER/UUID)"))?,
            time: ts
                .and_then(|v| v.trim().parse().ok())
                .ok_or_else(|| bad("X-Abe-Time"))?,
            signature: s
                .and_then(|v| {
                    base64::engine::general_purpose::STANDARD
                        .decode(v.trim())
                        .ok()
                })
                .ok_or_else(|| bad("X-Abe-Signature (base64)"))?,
        }))
    }
}

/// Why a request is not answered: status, message, and the current term
/// (for a deposed leader).
#[derive(Debug)]
pub struct Refusal(pub StatusCode, pub String, pub Option<Term>);

impl Refusal {
    fn bad(m: String) -> Self {
        Refusal(StatusCode::BAD_REQUEST, m, None)
    }
    fn unauthorized(m: String) -> Self {
        Refusal(StatusCode::UNAUTHORIZED, m, None)
    }
    fn internal(m: String) -> Self {
        Refusal(StatusCode::INTERNAL_SERVER_ERROR, m, None)
    }
    fn stale(cur: &Record) -> Self {
        Refusal(
            StatusCode::CONFLICT,
            format!("not the current leader: abe follows term {}", cur.term),
            Some(cur.term.clone()),
        )
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (
            self.0,
            Json(serde_json::json!({"error": self.1, "term": self.2})),
        )
            .into_response()
    }
}

/// The store, opened by main when `ABE_LEADER` is not `none`.
pub static STORE: OnceLock<Store> = OnceLock::new();

/// `ABE_LEADER_FILE`, default /var/lib/abe/leader.json.
pub fn store_path() -> PathBuf {
    std::env::var_os("ABE_LEADER_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new("/var/lib/abe/leader.json").into())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn path_q(r: &Request) -> String {
    r.uri()
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| r.uri().path().to_string())
}

/// Middleware on every route but `POST /leader`.
pub async fn guard(req: Request, next: Next) -> Response {
    let m = mode();
    let Some(store) = STORE.get().filter(|_| m != Mode::None) else {
        return next.run(req).await;
    };
    match admit(store, m, req).await {
        Ok(req) => next.run(req).await,
        Err(r) => r,
    }
}

/// The request again (its body read and put back) if `mode` lets it
/// through, else the refusal.
pub async fn admit(store: &Store, mode: Mode, req: Request) -> Result<Request, Response> {
    if mode == Mode::None
        || (req.uri().path() == "/leader" && req.method() == axum::http::Method::POST)
    {
        return Ok(req);
    }
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, MAX_BODY)
        .await
        .map_err(|e| Refusal::bad(format!("body: {e}")).into_response())?;
    let req = Request::from_parts(parts, Body::from(bytes.clone()));
    let pq = path_q(&req);
    let checked = Signed::from_headers(req.headers())
        .and_then(|s| store.check(req.method().as_str(), &pq, &bytes, s.as_ref(), now()));
    if let Err(r) = checked {
        if mode == Mode::Require {
            warn!("refused {} {pq}: {}", req.method(), r.1);
            return Err(r.into_response());
        }
        warn!(
            "ABE_LEADER=log: would refuse {} {pq} ({}): {}",
            req.method(),
            r.0.as_u16(),
            r.1
        );
    }
    Ok(req)
}

/// `GET /leader`: the leader abe follows.
pub async fn get() -> Response {
    match STORE.get().filter(|_| mode() != Mode::None) {
        None => Refusal(
            StatusCode::NOT_FOUND,
            "ABE_LEADER=none: abe works on its own".into(),
            None,
        )
        .into_response(),
        Some(s) => {
            Json(serde_json::json!({"mode": mode().name(), "leader": s.current()})).into_response()
        }
    }
}

/// `POST /leader`: a leader names itself.
pub async fn post(req: Request) -> Response {
    let Some(store) = STORE.get().filter(|_| mode() != Mode::None) else {
        return Refusal(
            StatusCode::NOT_FOUND,
            "ABE_LEADER=none: abe works on its own".into(),
            None,
        )
        .into_response();
    };
    let pq = path_q(&req);
    let sig = match Signed::from_headers(req.headers()) {
        Ok(Some(s)) => s,
        Ok(None) => return Refusal::unauthorized("unsigned registration".into()).into_response(),
        Err(r) => return r.into_response(),
    };
    let bytes = match axum::body::to_bytes(req.into_body(), MAX_BODY).await {
        Ok(b) => b,
        Err(e) => return Refusal::bad(format!("body: {e}")).into_response(),
    };
    let reg: Register = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(e) => return Refusal::bad(format!("body: {e}")).into_response(),
    };
    match store.register(&reg, &sig, &bytes, &pq, now()) {
        Ok(r) => Json(r).into_response(),
        Err(r) => {
            warn!("leader registration for term {} refused: {}", reg.term, r.1);
            r.into_response()
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use aws_lc_rs::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};

    fn certs(name: &str) -> String {
        std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/certs")
                .join(name),
        )
        .unwrap()
    }

    /// Sign as the holder of `key` (PKCS#8 PEM).
    pub fn sign(key_pem: &str, input: &[u8]) -> Vec<u8> {
        let der = rustls_pemfile::private_key(&mut key_pem.as_bytes())
            .unwrap()
            .unwrap();
        let k =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, der.secret_der()).unwrap();
        k.sign(&aws_lc_rs::rand::SystemRandom::new(), input)
            .unwrap()
            .as_ref()
            .to_vec()
    }

    fn term(n: u64, id: u128) -> Term {
        Term {
            number: n,
            id: Uuid::from_u128(id),
        }
    }

    fn signed(key: &str, method: &str, pq: &str, body: &[u8], t: &Term, time: i64) -> Signed {
        Signed {
            term: t.clone(),
            time,
            signature: sign(&certs(key), &signing_input(method, pq, body, time, t)),
        }
    }

    fn store(dir: &Path) -> Store {
        Store::open(dir.join("leader.json"), &certs("ca.pem")).unwrap()
    }

    fn register(s: &Store, cert: &str, key: &str, t: &Term, now: i64) -> Result<Record, Refusal> {
        let reg = Register {
            term: t.clone(),
            cert: certs(cert),
        };
        let body = serde_json::to_vec(&reg).unwrap();
        s.register(
            &reg,
            &signed(key, "POST", "/leader", &body, t, now),
            &body,
            "/leader",
            now,
        )
    }

    #[test]
    fn modes_parse() {
        assert_eq!(Mode::parse(""), Ok(Mode::None));
        assert_eq!(Mode::parse("none"), Ok(Mode::None));
        assert_eq!(Mode::parse("log"), Ok(Mode::Log));
        assert_eq!(Mode::parse(" require "), Ok(Mode::Require));
        assert!(Mode::parse("on").is_err());
    }

    #[test]
    fn terms_parse_and_print() {
        let t = term(42, 7);
        assert_eq!(Term::parse(&t.header()), Some(t));
        assert_eq!(Term::parse("42"), None);
        assert_eq!(Term::parse("x/00000000-0000-0000-0000-000000000007"), None);
    }

    #[test]
    fn terms_only_move_forward() {
        let rec = |t: Term, fp: &str| Record {
            term: t,
            cert: String::new(),
            fingerprint: fp.into(),
            since: String::new(),
        };
        let cur = rec(term(5, 1), "a");
        assert_eq!(decide(None, &term(1, 9), "z"), Decision::Accept);
        assert_eq!(decide(Some(&cur), &term(6, 2), "b"), Decision::Accept);
        assert_eq!(decide(Some(&cur), &term(5, 1), "a"), Decision::Same);
        // the same number from another election, or another certificate
        assert_eq!(decide(Some(&cur), &term(5, 2), "a"), Decision::Refuse);
        assert_eq!(decide(Some(&cur), &term(5, 1), "b"), Decision::Refuse);
        assert_eq!(decide(Some(&cur), &term(4, 1), "a"), Decision::Refuse);
    }

    #[test]
    fn only_the_current_leader_is_answered() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let now = chrono::Utc::now().timestamp();
        let (t1, t2) = (term(1, 1), term(2, 2));
        // nobody yet
        let e = s.check("GET", "/volumes", b"", None, now).unwrap_err();
        assert_eq!(e.0, StatusCode::SERVICE_UNAVAILABLE);

        // box "client" leads in term 1
        register(&s, "client.pem", "client-key.pem", &t1, now).unwrap();
        let body = br#"{"holder":"box-a","expect_epoch":3}"#;
        s.check(
            "POST",
            "/claim/x",
            body,
            Some(&signed(
                "client-key.pem",
                "POST",
                "/claim/x",
                body,
                &t1,
                now,
            )),
            now,
        )
        .unwrap();
        // unsigned, someone else's key, another body, too old: refused
        assert_eq!(
            s.check("GET", "/volumes", b"", None, now).unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
        let other = signed("server-key.pem", "POST", "/claim/x", body, &t1, now);
        assert_eq!(
            s.check("POST", "/claim/x", body, Some(&other), now)
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
        let good = signed("client-key.pem", "POST", "/claim/x", body, &t1, now);
        assert_eq!(
            s.check("POST", "/claim/y", body, Some(&good), now)
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            s.check("POST", "/claim/x", b"{}", Some(&good), now)
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            s.check("POST", "/claim/x", body, Some(&good), now + 2 * SKEW_SECS)
                .unwrap_err()
                .0,
            StatusCode::UNAUTHORIZED
        );
        // a key from another CA cannot register
        let e = register(&s, "other-client.pem", "other-client-key.pem", &t2, now).unwrap_err();
        assert_eq!(e.0, StatusCode::UNAUTHORIZED, "{}", e.1);
        // nor can anyone register a certificate whose key it does not hold
        let e = register(&s, "server.pem", "client-key.pem", &t2, now).unwrap_err();
        assert_eq!(e.0, StatusCode::UNAUTHORIZED, "{}", e.1);

        // box "server" wins term 2: the old leader is refused, naming it
        register(&s, "server.pem", "server-key.pem", &t2, now).unwrap();
        let e = s
            .check("POST", "/claim/x", body, Some(&good), now)
            .unwrap_err();
        assert_eq!(
            (e.0, e.2.clone()),
            (StatusCode::CONFLICT, Some(t2.clone())),
            "{}",
            e.1
        );
        // and cannot take it back with its old term, or the same number
        assert_eq!(
            register(&s, "client.pem", "client-key.pem", &t1, now)
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            register(&s, "client.pem", "client-key.pem", &term(2, 1), now)
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        // a repeat is fine
        register(&s, "server.pem", "server-key.pem", &t2, now).unwrap();
        s.check(
            "GET",
            "/volumes",
            b"",
            Some(&signed("server-key.pem", "GET", "/volumes", b"", &t2, now)),
            now,
        )
        .unwrap();

        // a restart remembers term 2
        let s = store(dir.path());
        assert_eq!(s.current().unwrap().term, t2);
        assert_eq!(
            register(&s, "client.pem", "client-key.pem", &t1, now)
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
    }

    fn request(method: &str, pq: &str, body: &[u8], sig: Option<&Signed>) -> Request {
        let mut b = Request::builder().method(method).uri(pq);
        if let Some(s) = sig {
            b = b
                .header("x-abe-term", s.term.header())
                .header("x-abe-time", s.time.to_string())
                .header(
                    "x-abe-signature",
                    base64::engine::general_purpose::STANDARD.encode(&s.signature),
                );
        }
        b.body(Body::from(body.to_vec())).unwrap()
    }

    /// Through the headers and the body as the middleware sees them: the
    /// body is read, checked and handed on intact; `log` lets everything
    /// through, `require` only the leader, `none` does not look.
    #[tokio::test]
    async fn the_guard_reads_headers_and_body_and_hands_the_body_on() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(dir.path());
        let now = chrono::Utc::now().timestamp();
        let t = term(3, 3);
        register(&s, "client.pem", "client-key.pem", &t, now).unwrap();
        let body = br#"{"holder":"box-a","expect_epoch":3}"#;
        let pq = "/claim/abc?x=1";
        let sig = signed("client-key.pem", "POST", pq, body, &t, now);

        let r = admit(&s, Mode::Require, request("POST", pq, body, Some(&sig)))
            .await
            .unwrap();
        let got = axum::body::to_bytes(r.into_body(), MAX_BODY).await.unwrap();
        assert_eq!(&got[..], body);

        let e = admit(&s, Mode::Require, request("POST", pq, body, None))
            .await
            .unwrap_err();
        assert_eq!(e.status(), StatusCode::UNAUTHORIZED);
        let e = admit(
            &s,
            Mode::Require,
            request("POST", "/claim/abc?x=2", body, Some(&sig)),
        )
        .await
        .unwrap_err();
        assert_eq!(e.status(), StatusCode::UNAUTHORIZED);
        assert!(admit(&s, Mode::Log, request("POST", pq, body, None))
            .await
            .is_ok());
        assert!(admit(&s, Mode::None, request("POST", pq, body, None))
            .await
            .is_ok());
        // registration checks its own signature, in the handler
        assert!(
            admit(&s, Mode::Require, request("POST", "/leader", b"{}", None))
                .await
                .is_ok()
        );
        // GET /leader is not exempt
        assert!(
            admit(&s, Mode::Require, request("GET", "/leader", b"", None))
                .await
                .is_err()
        );
    }

    #[test]
    fn a_record_that_does_not_parse_is_not_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("leader.json"), "{").unwrap();
        let e = Store::open(dir.path().join("leader.json"), &certs("ca.pem"))
            .err()
            .unwrap();
        assert!(e.contains("move it aside"), "{e}");
    }
}
