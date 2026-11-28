//! Knocks: someone keeps trying to connect to a port fenced to someone
//! else, and abe says so in its own log.
//!
//! On 2026-11-28 one box kept ~37 NVMe/TCP controllers reconnecting every
//! 10 s, for hours, to ports abe had fenced to another box; and that other
//! box's own controllers did the same for 15 minutes after abe 0.10 cut
//! them. The fence reset every attempt and nobody was told: abe logged
//! nothing, only the initiators' kernels did.
//!
//! Now the fence counts them: a SYN to an exported port from an address
//! not admitted there updates a dynamic nft set, `knocks`, keyed by
//! `source . port`, with a packet counter per element (no rule verdict:
//! the reset rules after it still decide). Every `ABE_KNOCK_SECS` abe reads
//! the set (`nft -j list set inet abe knocks`) and logs one ERROR per
//! address and port that tried at least `ABE_KNOCK_MIN` times since the
//! last read, at most once per `ABE_KNOCK_QUIET_SECS` for the same pair.
//! The kernel does the counting; abe reads one set a minute.

use std::collections::HashMap;
use std::io::{Error, ErrorKind, Result};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

/// One element of the `knocks` set: who, which port, how many SYNs so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Knock {
    pub ip: Ipv4Addr,
    pub port: u16,
    pub packets: u64,
}

/// The elements of `nft -j list set inet abe knocks`.
pub fn parse(json: &str) -> Result<Vec<Knock>> {
    let v: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| Error::new(ErrorKind::InvalidData, format!("nft -j: {e}")))?;
    let mut out = Vec::new();
    let sets = v
        .get("nftables")
        .and_then(|n| n.as_array())
        .ok_or_else(|| Error::new(ErrorKind::InvalidData, "nft -j: no nftables array"))?;
    for o in sets {
        let Some(elems) = o
            .get("set")
            .and_then(|s| s.get("elem"))
            .and_then(|e| e.as_array())
        else {
            continue;
        };
        for e in elems {
            // {"elem": {"val": {"concat": [ip, port]}, "counter": {...}}}
            // with counters; a bare {"concat": [...]} without.
            let (val, counter) = match e.get("elem") {
                Some(el) => (el.get("val").unwrap_or(el), el.get("counter")),
                None => (e, None),
            };
            let Some(c) = val.get("concat").and_then(|c| c.as_array()) else {
                continue;
            };
            let ip = c
                .first()
                .and_then(|i| i.as_str())
                .and_then(|i| i.parse().ok());
            let port = c
                .get(1)
                .and_then(|p| p.as_u64())
                .and_then(|p| u16::try_from(p).ok());
            let packets = counter
                .and_then(|c| c.get("packets"))
                .and_then(|p| p.as_u64())
                .unwrap_or(0);
            if let (Some(ip), Some(port)) = (ip, port) {
                out.push(Knock { ip, port, packets });
            }
        }
    }
    Ok(out)
}

/// What to say this round: who knocked on which port, and how often since
/// the last read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    pub ip: Ipv4Addr,
    pub port: u16,
    pub attempts: u64,
}

/// Turns the counters into reports: the rise since the last read, at
/// least `min`, and not again for the same pair within `quiet`.
#[derive(Debug)]
pub struct Reporter {
    pub min: u64,
    pub quiet: Duration,
    last: HashMap<(Ipv4Addr, u16), u64>,
    said: HashMap<(Ipv4Addr, u16), Instant>,
}

impl Reporter {
    pub fn new(min: u64, quiet: Duration) -> Self {
        Self {
            min: min.max(1),
            quiet,
            last: HashMap::new(),
            said: HashMap::new(),
        }
    }

    pub fn tick(&mut self, knocks: &[Knock], now: Instant) -> Vec<Report> {
        let mut out = Vec::new();
        let mut seen = HashMap::new();
        for k in knocks {
            let key = (k.ip, k.port);
            // A counter lower than last time: the set was rebuilt (a
            // re-export replaces the table), so all of it is new.
            let before = self.last.get(&key).copied().unwrap_or(0);
            let rise = if k.packets >= before {
                k.packets - before
            } else {
                k.packets
            };
            seen.insert(key, k.packets);
            if rise < self.min {
                continue;
            }
            if self
                .said
                .get(&key)
                .is_some_and(|t| now.duration_since(*t) < self.quiet)
            {
                continue;
            }
            self.said.insert(key, now);
            out.push(Report {
                ip: k.ip,
                port: k.port,
                attempts: rise,
            });
        }
        self.last = seen;
        let quiet = self.quiet;
        self.said.retain(|_, t| now.duration_since(*t) < quiet);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = r#"{"nftables": [{"metainfo": {"version": "1.1.7"}}, {"set": {"family": "inet", "name": "knocks", "table": "abe", "type": ["ipv4_addr", "inet_service"], "handle": 2, "size": 4096, "flags": ["timeout", "dynamic"], "timeout": 600, "elem": [{"elem": {"val": {"concat": ["192.0.2.5", 23001]}, "expires": 599, "counter": {"packets": 3, "bytes": 180}}}, {"elem": {"val": {"concat": ["192.0.2.6", 23002]}, "expires": 12, "counter": {"packets": 1, "bytes": 60}}}], "stmt": [{"counter": null}]}}]}"#;

    #[test]
    fn parses_the_set_with_its_counters() {
        let k = parse(ONE).unwrap();
        assert_eq!(
            k,
            vec![
                Knock {
                    ip: "192.0.2.5".parse().unwrap(),
                    port: 23001,
                    packets: 3
                },
                Knock {
                    ip: "192.0.2.6".parse().unwrap(),
                    port: 23002,
                    packets: 1
                },
            ]
        );
        let empty = r#"{"nftables": [{"set": {"name": "knocks", "table": "abe"}}]}"#;
        assert!(parse(empty).unwrap().is_empty());
        assert!(parse("not json").is_err());
    }

    fn k(ip: &str, port: u16, packets: u64) -> Knock {
        Knock {
            ip: ip.parse().unwrap(),
            port,
            packets,
        }
    }

    #[test]
    fn reports_a_steady_knocker_once_per_quiet_spell() {
        let mut r = Reporter::new(3, Duration::from_secs(600));
        let t0 = Instant::now();
        // a reconnect loop: 6 SYNs a minute
        let rep = r.tick(&[k("192.0.2.5", 23001, 6), k("192.0.2.6", 23002, 2)], t0);
        assert_eq!(
            rep,
            vec![Report {
                ip: "192.0.2.5".parse().unwrap(),
                port: 23001,
                attempts: 6
            }]
        );
        // the next minutes: still knocking, but quiet for 10 minutes
        for m in 1..10u64 {
            let rep = r.tick(
                &[k("192.0.2.5", 23001, 6 + 6 * m)],
                t0 + Duration::from_secs(60 * m),
            );
            assert!(rep.is_empty(), "minute {m}: {rep:?}");
        }
        let rep = r.tick(&[k("192.0.2.5", 23001, 66)], t0 + Duration::from_secs(600));
        assert_eq!(rep.len(), 1, "after the quiet spell it is said again");
        assert_eq!(
            rep[0].attempts, 6,
            "the rise since the last read, not the total"
        );
    }

    #[test]
    fn a_one_off_is_not_a_knocker_and_a_rebuilt_set_starts_over() {
        let mut r = Reporter::new(3, Duration::from_secs(600));
        let t0 = Instant::now();
        assert!(r.tick(&[k("192.0.2.7", 23003, 1)], t0).is_empty());
        assert!(r
            .tick(&[k("192.0.2.7", 23003, 2)], t0 + Duration::from_secs(60))
            .is_empty());
        // the table was replaced: the counter is back at 4, all of it new
        let rep = r.tick(&[k("192.0.2.7", 23003, 4)], t0 + Duration::from_secs(120));
        assert!(rep.is_empty(), "4 - 2 = 2 is below the minimum");
        let rep = r.tick(&[k("192.0.2.7", 23003, 3)], t0 + Duration::from_secs(180));
        assert_eq!(rep.len(), 1, "a counter that went down is all new: 3");
    }
}
