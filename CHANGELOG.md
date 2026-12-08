# Changelog

## Unreleased

## 0.16.0

- Security fix: every route with an `<id>` in its path (`GET` and
  `DELETE /id`, `/clone`, `/seal`, `/grow`, `/qos`, `/claim`,
  `/claim/<id>/release`) now answers 404 unless the id is a volume id
  (32 hex characters), before it takes the lock or looks at LVM or
  nvmet. Until now these found the LV by name, so any client with a
  certificate could export, grow, claim, seal or delete any LV in the
  VG, not only abe's own: the thin pool's neighbours, a `wipe-<id>` LV
  waiting for its wipe, another program's LVs. `/clone` of a thin LV
  that is not an abe volume is now a 404 too.

## 0.15.0

- abe never sets nvmet's `attr_allow_any_host` any more. Every export
  admits one host NQN: the one the claim names; else, for a caller on the
  abe box itself, that box's `/etc/nvme/hostnqn`; else the one that address
  last claimed a volume with; else one derived from the address, which the
  reply's `nvme connect` line then names (`--hostnqn`, `--hostid`). A
  released volume admits nobody until the next claim. Replies have
  `hostnqn`.
- On upgrade, exports with nothing connected are closed to other hosts at
  the first start. One connected since before 0.15 with no host NQN
  recorded is left as it is until it is claimed, attached or exported
  again. A client that never claims must then use the `nvme connect` line
  from the reply of `GET /id/<id>`.

## 0.14.1

- Fixed: releasing a volume that was claimed with a hostnqn answered 503
  "released (epoch N) but the port was not cut cleanly: Invalid argument"
  and left the old holder's host allowed (the fence still kept it out).
  nvmet refuses `attr_allow_any_host` while `allowed_hosts` names a host
  ("Can't set allow_any_host when explicit hosts are set!"); abe now
  empties the list first.

## 0.14.0

- `ABE_LEADER` (feature `leader`): abe can follow the leader of the cluster
  that drives it and answer nobody else. `none`, the default, is abe on
  its own, as before. With `log` or `require`, the leader registers with
  `POST /leader` (its certificate, chained to `ABE_LEADER_CA`, and its
  term: a number and the UUID it made for that election), and every
  request must be signed by that leader's key in that term. abe keeps the
  leader in `ABE_LEADER_FILE` and only moves it forward: a deposed leader's
  requests are refused (409) with the current term, anyone else's (401).
  `log` checks and logs, and answers anyway, for the switch-over.
- A connection that is not TLS gets a green thumbs up and a close, as
  xdebbied answers, instead of a TLS alert.

## 0.13.0

- `POST /claim/<id>/release` (feature `release`): the holder of a volume's
  claim gives it back, at its epoch, once it has disconnected. The epoch
  grows, nobody holds the volume or is admitted, and the next box's
  `POST /claim` takes it without an approved takeover. Before, a claim
  could only be taken: a volume detached from a VM on one box (a drained
  Kubernetes node) stayed held by that box, and every other box was
  refused ("claim refused") until two admins approved a takeover. Anyone
  but the holder, or a stale epoch, gets a 409.

## 0.12.0

- Bandwidth in the QoS arbiter: every volume is capped at 80% of the
  drive's measured bytes/s (`ABE_QOS_CEILING_PCT`, as for IOPS; set
  `ABE_QOS_MAX_BPS` to cap it lower) and, when the drive is contended,
  guaranteed `ABE_QOS_GUARANTEE_BPS` (default 5 MB/s, lowered like the IOPS
  guarantee when many volumes share a slow drive). Bandwidth is shared out
  like IOPS once the drive's bytes/s is known: `ABE_BPS_CAPACITY`, or
  measured on the first run (10 s of 1M sequential writes after the IOPS
  run). A `drive.json` recorded by an older abe has no bandwidth, so
  bytes/s is not shaped until you set `ABE_BPS_CAPACITY` or delete the
  record to measure again.
- `/qos/<id>` adds `ceiling_bps`, `guarantee_bps`, `demand_bps` and the
  read/write split of both ceilings (`read_ceiling_iops`,
  `write_ceiling_iops`, `read_ceiling_bps`, `write_ceiling_bps`) for
  cgroup `io.max`. Each direction gets its recent demand plus headroom,
  the rest half and half, never less than the guarantee. Unlimited is
  `null`; `ceiling_iops` is now `null` (not absent) while the IOPS capacity
  is unknown.
- The arbiter starts at once instead of waiting for the measurement, so
  an `ABE_QOS_MAX_BPS` cap holds from startup.

- Deleting a volume wipes its data. The DELETE renames the LV
  `wipe-<id>` and answers at once; in the background abe discards a thin
  volume or zeroes a thick one in full, then runs `lvremove`. Wipes run one
  at a time at low I/O priority and start again after a restart. A thick
  volume whose zeroing fails is kept, so its extents never reach a new
  volume dirty. A repeated DELETE during the wipe answers 200.
- Startup checks the thin pool's `zero` setting too: with zeroing off a
  new volume can read a deleted one's data, logged at ERROR with the fix
  (`lvchange -Zy`). `warn_if_discards_ignored` became
  `warn_thin_pool_settings`.

- Docs checked against the code (2026-12-01): the reference, storage page
  and glossary cover the bytes/s ceilings, the new `/qos` fields and
  `ABE_BPS_CAPACITY`, `ABE_QOS_GUARANTEE_BPS`, `ABE_QOS_MAX_BPS`;
  `/volumes` lists `epoch` and `holder`; the fence has three nft sets
  (`knocks` too); version strings say 0.11.0, not 0.8.0. abe-csi applies
  only the IOPS ceilings so far, and compute.md says so.
  `/etc/default/abe` lists every setting abe reads, with its default
  (`ABE_VOL_SIZE`, `ABE_FIO_*`, `ABE_KNOCK_*` and `ABE_NVME_CLASS_PATH`
  were missing). `PACKAGE_README.md` no longer points at README sections
  that moved to `docs/`.

## 0.11.0

The API listens on `10.222.222.0:2` by default, `ABE_LISTEN` takes a list,
and addresses that keep knocking on a port fenced to someone else are
logged at ERROR.

**Upgrade notes**
- With `ABE_LISTEN` unset, abe now serves only this box (`10.222.222.0:2`
  on `lo`). A box serving others sets `ABE_LISTEN` explicitly, e.g.
  `10.222.222.0:2,10.22.X.1:2`. Boxes that already set `ABE_LISTEN`
  (timesink, simplyaviary) are unaffected.
- The package depends on `iproute2`.
- Before upgrading from 0.9 to this release on any box: check each volume's
  fence (`GET /claim/<id>`) names the host actually using it, and fix any
  that don't first -- 0.10+ enforces the fence on its first re-export.

- The default listen address is `10.222.222.0:2` on the loopback (was
  `0.0.0.0:443`): with `ABE_LISTEN` unset abe adds `10.222.222.0/32` to
  `lo` if it is missing (logged; the package now depends on `iproute2`)
  and serves only this box. Set `ABE_LISTEN` to serve other boxes.
  Port 2 is what the deployed boxes already use. Docs, examples, the
  Makefile health check, the e2e scripts and the ufw lines say port 2.
- `ABE_LISTEN` takes a comma-separated list, each address bound, one
  `Listening on` line each: `ABE_LISTEN=10.222.222.0:2,10.22.1.1:2` is
  the normal setting for a box that serves others. Exit 5 if any of them
  cannot be bound. An empty value means the default.
- Upgrading: an explicit `ABE_LISTEN` is used as before. A box that
  relied on the `0.0.0.0:443` default must set `ABE_LISTEN` (for example
  `ABE_LISTEN=10.222.222.0:2,ADDRESS:2`, or `ADDRESS:443` to keep the old
  port) before upgrading, or its remote clients lose it.

### Added
- Knocks: an address that keeps trying a port fenced to someone else is
  logged at ERROR, with the volume, the address the fence admits and the
  holder (on 2026-11-28 a box kept ~37 controllers reconnecting to fenced
  ports every 10 s for hours, and abe said nothing). The fence counts each
  SYN to an exported port from an address not admitted there in a dynamic
  nft set, `knocks`, with a counter per element; every `ABE_KNOCK_SECS`
  (60; 0 off) abe reads it and logs an address with at least
  `ABE_KNOCK_MIN` (3) attempts since the last read, at most once per
  `ABE_KNOCK_QUIET_SECS` (600) for each address and port. The rule has no
  verdict; the resets after it are unchanged. Tested with real nft and
  sockets in a network namespace.

## 0.10.0

Claims fence a volume to one holder (xdebbie #64), and the QoS guarantee
gets a ceiling. Cut at the user's call (2026-11-28).

### Claims: one holder per volume, and the old one cut off (xdebbie #64)

A second box started duplicates of the first box's VMs; one had an abe
disk, and with 0.9 both boxes could write it. Now:

- `POST /claim/<id>` with `{"holder", "vm", "expect_epoch", "hostnqn"}`:
  a compare-and-set on the volume's claim epoch. 200 with the export
  reply plus `epoch`, `holder`, `vm`, `since`, `hostnqn`; 409 with the
  current claim; 503 if the old holder could not be cut in time (port
  closed). `GET /claim/<id>` reads it. Feature `claim` in `/version`;
  `/volumes` shows `epoch` and `holder`. The claim is kept in new tags
  `abe_epoch`, `abe_holder`, `abe_vm`, `abe_since`, `abe_hostnqn`.
- Every holder change is a handover: record the claim, close the port in
  one nft transaction, tear down nvmet's controllers (unlink the port's
  subsystem, wait until the queue sockets are released, which the kernel
  does only after their in-flight requests completed, cycle the
  namespace, set `allowed_hosts`, link again), then admit the new
  address in one transaction. The claim answers only after all of it.
  Every connection on the port blips once.
- `GET /id` (and `?name=`/`?base=` retries) from another address is an
  implicit claim: same handover, epoch + 1, holder cleared, logged as
  `UNCLAIMED FENCE MOVE`. `ABE_FENCE_REQUIRE_CLAIM=1` makes it a 409
  (off by default for xdebbied versions that do not claim).
  `ABE_FENCE_CUT_SECS` (10) bounds the wait for the old connections.
- The fence resets established connections from addresses no longer
  admitted (`ct direction original` rule), not only new SYNs; a local
  initiator's SYN-ACK is still never reset. The table now needs
  conntrack (nft loads it).
- The fence keeps one address per port: every change is one transaction
  that removes everything on the port first, read back after. 0.9's set
  parser kept one element per port, so a second one would have survived
  closing the port.
- Each re-export pass (startup, `GET /reexport`) cuts anyone still
  connected to a port who is not its client, and re-applies a claimed
  host NQN.
- **Upgrade note:** a session that 0.9 let survive a move is cut on the
  first re-export pass after the upgrade. Before upgrading, compare
  `ss -tn state established '( sport >= :23000 and sport <= :23999 )'`
  with the `client` of each volume in `/volumes`.
- Tests: the compare-and-set (16 racing claimers, one wins), the claim
  through tags and back (a restart), the handover's order (nothing is
  admitted after a failed step), golden nft transactions, the nvmet cut
  on a fake configfs, and the fence with real sockets in a network
  namespace (an established connection from the old address is reset and
  nothing it sends after the handover arrives). `tests/fence-handover.sh`
  does the real thing against nvmet on one box with two addresses.

### QoS: a ceiling on the guarantee

- IOPS arbiter: each active volume's guarantee is at most
  `ABE_QOS_GUARANTEE_IOPS` (default 250), then lowered as before to half its
  fair share and its part of `ABE_QOS_GUARANTEE_PCT` of the drive. On a
  182k IOPS drive with 81 volumes the old rule guaranteed each ~740.

## 0.9.1

Docs and a hint; no code changes. Cut without the full release gate at
the user's call (2026-11-27); `alpha` points here.

- Docs rewritten in six parts: getting started, network, storage,
  compute, reference, glossary (#19); a one-screen README (#18).
- The package's postinst points its TLS hint at `docs/network.md`.
- The version says what it is: the `v0.9.0` tag sat on a commit whose
  Cargo.toml still read 0.8.0, so its package was named 0.8.0. 0.9.1 is
  the first package named 0.9.

## 0.8.0

The release where growing a volume is tested end to end: aviary's PVC
expansion (abe-csi 0.6.0, through xdebbie 0.22's `POST /v1/volumes/{id}/grow`)
calls abe's `GET /grow/<id>?bytes=N`. abe's own code is as in 0.7.3; 0.7.3
was never tagged, so 0.8.0 also carries its licence change.

- Tests for grow (#16): the size rounding (`bytes_to_lv_size`: whole MiB,
  rounded up, at least 4M) and the nvmet step, split out as
  `revalidate_namespaces` (every namespace revalidated, an unexported volume
  none, a kernel without `revalidate_size` an error).
- `LICENSE`: the full GPLv3 text (#11, was 0.7.3).

## 0.7.3

- `LICENSE`: the full GPLv3 text, so the licence the package declares ships
  with the source (#11). No code changes.

## 0.7.2

- `GET /grow/<id>?bytes=N`: grow a volume (never shrink it). `lvextend`, then
  each nvmet namespace exporting it re-reads its size (`revalidate_size`), so
  a connected initiator sees the new size without reconnecting. The
  filesystem on it is left alone: aviary uses the new space as a write-test
  reserve after the filesystem's end. Feature `grow` in `/version`.

## 0.7.1

The IOPS arbiter release. (A `v0.7.0` tag already exists on GitHub, on an
older commit that still built 0.6.1; this is the first real 0.7 release.)

## 0.7.0

- IOPS arbiter (`src/qos.rs`): the exports share the drive with whatever
  else the host runs (on an xdebbie hub, the VMs' own disks and etcd).
  Every 5 s abe reads each exported LV's I/O counters and gives every
  volume a ceiling: each active volume is guaranteed the smaller of half
  its fair share and its part of 33% of the drive; one volume may burst to
  80%; all of them together never past 80%. Below 90% of that nothing is
  shaped. `GET /qos` and `GET /qos/<id>` report the ceilings; initiators
  enforce them (abe-csi, with cgroup `io.max`). `ABE_QOS_GUARANTEE_PCT`,
  `ABE_QOS_CEILING_PCT` and `ABE_QOS_INTERVAL_SECS` tune it.
- The drive's IOPS: `ABE_IOPS_CAPACITY` if set; otherwise abe measures it
  once (10 s of fio, 4k random writes at iodepth 32 from 4 jobs, on a
  scratch LV it then removes), only while the drive is quiet (I/O pressure
  under `ABE_QOS_QUIET_PCT`, 2%, over the last minute; otherwise it tries
  again every `ABE_QOS_RETRY_SECS`, 10 min), and records it in
  `/var/lib/abe/drive.json` (`ABE_QOS_RECORD`). Delete that file to
  measure again; `ABE_QOS_MEASURE=0` never measures.

## 0.6.1

- LVM watchdog reworked. 0.6.0 deleted any controller that was
  `connecting` at the moment its 10 s alarm fired; on timesink that
  removed the root disk of a running VM seconds after abe started.
  Now, while an LVM command runs, abe looks every second and deletes a
  controller only after seeing it `connecting` on every look for
  `ABE_LVM_ALARM` seconds (default 10). One that recovers in between
  is left alone.
- The deadline is capped 5 s under the kernel NVMe `io_timeout`
  (`/sys/module/nvme_core/parameters/io_timeout`, usually 30 s),
  whatever `ABE_LVM_ALARM` says.
- Every look is logged at WARN: the command, how long it has run, its
  pid, scheduler state and open devices; its kernel stack when that
  changes; and every NVMe-oF controller that is not `live` (state,
  address, nqn, `ctrl_loss_tmo`, `reconnect_delay`, namespaces, how
  long it has been `connecting`). A deletion also logs which processes
  had the controller's namespaces open, and a command that ran over a
  second logs how long it took.

## 0.6.0

- LVM watchdog: an LVM command still running after `ABE_LVM_ALARM`
  seconds (default 10) makes abe delete every NVMe-oF controller on the
  host that is stuck `connecting`, and again at each further interval.
  LVM scans every block device, so a controller whose target was gone
  (`ctrl_loss_tmo=off`) hung `lvchange` forever; abe held its lock
  behind it, the API stopped accepting and `/version` timed out.

## 0.5.2

- `/clone` retried with the same `name` returned the existing volume
  with `bytes` twice in the JSON (once from the export, once from the
  clone reply); xdebbied's reader refused it (`duplicate field bytes`),
  so a VM whose first clone succeeded but whose reconcile pass was
  retried never got its root disk. One `bytes` now; e2e re-asks a clone
  h.

## 0.5.1

- Startup checks `ABE_LISTEN` and loads the TLS material **before**
  touching nvmet, the port reservation or the nftables fence, so a bad
  path in `/etc/default/abe` exits 3 with nothing changed on the host.
- `blkdiscard --force`: util-linux >= 2.38 refuses to discard a device
  carrying a signature, which made every GPT volume's `/clone` and
  `/seal` trim report `trimmed: false`.
- `make install` / `make deploy` reinstall even at the same version and
  keep the local `/etc/default/abe` (`Dpkg::Options::=--force-confold`);
  the package revision comes from `[package.metadata.deb] revision`.
  `make deploy` says plainly when the remote `/version` check fails.
- (0.5.1-2) Upgrading the package restarts abe if it was running: `prerm` stops it
  (as before) and notes that it was active, `postinst` starts the new
  one. A plain `apt install ./abe-block-exporter_*.deb` used to leave
  abe stopped, exports and fence down, until someone noticed.

## 0.5.0

The API moves to HTTPS with mutual TLS, and every nvmet port is fenced
to the address that asked for it.

### Port range 23000-23999; fence keyed on exported ports

- The default nvmet port range moves from 44001-44999 to 23000-23999,
  outside the kernel's ephemeral range (32768-60999). Override with
  `ABE_PORT_MIN`/`ABE_PORT_MAX` as before; a volume recorded on an old
  port is moved into the range at the next re-export (`moved` in the
  summary) and stays fenced on the old port until then.
- The fence rejects SYNs to the `ports` set (every exported port) rather
  than to the configured range, so exports that survive a range change
  are still fenced. `nft list table inet abe` shows both sets.
- Firewalls that allowed 44000:44999 need the new range (ufw:
  `allow in on wg-flock proto tcp from 10.22.0.0/16 to any port 23000:23999`).

### Fence rules judge SYNs only; port range reserved from ephemeral use

- The reject rules match only bare SYNs. For a local initiator both
  directions of a connection pass the input hook, and with the
  ephemeral port range (32768-60999) overlapping 44001-44999 the
  SYN-ACK back to it was reset about one connection in thirty — an
  `nvme connect` opens seventeen, so roughly every other local connect
  timed out (`failed to connect socket: -110`). Found by e2e scenario 8.
- At startup abe appends its port range to
  `net.ipv4.ip_local_reserved_ports` (best effort, logged), so a local
  client can no longer take a source port abe later exports on.

### TLS

- The API is served over TLS with a **required client certificate**:
  abe presents `ABE_TLS_CERT` / `ABE_TLS_KEY` (default
  `/etc/abe/cert.pem`, `/etc/abe/key.pem`) and accepts only clients
  chaining to `ABE_TLS_CA` (`/etc/abe/ca.pem`). A missing or unreadable
  file is fatal at startup (exit 3) and names the path.
- `ABE_LISTEN` now defaults to `0.0.0.0:443` (was `:80`).
- `ABE_TLS=off` keeps plain HTTP for the unprivileged test harness;
  warned about at every start.
- `/version` reports `"tls": true|false` and lists `tls` and `fence`
  among its features.
- `Listening on https://…` at startup.

### Port fence

- abe owns the nftables table `inet abe`: a set of `(client ip, port)`
  pairs and an input chain that resets every other TCP connection to
  `ABE_PORT_MIN-ABE_PORT_MAX` (IPv6 too). Installed before anything is
  exported (exit 4 if nft fails), rebuilt atomically on every
  re-export pass with every live export already in it. `ABE_NFT`
  overrides the binary; the package depends on `nftables` and the unit
  orders after `nftables.service`.
- `/configure`, `GET /id/<id>` and `/clone/<id>` open the new port to
  the **TLS peer address of the request** (never a parameter). If the
  fence cannot be opened the export is torn down and the request fails.
  `GET /id` on an exported volume moves its port to the caller. A
  delete or seal closes the port before the export goes.
- Requests from an IPv6 address (other than v4-mapped) are a 400:
  `fence needs an IPv4 client address`.
- New tag `abe_client=<ipv4>`; `client` in `/configure`, `/id`,
  `/clone` replies and in `/volumes` (what the fence allows right now).
- Volumes exported by 0.4.0 have no client tag: on the first re-export
  pass the single established connection to their port is **adopted**
  (fence opened, tag written, `adopted <ip> for <id> on <port>`
  logged); with none or several the port stays closed, the id is in
  `reexport.closed` and `/utilization.warnings` carries `N volume(s)
  exported with no client; closed until attached again`. The next
  `GET /id` opens it.
- `GET /reexport` rebuilds the table from scratch.

### Packaging and tests

- `debian/abe.default` documents `ABE_TLS*` and `ABE_NFT`; the
  "installed without authentication" postinst banner is gone;
  `SECURITY_AUDIT.md` rewritten for the new controls and what the fence
  does not do.
- `make install` / `make deploy` verify `/version` with the TLS
  settings from the target's `/etc/default/abe`.
- `tests/e2e.sh` reads the TLS settings from `/etc/default/abe`, sends
  every request through `$CURL`, and adds scenarios 10–14: no client
  cert refused, fence after configure/DELETE, fence from a second local
  address (`curl --interface`, `nvme connect --host-traddr`), adoption
  across a restart, and `GET /reexport` after `nft destroy table inet
  abe`. `tests/nvmet-wipe.sh --all` destroys the fence too.
- Unit tests for the nft script (golden, and loaded for real in a user
  namespace where allowed), `nft -j` parsing, `/proc/net/tcp` parsing,
  the TLS configuration against the test-only PKI in `tests/certs/`,
  the client verifier refusing another CA, and a TLS round trip with
  and without a client certificate.

## 0.4.0

- One process-wide lock for every LVM/configfs mutation; per-volume
  metadata as LV tags (`abe_port`, `abe_name`, `abe_base`,
  `abe_sealed`).
- Lowest free nvmet port in `ABE_PORT_MIN-ABE_PORT_MAX`; 503 when the
  range is full.
- Every volume re-exported at startup and on `GET /reexport`, with
  retries while the underlay address is missing.
- fio inside partition 1, then trim; `perf.trimmed`.
- `?name=` idempotent create; base volumes, `/seal`, `/clone` from a
  sealed base; `/version`.
- Packaged as `abe-block-exporter` (Conflicts with Debian's `abe`).
