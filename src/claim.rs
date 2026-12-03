//! Exclusive claims: one holder per exported volume, and a handover that
//! cuts the old holder off before the new one is let in.
//!
//! A volume's port is open to one address at a time (the port fence in
//! `main.rs`). Before 0.10 the fence moved to whoever called `GET /id`
//! last, and only new connections were judged, so after a move the old
//! box's established NVMe/TCP session kept writing. Two boxes in a split
//! brain could take a volume from each other forever.
//!
//! Now every volume carries a **claim**: an epoch that only grows, the
//! holder (a box name), the VM it is for, when it was taken, the address
//! the fence admits and, optionally, the one NVMe host NQN nvmet admits.
//! It lives in LVM tags next to the rest of abe's per-volume state, so it
//! survives an abe restart and a reboot.
//!
//! `POST /claim/<id>` is a compare-and-set on the epoch, under abe's
//! process-wide OPS lock: the caller names the epoch it last saw; if that
//! is still the current one the claim is its (epoch + 1), otherwise 409
//! with the claim as it stands. Two racing claimers that saw the same
//! epoch: exactly one wins.
//!
//! Every holder change runs `handover`, in this order, and answers only
//! after the last step:
//!
//! 1. **persist** the new claim (one `lvchange`), so a crash from here on
//!    comes back fenced to the new holder, never the old one;
//! 2. **close** the port: one nft transaction removes every element for
//!    it (nobody is admitted; packets of established connections from
//!    anyone not admitted are reset by the chain's conntrack rule);
//! 3. **cut** nvmet: unlink the subsystem from its port (the kernel deletes
//!    every controller on it and shuts down their sockets), wait until no
//!    queue socket is left on the port (nvmet releases a queue's socket
//!    only after `nvmet_sq_destroy` has waited for its in-flight
//!    requests), disable and re-enable the namespace (waits for every
//!    request still holding it), restrict `allowed_hosts`, link again;
//! 4. **admit** the new address: one nft transaction that again removes
//!    every element for the port and adds exactly one.
//!
//! If a step fails, the ones after it do not run: the port stays closed to
//! everyone and the claim (already persisted) names the new holder, who
//! can retry with the new epoch.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Error, ErrorKind, Result};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// `abe_epoch=<n>`: the claim epoch; absent means 0 (never claimed).
pub const TAG_EPOCH: &str = "abe_epoch";
/// `abe_holder=<name>`: who holds the claim (absent: an implicit,
/// pre-claim fence change, or never claimed).
pub const TAG_HOLDER: &str = "abe_holder";
/// `abe_vm=<uuid>`: the VM the holder claimed the volume for.
pub const TAG_VM: &str = "abe_vm";
/// `abe_since=<rfc3339>`: when the claim (or implicit move) happened.
pub const TAG_SINCE: &str = "abe_since";
/// `abe_hostnqn=<nqn>`: the only NVMe host NQN nvmet admits (absent:
/// exported before abe 0.15, or given back; `attr_allow_any_host` is
/// never set).
pub const TAG_HOSTNQN: &str = "abe_hostnqn";

/// The claim on one volume, as `GET /claim/<id>` shows it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Claim {
    pub epoch: u64,
    pub holder: Option<String>,
    pub vm: Option<String>,
    pub since: Option<String>,
    /// the address the fence admits (`abe_client`)
    pub client: Option<String>,
    pub hostnqn: Option<String>,
}

/// Body of `POST /claim/<id>`.
#[derive(Deserialize, Clone, Debug)]
pub struct ClaimRequest {
    pub holder: String,
    #[serde(default)]
    pub vm: Option<String>,
    pub expect_epoch: u64,
    #[serde(default)]
    pub hostnqn: Option<String>,
}

fn tag<'a>(tags: &'a [String], key: &str) -> Option<&'a str> {
    tags.iter().find_map(|t| {
        let (k, v) = t.split_once('=')?;
        (k == key).then_some(v)
    })
}

impl Claim {
    /// The claim recorded in a volume's LVM tags.
    pub fn from_tags(tags: &[String]) -> Claim {
        let s = |k| tag(tags, k).map(str::to_string);
        Claim {
            epoch: tag(tags, TAG_EPOCH)
                .and_then(|v| v.parse().ok())
                .unwrap_or(0),
            holder: s(TAG_HOLDER),
            vm: s(TAG_VM),
            since: s(TAG_SINCE),
            client: s("abe_client"),
            hostnqn: s(TAG_HOSTNQN),
        }
    }

    /// The tags that record this claim (epoch, client always; the rest
    /// when set).
    pub fn to_tags(&self) -> Vec<String> {
        let mut t = vec![format!("{TAG_EPOCH}={}", self.epoch)];
        for (k, v) in [
            (TAG_HOLDER, &self.holder),
            (TAG_VM, &self.vm),
            (TAG_SINCE, &self.since),
            ("abe_client", &self.client),
            (TAG_HOSTNQN, &self.hostnqn),
        ] {
            if let Some(v) = v {
                t.push(format!("{k}={v}"));
            }
        }
        t
    }

    /// `(del, add)` for one `lvchange` that turns `old` tags into this
    /// claim: every claim tag that is not exactly wanted goes, every
    /// wanted one not there yet comes.
    pub fn retag(&self, old: &[String]) -> (Vec<String>, Vec<String>) {
        let keys = [
            TAG_EPOCH,
            TAG_HOLDER,
            TAG_VM,
            TAG_SINCE,
            "abe_client",
            TAG_HOSTNQN,
        ];
        let want = self.to_tags();
        let del = old
            .iter()
            .filter(|t| {
                t.split_once('=').is_some_and(|(k, _)| keys.contains(&k)) && !want.contains(t)
            })
            .cloned()
            .collect();
        let add = want.into_iter().filter(|t| !old.contains(t)).collect();
        (del, add)
    }
}

/// An NVMe qualified name as nvmet configfs takes it for `hosts/<nqn>`:
/// starts with `nqn.`, at most 223 bytes, `[A-Za-z0-9._:-]`.
pub fn valid_hostnqn(s: &str) -> bool {
    s.starts_with("nqn.")
        && s.len() <= 223
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

/// The compare-and-set: the claim after `req` if `req.expect_epoch` is
/// the current epoch, else Err(the current claim, for the 409).
pub fn decide(
    cur: &Claim,
    req: &ClaimRequest,
    client: Ipv4Addr,
    now: &str,
) -> std::result::Result<Claim, Box<Claim>> {
    if req.expect_epoch != cur.epoch {
        return Err(Box::new(cur.clone()));
    }
    Ok(Claim {
        epoch: cur.epoch + 1,
        holder: Some(req.holder.clone()),
        vm: req.vm.clone(),
        since: Some(now.to_string()),
        client: Some(client.to_string()),
        hostnqn: req.hostnqn.clone(),
    })
}

/// Body of `POST /claim/<id>/release`: the holder giving the volume back.
#[derive(Deserialize, Clone, Debug)]
pub struct ReleaseRequest {
    pub holder: String,
    pub expect_epoch: u64,
}

/// The claim after a release: only the holder, at the current epoch, may
/// give it back. The epoch still grows (a claimer that read the old one
/// loses its compare-and-set) and nobody holds it or is admitted, so the
/// next `POST /claim` from any box takes it without an approved takeover.
/// Err(the current claim, for the 409) otherwise.
pub fn decide_release(
    cur: &Claim,
    req: &ReleaseRequest,
    now: &str,
) -> std::result::Result<Claim, Box<Claim>> {
    if req.expect_epoch != cur.epoch || cur.holder.as_deref() != Some(req.holder.as_str()) {
        return Err(Box::new(cur.clone()));
    }
    Ok(Claim {
        epoch: cur.epoch + 1,
        holder: None,
        vm: None,
        since: Some(now.to_string()),
        client: None,
        hostnqn: None,
    })
}

/// A release's steps: persist the empty claim, close the port, cut what is
/// left on it (the holder should have disconnected already; a controller it
/// forgot must not keep writing), and admit nobody. Nothing after a failed
/// step runs, so a failure leaves the port closed.
pub fn release(s: &mut impl Steps, c: &Claim) -> Result<()> {
    s.persist(c)?;
    s.close()?;
    s.cut(None)
}

/// A fence change without a claim (`GET /id` from another address, an
/// old xdebbied): still bumps the epoch, so a claimer that read the
/// epoch before it loses its compare-and-set; the holder is unknown.
pub fn implicit(cur: &Claim, client: Ipv4Addr, now: &str) -> Claim {
    Claim {
        epoch: cur.epoch + 1,
        holder: None,
        vm: None,
        since: Some(now.to_string()),
        client: Some(client.to_string()),
        hostnqn: None,
    }
}

/// What the port looks like right now, for deciding whether the old
/// holder has to be cut.
pub struct Live<'a> {
    /// every address the fence admits on the port
    pub admitted: &'a [Ipv4Addr],
    /// remote addresses with a connection to the port
    pub peers: &'a [Ipv4Addr],
}

/// Must the connections on the port be torn down before `new` is
/// admitted? Not when nothing changes hands: the same address stays
/// admitted, nobody else is connected or admitted, the holder is the
/// same (or there was none) and the host NQN is unchanged.
pub fn needs_cut(old: &Claim, new: &Claim, live: &Live) -> bool {
    let Some(ip) = new
        .client
        .as_deref()
        .and_then(|c| c.parse::<Ipv4Addr>().ok())
    else {
        return true;
    };
    let others = live.admitted.iter().chain(live.peers).any(|a| *a != ip);
    let holder_changed = old.holder.is_some() && old.holder != new.holder;
    others || holder_changed || old.hostnqn != new.hostnqn || old.client != new.client
}

/// The steps of a handover, so their order is testable without nft,
/// nvmet or LVM.
pub trait Steps {
    fn persist(&mut self, c: &Claim) -> Result<()>;
    fn close(&mut self) -> Result<()>;
    fn cut(&mut self, hostnqn: Option<&str>) -> Result<()>;
    fn admit(&mut self, ip: Ipv4Addr) -> Result<()>;
}

/// Persist, then (when `cut`) close and cut, then admit; nothing after a
/// failed step runs, so a failure leaves the port closed, never open to
/// two. Without a cut the port is still re-admitted, which is itself
/// one transaction that leaves exactly `ip` in.
pub fn handover(s: &mut impl Steps, c: &Claim, cut: bool) -> Result<()> {
    let ip = c
        .client
        .as_deref()
        .and_then(|v| v.parse::<Ipv4Addr>().ok())
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "claim without a client address"))?;
    s.persist(c)?;
    if cut {
        s.close()?;
        s.cut(c.hostnqn.as_deref())?;
    }
    s.admit(ip)
}

// ---- nvmet --------------------------------------------------------------

/// One row of `/proc/net/tcp` or `/proc/net/tcp6`.
#[derive(Debug, Clone, PartialEq)]
pub struct Sock {
    pub local_port: u16,
    pub state: u8,
    pub inode: u64,
}

/// Every socket in a `/proc/net/tcp[6]` body.
pub fn parse_socks(body: &str) -> Vec<Sock> {
    body.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 10 {
                return None;
            }
            let (_, lport) = f[1].rsplit_once(':')?;
            Some(Sock {
                local_port: u16::from_str_radix(lport, 16).ok()?,
                state: u8::from_str_radix(f[3], 16).ok()?,
                inode: f[9].parse().ok()?,
            })
        })
        .collect()
}

/// TCP state LISTEN in /proc/net/tcp.
const TCP_LISTEN: u8 = 0x0A;

/// Sockets on `port` that someone still owns: not the listener, and a
/// nonzero inode. nvmet-tcp gives each queue socket a file
/// (`sock_alloc_file`) and drops it (`fput`) in its release work only
/// after `nvmet_sq_destroy` has waited for the queue's in-flight
/// requests; an orphan the kernel is finishing (FIN_WAIT, TIME_WAIT) has
/// inode 0.
pub fn owned_on_port(socks: &[Sock], port: u16) -> usize {
    socks
        .iter()
        .filter(|s| s.local_port == port && s.state != TCP_LISTEN && s.inode != 0)
        .count()
}

/// Read `/proc/net/tcp` and `/proc/net/tcp6`.
pub fn proc_socks() -> Vec<Sock> {
    let mut v = Vec::new();
    for f in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(b) = fs::read_to_string(f) {
            v.extend(parse_socks(&b));
        }
    }
    v
}

/// The `ports/<dir>` exporting subsystem `id`, if any.
pub fn port_dir_of(root: &Path, id: &str) -> Option<PathBuf> {
    fs::read_dir(root.join("ports"))
        .ok()?
        .flatten()
        .map(|p| p.path())
        .find(|p| p.join("subsystems").join(id).exists())
}

/// The host NQN and host id abe gives a client it knows only by address:
/// the same pair every time, and the reply's `nvme connect` line names
/// them. The NQN carries the host id, as the kernel wants it.
pub fn derived_host(ip: Ipv4Addr) -> (String, String) {
    let [a, b, c, d] = ip.octets();
    let id = format!("abe00000-0000-4000-8000-0000{a:02x}{b:02x}{c:02x}{d:02x}");
    (format!("nqn.2014-08.org.nvmexpress:uuid:{id}"), id)
}

/// The host NQN to admit for `ip` when the request names none: `own` (this
/// box's, when `ip` is one of its addresses), else the one `ip` last
/// claimed a volume with, else the one derived from the address.
pub fn host_for(ip: Ipv4Addr, own: Option<String>, claims: &[Claim]) -> String {
    let derived = derived_host(ip).0;
    let addr = ip.to_string();
    own.or_else(|| {
        claims
            .iter()
            .filter(|c| c.client.as_deref() == Some(addr.as_str()))
            .filter(|c| c.hostnqn.as_ref().is_some_and(|n| *n != derived))
            .max_by(|a, b| a.since.cmp(&b.since))
            .and_then(|c| c.hostnqn.clone())
    })
    .unwrap_or(derived)
}

/// Make `hostnqn` the only host subsystem `id` admits (`allowed_hosts`
/// holds just its link), or, with None, admit nobody (links removed).
/// `attr_allow_any_host` is 0 either way. nvmet checks this at connect
/// time only; existing controllers are what `cut` is for.
pub fn set_allowed_hosts(root: &Path, id: &str, hostnqn: Option<&str>) -> Result<()> {
    let subsys = root.join("subsystems").join(id);
    let allowed = subsys.join("allowed_hosts");
    let any = subsys.join("attr_allow_any_host");
    if let Some(nqn) = hostnqn {
        if !valid_hostnqn(nqn) {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                format!("bad hostnqn {nqn:?}"),
            ));
        }
        let host = root.join("hosts").join(nqn);
        fs::create_dir_all(&host)?;
        fs::create_dir_all(&allowed)?;
        // close first: with allow_any_host 1 the list does not matter
        fs::write(&any, "0")?;
        for l in fs::read_dir(&allowed)?.flatten() {
            if l.file_name().to_str() != Some(nqn) {
                fs::remove_file(l.path())?;
            }
        }
        let link = allowed.join(nqn);
        if fs::symlink_metadata(&link).is_err() {
            std::os::unix::fs::symlink(&host, &link)?;
        }
    } else {
        fs::write(&any, "0")?;
        if let Ok(d) = fs::read_dir(&allowed) {
            for l in d.flatten() {
                fs::remove_file(l.path())?;
            }
        }
    }
    Ok(())
}

/// Tear down every nvmet controller on `id`'s port and wait until their
/// in-flight I/O is finished, then export it again on the same port with
/// `hostnqn` as its only host (None: nobody). Run with the port closed in
/// the fence.
///
/// - Removing `ports/<p>/subsystems/<id>` makes the kernel delete every
///   controller of the subsystem on that port (`nvmet_port_del_ctrls`)
///   and, the port having no other subsystem, stop listening.
///   `nvmet_tcp_delete_ctrl` shuts each queue socket down.
/// - `socks()` is polled until no owned socket is left on the port, at
///   most `wait`: a queue's socket goes only after its requests are done.
/// - Each namespace is disabled (`nvmet_ns_disable` waits for every
///   request still holding the namespace) and enabled again.
/// - The link is made again: nvmet listens, and only the new holder can
///   get through the fence.
///
/// On a timeout the link and namespaces are restored (the fence stays
/// closed) and the error says so.
pub fn cut(
    root: &Path,
    id: &str,
    port: u16,
    hostnqn: Option<&str>,
    wait: Duration,
    socks: impl Fn() -> Vec<Sock>,
) -> Result<()> {
    let dir = port_dir_of(root, id).ok_or_else(|| {
        Error::new(
            ErrorKind::NotFound,
            format!("{id} is not exported on any nvmet port"),
        )
    })?;
    let link = dir.join("subsystems").join(id);
    let subsys = root.join("subsystems").join(id);
    log::info!("cut {id} on {port}: unlinking {}", link.display());
    fs::remove_file(&link)?;
    let relink = || -> Result<()> {
        if fs::symlink_metadata(&link).is_err() {
            std::os::unix::fs::symlink(&subsys, &link)?;
        }
        Ok(())
    };
    let deadline = Instant::now() + wait;
    loop {
        let n = owned_on_port(&socks(), port);
        if n == 0 {
            break;
        }
        if Instant::now() >= deadline {
            let _ = relink();
            return Err(Error::new(
                ErrorKind::TimedOut,
                format!(
                    "{n} connection(s) to {port} still open {}s after nvmet deleted their controllers; port left closed",
                    wait.as_secs()
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut res = Ok(());
    if let Ok(nss) = fs::read_dir(subsys.join("namespaces")) {
        for ns in nss.flatten() {
            let en = ns.path().join("enable");
            log::info!("cut {id}: cycling {}", en.display());
            res = res.and(fs::write(&en, "0")).and(fs::write(&en, "1"));
        }
    }
    let res = res.and_then(|_| set_allowed_hosts(root, id, hostnqn));
    // always link again, even after an error: the fence decides who gets in
    relink().and(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn req(holder: &str, epoch: u64) -> ClaimRequest {
        ClaimRequest {
            holder: holder.into(),
            vm: Some("0f3c".into()),
            expect_epoch: epoch,
            hostnqn: None,
        }
    }
    const A: Ipv4Addr = Ipv4Addr::new(10, 22, 1, 1);
    const B: Ipv4Addr = Ipv4Addr::new(10, 22, 2, 1);

    #[test]
    fn compare_and_set() {
        let c0 = Claim::default();
        let c1 = decide(&c0, &req("eyrie-4", 0), A, "t1").unwrap();
        assert_eq!(c1.epoch, 1);
        assert_eq!(c1.holder.as_deref(), Some("eyrie-4"));
        assert_eq!(c1.client.as_deref(), Some("10.22.1.1"));
        // a stale epoch loses and is shown the claim as it stands
        assert_eq!(
            decide(&c1, &req("eyrie-5", 0), B, "t2"),
            Err(Box::new(c1.clone()))
        );
        let c2 = decide(&c1, &req("eyrie-5", 1), B, "t2").unwrap();
        assert_eq!((c2.epoch, c2.client.as_deref()), (2, Some("10.22.2.1")));
        // an implicit move bumps the epoch too, so a claimer that saw 2 loses
        let c3 = implicit(&c2, A, "t3");
        assert_eq!((c3.epoch, c3.holder.as_deref()), (3, None));
        assert!(decide(&c3, &req("eyrie-5", 2), B, "t4").is_err());
    }

    #[test]
    fn racing_claims_one_wins() {
        // What OPS gives the real handler: the read, compare and write of
        // the claim happen under one lock. 16 claimers all saw epoch 0.
        let store = Arc::new(Mutex::new(Claim::default()));
        let wins: Vec<bool> = (0..16)
            .map(|i| {
                let store = store.clone();
                std::thread::spawn(move || {
                    let mut cur = store.lock().unwrap();
                    match decide(&cur, &req(&format!("box-{i}"), 0), A, "t") {
                        Ok(c) => {
                            *cur = c;
                            true
                        }
                        Err(_) => false,
                    }
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect();
        assert_eq!(wins.iter().filter(|w| **w).count(), 1);
        assert_eq!(store.lock().unwrap().epoch, 1);
    }

    #[test]
    fn claim_survives_a_restart_in_tags() {
        let c = Claim {
            epoch: 7,
            holder: Some("eyrie-5".into()),
            vm: Some("5c1d0e7e-3f1a-4b0c-9a77-1f2e3d4c5b6a".into()),
            since: Some("2026-11-28T10:00:00Z".into()),
            client: Some("10.22.2.1".into()),
            hostnqn: Some(
                "nqn.2014-08.org.nvmexpress:uuid:1b4e28ba-2fa1-11d2-883f-0016d3cca427".into(),
            ),
        };
        // what lvchange is given is what a restarted abe reads back
        let tags = c.to_tags();
        assert_eq!(Claim::from_tags(&tags), c);
        // ... alongside abe's other tags
        let mut all = vec![
            "abe_port=23004".to_string(),
            "abe_name=vm-x-root".to_string(),
        ];
        all.extend(tags.clone());
        assert_eq!(Claim::from_tags(&all), c);
        // every tag value is one LVM accepts
        for t in &tags {
            assert!(
                t.chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || "_+.-/=!:#&".contains(ch)),
                "{t}"
            );
        }
        // a volume never claimed is epoch 0
        assert_eq!(Claim::from_tags(&["abe_port=1".into()]).epoch, 0);
    }

    #[test]
    fn retag_replaces_the_claim_only() {
        let old: Vec<String> = [
            "abe_port=23004",
            "abe_epoch=3",
            "abe_holder=eyrie-4",
            "abe_vm=v1",
            "abe_since=t1",
            "abe_client=10.22.1.1",
            "abe_hostnqn=nqn.old",
        ]
        .map(String::from)
        .into();
        let new = Claim {
            epoch: 4,
            holder: Some("eyrie-5".into()),
            vm: Some("v1".into()),
            since: Some("t2".into()),
            client: Some("10.22.2.1".into()),
            hostnqn: None,
        };
        let (del, add) = new.retag(&old);
        assert_eq!(
            del,
            [
                "abe_epoch=3",
                "abe_holder=eyrie-4",
                "abe_since=t1",
                "abe_client=10.22.1.1",
                "abe_hostnqn=nqn.old"
            ]
        );
        assert_eq!(
            add,
            [
                "abe_epoch=4",
                "abe_holder=eyrie-5",
                "abe_since=t2",
                "abe_client=10.22.2.1"
            ]
        );
    }

    #[test]
    fn hostnqns() {
        assert!(valid_hostnqn(
            "nqn.2014-08.org.nvmexpress:uuid:1b4e28ba-2fa1-11d2-883f-0016d3cca427"
        ));
        assert!(!valid_hostnqn("eyrie-5"));
        assert!(!valid_hostnqn("nqn.a/b"));
        assert!(!valid_hostnqn("nqn.a b"));
        assert!(!valid_hostnqn(&format!("nqn.{}", "x".repeat(220))));
    }

    #[test]
    fn cut_only_when_something_changes_hands() {
        let a = "10.22.1.1".parse().unwrap();
        let b = "10.22.2.1".parse().unwrap();
        let created = Claim {
            client: Some("10.22.1.1".into()),
            ..Default::default()
        };
        let mine = decide(&created, &req("eyrie-4", 0), a, "t").unwrap();
        // the creator claims its own fresh volume: no blip
        let live = Live {
            admitted: &[a],
            peers: &[a],
        };
        assert!(!needs_cut(&created, &mine, &live));
        // ... and re-claims it later
        let again = decide(&mine, &req("eyrie-4", 1), a, "t").unwrap();
        assert!(!needs_cut(&mine, &again, &live));
        // someone else is still connected (a leftover session): cut
        assert!(needs_cut(
            &mine,
            &again,
            &Live {
                admitted: &[a],
                peers: &[a, b]
            }
        ));
        // a second element for the port: cut
        assert!(needs_cut(
            &mine,
            &again,
            &Live {
                admitted: &[a, b],
                peers: &[]
            }
        ));
        // another box: cut
        let theirs = decide(&mine, &req("eyrie-5", 1), b, "t").unwrap();
        assert!(needs_cut(
            &mine,
            &theirs,
            &Live {
                admitted: &[a],
                peers: &[]
            }
        ));
        // another holder name from the same address: cut
        let same_ip = decide(&mine, &req("eyrie-5", 1), a, "t").unwrap();
        assert!(needs_cut(&mine, &same_ip, &live));
    }

    /// Records the steps; fails the one named.
    struct Rec(Vec<String>, &'static str);
    impl Rec {
        fn step(&mut self, s: String) -> Result<()> {
            let fail = s.starts_with(self.1);
            self.0.push(s);
            if fail {
                Err(Error::other("boom"))
            } else {
                Ok(())
            }
        }
    }
    impl Steps for Rec {
        fn persist(&mut self, c: &Claim) -> Result<()> {
            self.step(format!("persist {}", c.epoch))
        }
        fn close(&mut self) -> Result<()> {
            self.step("close".into())
        }
        fn cut(&mut self, h: Option<&str>) -> Result<()> {
            self.step(format!("cut {h:?}"))
        }
        fn admit(&mut self, ip: Ipv4Addr) -> Result<()> {
            self.step(format!("admit {ip}"))
        }
    }

    #[test]
    fn handover_cuts_the_old_before_admitting_the_new() {
        let c = decide(&Claim::default(), &req("eyrie-5", 0), B, "t").unwrap();
        let mut r = Rec(vec![], "-");
        handover(&mut r, &c, true).unwrap();
        assert_eq!(r.0, ["persist 1", "close", "cut None", "admit 10.22.2.1"]);
        // no cut: persist and the one-transaction re-admit only
        let mut r = Rec(vec![], "-");
        handover(&mut r, &c, false).unwrap();
        assert_eq!(r.0, ["persist 1", "admit 10.22.2.1"]);
        // a failure stops everything after it: the new holder is never
        // admitted while the old may still be connected
        for (fail, done) in [
            ("persist", vec!["persist 1"]),
            ("close", vec!["persist 1", "close"]),
            ("cut", vec!["persist 1", "close", "cut None"]),
        ] {
            let mut r = Rec(vec![], fail);
            assert!(handover(&mut r, &c, true).is_err());
            assert_eq!(r.0, done, "failing {fail}");
        }
    }

    #[test]
    fn only_the_holder_at_its_epoch_releases() {
        let held = decide(&Claim::default(), &req("simply", 0), B, "t").unwrap();
        let rel = |h: &str, e| ReleaseRequest {
            holder: h.into(),
            expect_epoch: e,
        };
        let r = decide_release(&held, &rel("simply", 1), "u").unwrap();
        assert_eq!(r.epoch, 2);
        assert_eq!(
            (r.holder, r.vm, r.client, r.hostnqn),
            (None, None, None, None)
        );
        assert_eq!(r.since.as_deref(), Some("u"));
        // another box, a stale epoch, or a claim nobody holds: 409
        assert_eq!(
            *decide_release(&held, &rel("timesink", 1), "u").unwrap_err(),
            held
        );
        assert_eq!(
            *decide_release(&held, &rel("simply", 0), "u").unwrap_err(),
            held
        );
        let free = Claim::default();
        assert!(decide_release(&free, &rel("simply", 0), "u").is_err());
    }

    #[test]
    fn a_released_claim_is_taken_by_anyone() {
        let held = decide(&Claim::default(), &req("simply", 0), B, "t").unwrap();
        let r = decide_release(
            &held,
            &ReleaseRequest {
                holder: "simply".into(),
                expect_epoch: 1,
            },
            "u",
        )
        .unwrap();
        let c = decide(&r, &req("timesink", 2), A, "v").unwrap();
        assert_eq!((c.epoch, c.holder.as_deref()), (3, Some("timesink")));
        // the tags round-trip with nothing held
        assert_eq!(Claim::from_tags(&r.to_tags()), r);
    }

    #[test]
    fn release_closes_and_cuts_and_admits_nobody() {
        let c = Claim {
            epoch: 2,
            ..Claim::default()
        };
        let mut r = Rec(vec![], "-");
        release(&mut r, &c).unwrap();
        assert_eq!(r.0, ["persist 2", "close", "cut None"]);
        let mut r = Rec(vec![], "close");
        assert!(release(&mut r, &c).is_err());
        assert_eq!(r.0, ["persist 2", "close"]);
    }

    const TCP: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0101160A:59D8 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 4001 1 0 100 0 0 10 0\n\
   1: 0101160A:59D8 0101170A:C350 01 00000000:00000000 00:00000000 00000000     0        0 4002 1 0 20 4 30 10 -1\n\
   2: 0101160A:59D8 0101170A:C351 06 00000000:00000000 03:00000A1B 00000000     0        0 0 3 0\n\
   3: 0101160A:59D9 0101170A:C352 01 00000000:00000000 00:00000000 00000000     0        0 4003 1 0 20 4 30 10 -1\n";

    #[test]
    fn counts_owned_sockets() {
        let s = parse_socks(TCP);
        assert_eq!(s.len(), 4);
        assert_eq!(
            s[1],
            Sock {
                local_port: 23000,
                state: 1,
                inode: 4002
            }
        );
        // the listener and the TIME_WAIT orphan do not count
        assert_eq!(owned_on_port(&s, 23000), 1);
        assert_eq!(owned_on_port(&s, 23001), 1);
        assert_eq!(owned_on_port(&s, 23002), 0);
        let v6 = "header\n   0: 0000000000000000FFFF00000101160A:59D8 0000000000000000FFFF00000101170A:C350 01 0:0 0:0 0 0 0 77 1\n";
        assert_eq!(owned_on_port(&parse_socks(v6), 23000), 1);
    }

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(tag: &str) -> Tmp {
            let d = std::env::temp_dir().join(format!("abe-claim-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A configfs-shaped tree with `id` exported on port 23000.
    fn fake_nvmet(root: &Path, id: &str) {
        let ns = root.join("subsystems").join(id).join("namespaces/1");
        fs::create_dir_all(&ns).unwrap();
        fs::create_dir_all(root.join("subsystems").join(id).join("allowed_hosts")).unwrap();
        fs::write(ns.join("enable"), "1").unwrap();
        fs::write(
            root.join("subsystems").join(id).join("attr_allow_any_host"),
            "1",
        )
        .unwrap();
        let p = root.join("ports/23000/subsystems");
        fs::create_dir_all(&p).unwrap();
        std::os::unix::fs::symlink(root.join("subsystems").join(id), p.join(id)).unwrap();
    }

    #[test]
    fn cut_unlinks_waits_and_relinks() {
        let t = Tmp::new("cut");
        let id = "0123456789abcdef0123456789abcdef";
        fake_nvmet(&t.0, id);
        // the socket goes away on the third look, and only after the
        // link was removed
        let looks = std::cell::Cell::new(0);
        let link = t.0.join("ports/23000/subsystems").join(id);
        let socks = || {
            assert!(
                fs::symlink_metadata(&link).is_err(),
                "looked before unlinking"
            );
            looks.set(looks.get() + 1);
            if looks.get() < 3 {
                parse_socks(TCP)
            } else {
                vec![]
            }
        };
        let nqn = "nqn.2014-08.org.nvmexpress:uuid:b";
        cut(&t.0, id, 23000, Some(nqn), Duration::from_secs(5), socks).unwrap();
        assert_eq!(looks.get(), 3);
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        let sub = t.0.join("subsystems").join(id);
        assert_eq!(
            fs::read_to_string(sub.join("namespaces/1/enable")).unwrap(),
            "1"
        );
        assert_eq!(
            fs::read_to_string(sub.join("attr_allow_any_host")).unwrap(),
            "0"
        );
        let hosts: Vec<_> = fs::read_dir(sub.join("allowed_hosts"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        assert_eq!(hosts, [nqn]);
        // a new holder's NQN replaces it; None admits nobody
        set_allowed_hosts(&t.0, id, Some("nqn.c")).unwrap();
        assert_eq!(fs::read_dir(sub.join("allowed_hosts")).unwrap().count(), 1);
        set_allowed_hosts(&t.0, id, None).unwrap();
        assert_eq!(fs::read_dir(sub.join("allowed_hosts")).unwrap().count(), 0);
        assert_eq!(
            fs::read_to_string(sub.join("attr_allow_any_host")).unwrap(),
            "0"
        );
    }

    #[test]
    fn host_for_a_client_that_names_none() {
        let ip: Ipv4Addr = "10.22.5.1".parse().unwrap();
        let (derived, hostid) = derived_host(ip);
        assert_eq!(hostid, "abe00000-0000-4000-8000-00000a160501");
        assert!(valid_hostnqn(&derived) && derived.ends_with(&hostid));
        let c = |client: &str, nqn: &str, since: &str| Claim {
            client: Some(client.into()),
            hostnqn: Some(nqn.into()),
            since: Some(since.into()),
            ..Claim::default()
        };
        let claims = [
            c("10.22.5.1", "nqn.old", "2026-12-01T00:00:00Z"),
            c("10.22.5.1", "nqn.new", "2026-12-02T00:00:00Z"),
            c("10.22.5.1", &derived, "2026-12-03T00:00:00Z"),
            c("10.22.0.1", "nqn.other", "2026-12-03T00:00:00Z"),
        ];
        assert_eq!(host_for(ip, None, &claims), "nqn.new");
        assert_eq!(host_for(ip, Some("nqn.own".into()), &claims), "nqn.own");
        assert_eq!(host_for(ip, None, &claims[3..]), derived);
    }

    #[test]
    fn cut_times_out_closed_and_relinked() {
        let t = Tmp::new("cut-timeout");
        let id = "fedcba9876543210fedcba9876543210";
        fake_nvmet(&t.0, id);
        let e = cut(&t.0, id, 23000, None, Duration::from_millis(200), || {
            parse_socks(TCP)
        })
        .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::TimedOut);
        assert!(e.to_string().contains("port left closed"), "{e}");
        // the export is back (the fence, closed by the caller, keeps it shut)
        assert!(port_dir_of(&t.0, id).is_some());
        // not exported at all
        assert_eq!(
            cut(&t.0, "nope", 23000, None, Duration::ZERO, Vec::new)
                .unwrap_err()
                .kind(),
            ErrorKind::NotFound
        );
    }
}
