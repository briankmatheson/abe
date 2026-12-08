# Reference

Every setting, endpoint, tag, exit code and path in abe 0.11.0 plus the
changes the changelog lists under Unreleased, checked against
`src/main.rs` and `src/qos.rs` on 2026-12-01.

The other pages explain how these fit together:
[getting started](getting-started.md), [network](network.md),
[storage](storage.md), [compute](compute.md). Words are defined in the
[glossary](glossary.md).

## Environment variables

abe reads its settings from the environment only. The package's systemd
unit loads them from `/etc/default/abe`; every line there is commented
out, so a fresh install runs on the defaults below. An empty value counts
as unset for the variables marked *empty = default*.

### Storage

| Variable | Default | Meaning |
|---|---|---|
| `ABE_VG` | `abe` | Volume group the volumes are made in. |
| `ABE_THIN_POOL` | unset (*empty = default*) | Thin pool inside `ABE_VG`. Set it and volumes are thin LVs; bases and clones need it. |
| `ABE_VOL_SIZE` | `10G` | Size of a volume made without `size` or `bytes`. Passed to `lvcreate -L` as written. |

### Network and TLS

| Variable | Default | Meaning |
|---|---|---|
| `ABE_LISTEN` | `10.222.222.0:2` | API addresses, `IP:PORT[,IP:PORT...]`, each bound. abe adds `10.222.222.0/32` to `lo` when the list names it and it is missing (*empty = default*). A value that does not parse exits 2. |
| `ABE_TLS` | `on` | Any value but `off` means mutual TLS. `off` serves plain HTTP with no authentication, and abe warns about it at every start. |
| `ABE_TLS_CERT` | `/etc/abe/cert.pem` | Server certificate, PEM, leaf first (*empty = default*). |
| `ABE_TLS_KEY` | `/etc/abe/key.pem` | Its private key: PKCS#8, RSA or EC PEM (*empty = default*). |
| `ABE_TLS_CA` | `/etc/abe/ca.pem` | CA bundle that client certificates must chain to (*empty = default*). |
| `ABE_LEADER` | `none` | Who may drive abe ([/leader](#leader)). `none`: abe works on its own, mutual TLS only. `log`: every request is checked against the leader's signature and what `require` would refuse is logged (WARN), but answered. `require`: only the current leader's signed requests are answered. Any other value exits 2. |
| `ABE_LEADER_CA` | `ABE_TLS_CA` | What the leader's certificate must chain to (*empty = default*). Unreadable: exits 3. |
| `ABE_LEADER_FILE` | `/var/lib/abe/leader.json` | The leader abe follows, kept across restarts. A file that does not parse exits 3 (move it aside to forget the leader). |
| `ABE_TRADDR` | `0.0.0.0` | IPv4 address nvmet listens on for every export. |
| `ABE_ADVERTISE` | `ABE_TRADDR` | Address put in replies as `traddr` and in the `nvme connect` line (*empty = default*). |
| `ABE_PORT_MIN` | `23000` | Lowest nvmet TCP port. |
| `ABE_PORT_MAX` | `23999` | Highest. abe exits 2 unless `1 <= min <= max <= 65535`. |
| `ABE_NFT` | `nft` on `PATH`, else `/usr/sbin/nft` | The nft binary for the port fence (*empty = default*). |
| `ABE_FENCE_REQUIRE_CLAIM` | `0` | `1` (or `on`, `true`, `yes`): a port moves to another address only through `POST /claim`; `GET /id` and retries from another address are a 409. |
| `ABE_KNOCK_SECS` | `60` | How often the fence's `knocks` counters are read; `0` turns knock reports off. |
| `ABE_KNOCK_MIN` | `3` | Connection attempts between two reads that make an address a knocker: one ERROR line names it. |
| `ABE_KNOCK_QUIET_SECS` | `600` | The same address and port are reported at most this often. |
| `ABE_FENCE_CUT_SECS` | `10` | How long a handover waits for the old holder's nvmet connections to go before it answers 503 with the port closed. |
| `ABE_REEXPORT_WAIT` | `90` | Seconds startup keeps retrying the re-export pass while the listen address is missing (`EADDRNOTAVAIL`). |

### New-volume fio check

| Variable | Default | Meaning |
|---|---|---|
| `ABE_FIO_SECONDS` | `5` | Measured seconds of fio on each new volume. `0` turns the check off. |
| `ABE_FIO_RAMP` | `3` | Unmeasured warm-up seconds before that. |
| `ABE_FIO_BS` | `4k` | Block size (*empty = default*). |
| `ABE_FIO_IODEPTH` | `1` | Writes in flight. `0` or junk means 1. |

### QoS arbiter (IOPS and bytes/s)

Byte rates take `5M` or `5MB` (10^6), `5MiB` (2^20), `G`/`GiB` and `k`/`KiB`
alike, or plain bytes. `0`, `off`, `max` or `none` mean no limit.

| Variable | Default | Meaning |
|---|---|---|
| `ABE_IOPS_CAPACITY` | unset | The drive's IOPS. Unset: use the record, else measure. |
| `ABE_BPS_CAPACITY` | unset | The drive's bytes/s, a byte rate. Unset: use the record, else measure. |
| `ABE_QOS_RECORD` | `/var/lib/abe/drive.json` | Where the measured capacities are kept. Delete it to measure again. |
| `ABE_QOS_MEASURE` | measure | `0` never measures; a dimension with no capacity is not shared out. |
| `ABE_QOS_FIO_SECONDS` | `10` | Length of each of the two measurements (after 2 s of warm-up). |
| `ABE_QOS_QUIET_PCT` | `2` | Measure only while I/O pressure (PSI `some avg60`) is under this. |
| `ABE_QOS_RETRY_SECS` | `600` | How long to wait before trying to measure again. |
| `ABE_QOS_GUARANTEE_IOPS` | `250` | The most IOPS one active export is guaranteed; lowered when many share the drive. |
| `ABE_QOS_GUARANTEE_BPS` | `5M` | The same in bytes/s. |
| `ABE_QOS_MAX_BPS` | unset (no cap) | A fixed bytes/s cap per export, below the 80%. It applies even while the drive's bytes/s is not known. |
| `ABE_QOS_GUARANTEE_PCT` | `33` | Share of the drive the guarantees may add up to (capped at 100). |
| `ABE_QOS_CEILING_PCT` | `80` | Most of the drive one export, and all of them together, may use, in IOPS and in bytes/s (capped at 100). |
| `ABE_QOS_INTERVAL_SECS` | `5` | How often the arbiter samples and recomputes. |

### LVM watchdog and tests

| Variable | Default | Meaning |
|---|---|---|
| `ABE_LVM_ALARM` | `10` | Seconds an NVMe-oF controller on this host may stay `connecting` while an LVM command runs before abe deletes it. Capped 5 s under the kernel's NVMe `io_timeout`, never under 1 s. `0` turns the watchdog and its logging off. |
| `ABE_NVMET_PATH` | `/sys/kernel/config/nvmet` | nvmet configfs root. Tests only. |
| `ABE_NVME_CLASS_PATH` | `/sys/class/nvme` | Where controllers are listed. Tests only. |
| `RUST_LOG` | `info` (set by the unit) | Log level (env_logger). |

## API

All routes, as `main()` mounts them. With `ABE_TLS` on, a client without a
certificate that chains to `ABE_TLS_CA` never reaches a handler: the TLS
handshake fails. Every reply is JSON. Errors are
`{"error": "<what went wrong>"}` with the status below; any failing
LVM, nvmet or nft step is a 500 whose message names the step (for
example `lvcreate failed: ...`).

Every `<id>` in a path is a volume id: 32 hex characters, as `/configure`
and `/clone` return them (a base's id too; its image name is only a tag).
Anything else, such as another LV in the VG or a `wipe-<id>`, is a 404
`no volume "<id>": a volume id is 32 hex characters`, answered before
abe looks at LVM or nvmet.

Requests that export something (`/configure`, `GET /id`, `/clone`) open
the port to the request's source address. A source that is IPv6 (and not
v4-mapped) is a 400: `fence needs an IPv4 client address`.

| Method | Path | Does |
|---|---|---|
| GET | [`/configure`](#configure) | Create a volume (or base) and export it |
| GET | [`/id/<id>`](#id) | Export an existing volume to the caller |
| DELETE | [`/id/<id>`](#id) | Unexport and remove a volume |
| GET | [`/clone/<id>`](#clone) | Make a thin snapshot of a volume and export it |
| GET | [`/seal/<id>`](#seal) | Freeze a base: unexport it for good |
| GET | [`/grow/<id>`](#grow) | Grow a volume |
| GET | [`/volumes`](#volumes) | List every volume |
| GET | [`/utilization`](#utilization) | Pool or VG usage |
| GET | [`/reexport`](#reexport) | Run the re-export pass now |
| GET | [`/qos`](#qos), `/qos/<id>` | IOPS and bytes/s ceilings |
| GET, POST | [`/claim/<id>`](#claim) | Read or take a volume's claim |
| POST | [`/claim/<id>/release`](#claim) | Give a volume's claim back |
| GET, POST | [`/leader`](#leader) | The leader abe follows; a leader registers |
| GET | [`/version`](#version) | Version and features |

### The export reply

`/configure`, `GET /id` and `DELETE /id` answer with this object; `/clone`
adds to it.

| Field | Meaning |
|---|---|
| `message` | A ready-to-run line: `sudo nvme connect -a <traddr> -t tcp -s <port> -n <id>`, with `--hostnqn` and `--hostid` when abe derived them from your address. For a sealed base: `<id> is a sealed base; clone it`. For a delete: `deleted <id>`. |
| `id` | Volume id: 32 hex characters. |
| `port` | nvmet TCP port (trsvcid), as a string. Empty for a sealed base. |
| `traddr` | `ABE_ADVERTISE`. |
| `nqn` | Same as `id`. |
| `hostnqn` | The only host NQN nvmet admits. |
| `bytes` | LV size in bytes. Absent on a delete. |
| `perf` | New volumes from `/configure` only: `bs`, `iodepth`, `seconds`, `write_mib_s`, `write_iops`, `write_lat_us`, `trimmed`. `null` when the check was skipped or off. |
| `existing` | `true` when `name` or `base` matched a volume that already existed. |
| `base`, `sealed` | Base volumes only. |
| `client` | The IPv4 address the port is open to: the caller. |

### /configure

`GET /configure` creates a volume and exports it.

| Parameter | Meaning |
|---|---|
| `bytes=N` | Size in bytes, rounded up to a whole MiB, at least 4 MiB. Wins over `size`. |
| `size=S` | Size for `lvcreate -L` as written (`5G`, `512M`). abe parses k/m/g/t/p only to compare with an existing named volume. |
| `raw=true` | No partition table, no fio. |
| `name=X` | Idempotency key, tag `abe_name=X`. |
| `base=IMAGE` | Make or return the base for `IMAGE`, tag `abe_base=IMAGE`. Implies raw. |

Without `bytes` or `size` the size is `ABE_VOL_SIZE`.

| Status | When |
|---|---|
| 200 | Made, or matched by `name`/`base`. |
| 400 | `name` or `base` not `[A-Za-z0-9._+:-]{1,128}`; IPv6 caller. |
| 409 | `name` or `base` matched a volume smaller than asked for; `name` matched a sealed base. |
| 500 | A step failed (`lvcreate`, `parted`, export, fence, tags), or fio damaged the partition table (the volume is removed). Nothing is left behind. |
| 503 | `no free nvmet port in 23000-23999 (N exported)`. |

### /id

`GET /id/<id>` exports the volume if it is not exported, opens its port to
the caller (closing it to anyone else), records `abe_port` and
`abe_client`, and returns the export reply. Idempotent.

- 404 `no volume <id>`.
- 409 `<id> is a sealed base; clone it`.
- 503 when no port is free.

`DELETE /id/<id>` closes the port in the fence, removes the nvmet
export, removes any partition mapping holding the LV (`dmsetup remove`),
renames the LV `wipe-<id>` and answers. In the background abe then
discards it (thin) or zeroes it in full (thick), one wipe at a time, and
runs `lvremove` ([storage](storage.md#delete-a-volume)). Works on a base;
its clones keep their data. Reply: the export reply with `message:
"deleted <id>"` and the port it had.

- 404 only when there is neither an export nor an LV.
- 200 `deleted <id> (still wiping)` for a repeat while the wipe runs.

`GET /id` from an address other than the volume's client is an implicit
[claim](#claim): the epoch goes up, the holder is cleared, and the old
client is cut off before the caller is admitted. With
`ABE_FENCE_REQUIRE_CLAIM=1` it is a 409 that says to claim instead.

### /claim

`GET /claim/<id>`: the claim as it stands.

```json
{"epoch": 2, "holder": "box-a", "vm": "VM_UUID",
 "since": "2026-11-28T10:00:00Z", "client": "10.22.5.1", "hostnqn": null}
```

A volume never claimed is `{"epoch": 0, "holder": null, ...}`; after an
implicit claim `holder` is null and `client` is the address.

`POST /claim/<id>` with a JSON body (`Content-Type: application/json`;
without it axum answers 415, and a body that does not parse is a 400 or
422 with a plain-text reason):

| Field | Required | Meaning |
|---|---|---|
| `holder` | yes | The claimer's name (a box), `[A-Za-z0-9._+:-]{1,128}`. |
| `expect_epoch` | yes | The epoch the claimer last saw. |
| `vm` | no | What it is for, same characters. |
| `hostnqn` | no | The only NVMe host NQN nvmet will admit (`nqn.…`, `[A-Za-z0-9._:-]`, at most 223 bytes). Without it abe picks one from the caller's address ([Network](network.md)). |

The client address is the request's source, as for every export.

- **200**: `expect_epoch` was the epoch. The reply is the export reply
  plus the claim: `epoch` (`expect_epoch + 1`), `holder`, `vm`, `since`,
  `hostnqn`, and `client` (the caller). The volume is exported if it was
  not. The old holder's connections are gone and its in-flight I/O is
  done before this is sent; see
  [Network](network.md#claims-one-holder-at-a-time).
- **409**: someone else's epoch. `{"error": "...", "epoch", "holder",
  "vm", "since", "client", "hostnqn"}`: the claim as it stands. If
  `holder` (and `vm`) are yours, an earlier claim of yours landed and its
  reply was lost.
- **503**: the claim is recorded but the old connections did not go in
  time (`ABE_FENCE_CUT_SECS`), or another step after the record failed.
  The port is closed to everyone. Retry with the epoch in the message.
- 400 for a bad field or an IPv6 caller, 404 for no such volume, 409 for
  a sealed base.

`POST /claim/<id>/release` with `{"holder": NAME, "expect_epoch": EPOCH}`
(abe >= 0.13.0, feature `release`): the holder gives the volume back after
it has disconnected (a detach, a VM that moved or was deleted). Only the
holder named in the claim, at the current epoch, may: anyone else, or a
stale epoch, is a **409** with the claim as it stands. On **200** the
reply is the claim as it now stands: the epoch one higher, no holder, VM,
client or host NQN. The port is closed and anything still connected is
cut (as in a handover), and nobody is admitted until the next
`POST /claim/<id>`, which any box may then make without a takeover. A
**503** means the release is recorded but the cut did not finish; the port
admits nobody.

### /clone

`GET /clone/<id>` makes a thin snapshot of `<id>`, clears its
activation-skip flag, activates it, optionally grows it, drops any
`abe_*` tags it inherited and exports it. No fio.

| Parameter | Meaning |
|---|---|
| `bytes=N` | Size of the clone. Default the origin's; may not be smaller. |
| `name=X` | Idempotency key, as for `/configure`. A retry returns the existing clone even if its origin is gone. |

Reply: the export reply plus `bytes`, `origin`, `layers` and, past 10
layers, `warning`.

| Status | When |
|---|---|
| 400 | Bad `name`; the origin is not a thin LV in `ABE_VG/ABE_THIN_POOL`; `bytes` smaller than the origin. |
| 404 | No such origin, or `<id>` is not a volume id. |
| 409 | The origin is a base that is not sealed yet; `name` matched a smaller volume. |
| 503 | No free port. |

### /seal

`GET /seal/<id>` unexports a base, drops its `abe_port` and `abe_client`
tags and adds `abe_sealed`. Idempotent. Reply
`{"id", "base", "sealed": true, "bytes"}`.

- 400 `<id> is not a base volume`. 404 when there is no such volume.

### /grow

`GET /grow/<id>?bytes=N` grows the LV to N bytes (rounded up to a MiB,
`lvextend`), then writes `1` to `revalidate_size` of every nvmet namespace
exporting it, so a connected initiator sees the new size without
reconnecting. Never shrinks: a smaller N does nothing. The filesystem is
left alone. Reply `{"id", "from", "bytes", "revalidated"}`.

- 404 when there is no such volume.
- 409 when the kernel's nvmet has no `revalidate_size`. The LV has grown;
  the initiator sees it after a reconnect.

### /volumes

`GET /volumes` lists every LV in the VG whose name is a volume id.

| Field | Meaning |
|---|---|
| `id`, `nqn` | Volume id. |
| `bytes` | Size. |
| `port` | trsvcid while exported, else `null`. |
| `traddr` | `ABE_ADVERTISE`. |
| `used_bytes` | Allocated bytes: `bytes × data_percent` for thin, `bytes` for thick, `null` for an inactive thin LV. |
| `data_percent` | Thin only. |
| `origin` | The volume it was cloned from, while that still exists. |
| `layers` | Snapshot layers beneath it: 0 plain, 1 clone, 2 clone of a clone. |
| `warning` | Set past 10 layers. |
| `base`, `sealed`, `name` | From the tags. |
| `client` | Who the fence lets in right now; the `abe_client` tag when nft cannot be asked. |
| `epoch`, `holder` | The [claim](#claim): epoch (0 if never claimed) and holder (`null` if none). |

### /utilization

`GET /utilization` reports the thin pool (or, without one, the VG):
`vg`, `thin_pool`, `bytes`, `used_bytes`, `free_bytes`, `data_percent`,
`metadata_percent`, `metadata_bytes`, `provisioned_bytes` (the sizes
promised to thin volumes; may pass `bytes`), `vg_bytes`, `vg_free_bytes`,
`volumes`, `max_layers`, `warnings` and `reexport` (the last
[re-export summary](#reexport)). A 500 when the thin pool is missing or
inactive.

`warnings` lists every LV past 10 layers, and
`N volume(s) exported with no client; closed until attached again` when
the last pass left ports shut.

### /reexport

`GET /reexport` rebuilds the fence from the live exports and exports
everything that is not exported. Reply:

| Field | Meaning |
|---|---|
| `exported` | Exported in this pass. |
| `already` | Were exported already. |
| `failed` | Ids that could not be exported. |
| `moved` | Exported on a port other than their `abe_port` tag. |
| `closed` | Ids exported with no known client; their ports stay shut. |
| `at` | RFC 3339 time of the pass. |

### /qos

`GET /qos`: `enabled` (false until the arbiter's first pass, a few
seconds after startup; it does not wait for the drive's capacity),
`capacity_iops`, `capacity_bps` (`null` while not known),
`capacity_source` (`ABE_IOPS_CAPACITY, ABE_BPS_CAPACITY` or
`measured <time>`), `total_ceiling_iops`, `total_ceiling_bps`,
`contended`, and `volumes`, a map from id to the fields below plus
`active`.

`GET /qos/<id>`: `{"id", "enabled", "contended", "ceiling_iops",
"read_ceiling_iops", "write_ceiling_iops", "guarantee_iops",
"demand_iops", "ceiling_bps", "read_ceiling_bps", "write_ceiling_bps",
"guarantee_bps", "demand_bps"}`. All but the first three are `null`
while the arbiter has not seen the volume. A ceiling or guarantee is
`null` (unlimited) while that dimension is not shaped: its capacity is
not known, and for bytes/s no `ABE_QOS_MAX_BPS` is set. The `read_` and
`write_` ceilings split the ceiling for cgroup `io.max`
([storage](storage.md#sharing-the-drive-ceilings)). Never a 404 for a
volume id, even one abe does not have.

abe never throttles anything itself. The initiator applies the ceiling.

### /leader

With `ABE_LEADER=log` or `require` (abe >= 0.14, feature `leader`), abe
follows one leader: the box that runs the cluster driving it (xdebbie's
leader). With `ABE_LEADER=none` both methods answer 404.

`POST /leader` with `{"term": {"number": N, "id": UUID}, "cert": PEM}`:
the leader names itself, signed (below) with the key of the certificate it
sends, which must chain to `ABE_LEADER_CA`. A term is ordered by `number`;
`id` is the UUID the winning box made for that election. abe accepts a
higher number than it follows, and the same term again from the same
certificate (200, the record); anything else is a **409** naming the term
abe follows. A bad signature or certificate is a **401**. The record is
kept in `ABE_LEADER_FILE` and only ever moves forward.

Every other request, `GET /leader` included, must be signed by the leader
abe follows, in its term:

| Header | Value |
|---|---|
| `X-Abe-Term` | `NUMBER/UUID` |
| `X-Abe-Time` | Unix seconds; more than 60 s from abe's clock is refused. |
| `X-Abe-Signature` | Base64 of an ECDSA P-256 / SHA-256 signature (DER) over the lines `ABE1`, the method, the path with its query, the body's SHA-256 in hex, `X-Abe-Time` and `X-Abe-Term`, joined by `\n`. |

With `require`, an unsigned request or a bad signature is a **401**, an
old term a **409** naming the current one (`{"error", "term"}`), and
before any leader has registered every request is a **503**. With `log`
the same checks run and each failure is a WARN line, but the request is
answered. `GET /leader` answers `{"mode", "leader": {"term", "cert",
"fingerprint", "since"}}`.

### /version

`GET /version`: `{"version": "0.14.0", "features": [...], "tls": true,
"leader": "none"}`.

| Feature | Since | Meaning |
|---|---|---|
| `reexport` | 0.4.0 | Volumes come back after a restart. |
| `ports` | 0.4.0 | Lowest free port, `abe_port` tag. |
| `name` | 0.4.0 | `?name=` idempotency. |
| `trim` | 0.4.0 | The fio region is trimmed afterwards. |
| `tls` | 0.5.0 | The build speaks mutual TLS (`"tls"` says whether it is on). |
| `fence` | 0.5.0 | Ports are fenced to the caller. |
| `grow` | 0.7.2 | `/grow`. |
| `claim` | 0.10.0 | `/claim`, and handovers that cut the old holder. |
| `release` | 0.13.0 | `POST /claim/<id>/release`. |
| `leader` | 0.14.0 | `ABE_LEADER`, `/leader`, signed requests; `"leader"` says which mode is on. |
| `base`, `clone` | 0.4.0 | Only with `ABE_THIN_POOL` set. |

There is no feature flag for `/qos`; it exists from 0.7.0.

## LVM tags

Per-volume state lives in LVM tags on the LV, so it is in the VG metadata
and survives reboots. abe keeps no state file for volumes.

| Tag | Set by | Meaning |
|---|---|---|
| `abe_port=<n>` | every export | trsvcid it is exported on; re-export reuses it. |
| `abe_client=<ipv4>` | every export to a caller, adoption | The address its port is open to. |
| `abe_name=<name>` | `?name=` | Idempotency key. |
| `abe_base=<image>` | `?base=` | It is the base for `<image>`. |
| `abe_sealed` | `/seal` | A filled base: never exported, clone-only. |
| `abe_epoch=<n>` | claims, implicit claims | The claim epoch; absent is 0. |
| `abe_holder=<name>` | claims | Who holds it; cleared by an implicit claim. |
| `abe_vm=<vm>` | claims | What it was claimed for. |
| `abe_since=<rfc3339>` | claims, implicit claims | When. |
| `abe_hostnqn=<nqn>` | exports and claims | The only host NQN nvmet admits; re-applied at every re-export. |

`lvs -o lv_name,lv_tags abe` shows them.

## The nft table

abe owns one nftables table and replaces it whole (`destroy table`, then
the table, in one `nft -f` transaction, which needs nft 1.0.7 or later):

```
table inet abe {
    set ports {
        type inet_service
        comment "nvmet ports exported by abe"
    }
    set allowed {
        type ipv4_addr . inet_service
        comment "client ip . nvmet port opened by abe"
    }
    set knocks {
        type ipv4_addr . inet_service
        size 4096
        flags dynamic,timeout
        timeout 10m
        counter
        comment "who tried a port fenced to someone else (abe logs them)"
    }
    chain input {
        type filter hook input priority filter - 10; policy accept;
        ip saddr . tcp dport @allowed  accept
        meta nfproto ipv4  tcp dport @ports  tcp flags & (syn | ack) == syn  update @knocks { ip saddr . tcp dport }
        tcp dport @ports  ct direction original  reject with tcp reset
        tcp dport @ports  tcp flags & (syn | ack) == syn  reject with tcp reset
        meta nfproto ipv6  tcp dport @ports  tcp flags & (syn | ack) == syn  reject with tcp reset
    }
}
```

[Network](network.md#the-port-fence) explains it.

## Exit codes

| Code | Why | What changed on the host |
|---|---|---|
| 2 | `ABE_PORT_MIN`/`ABE_PORT_MAX` invalid, or `ABE_LISTEN` does not parse. | Nothing. |
| 3 | The TLS certificate, key or CA cannot be loaded. The log names the file. | Nothing. |
| 1 | nvmet could not be set up. | Possibly `modprobe nvmet`. |
| 4 | nft could not install `table inet abe`. | Ports reserved. |
| 5 | The API could not be served (address in use, address not on this box, `10.222.222.0` could not be added to `lo`). | Fence up, volumes re-exported. |
| 101 | A Rust panic, for example mounting configfs failed. | Varies. |

They are listed in the order startup checks them. systemd restarts abe 5 s
after any exit (`Restart=always`, `RestartSec=5`).

## Files and paths

| Path | What |
|---|---|
| `/usr/bin/abe` | The daemon. |
| `/usr/lib/systemd/system/abe.service` | The unit: `EnvironmentFile=-/etc/default/abe`, `RUST_LOG=info`, `LimitNOFILE=65536`, after `network-online.target`, `lvm2-monitor.service` and `nftables.service`. |
| `/etc/default/abe` | Settings (a conffile: upgrades keep your copy). |
| `/etc/abe/cert.pem`, `key.pem`, `ca.pem` | TLS defaults. |
| `/etc/modules-load.d/abe.conf` | Written by postinst: `nvmet`, `nvmet-tcp`. |
| `/var/lib/abe/drive.json` | Measured drive IOPS and bytes/s (`StateDirectory=abe`). |
| `/usr/share/doc/abe/` | `README.md`, `CHANGELOG.md`, `SECURITY_AUDIT.md`. |
| `/dev/<vg>/<id>` | A volume's LV. |
| `/sys/kernel/config/nvmet/subsystems/<id>` | Its nvmet subsystem; namespace 1 is the LV. |
| `/sys/kernel/config/nvmet/ports/<port>` | Its port: `addr_traddr`, `addr_trsvcid`, `addr_trtype=tcp`, `addr_adrfam=ipv4`. |
| `/proc/sys/net/ipv4/ip_local_reserved_ports` | abe appends its port range at startup. |
| `/proc/net/tcp` | Read for adoption. |
| `/proc/pressure/io` | Read before measuring the drive. |
| `/sys/module/nvme_core/parameters/io_timeout` | Caps the watchdog (30 s assumed if unreadable). |

The package is `abe-block-exporter`. It depends on `lvm2`, `parted`,
`fio` and `nftables`, and conflicts with Debian's unrelated game `abe`.

## Limits

Every limit and default, with what happens when you reach it. A limit
that comes from elsewhere is marked *inherited*.

### Exports and ports

| Limit | Value | When reached |
|---|---|---|
| nvmet ports | 23000-23999: 1000 exports per box | `/configure`, `/clone`, `GET /id`: 503. At startup the volume stays unexported and is retried. |
| Port choice | Lowest free; after a restart the `abe_port` port if free | — |
| Subsystems, namespaces | One subsystem with namespace 1 per export | — |
| Who may connect | One IPv4 address per port | Other packets to the port get a TCP reset, established or not. |
| Host NQN | One per export: the one a claim names, or the one abe picks for the address | A host NQN is not a secret; the fence is the real gate. |

### Volumes

| Limit | Value | When reached |
|---|---|---|
| Default size | `10G` (`ABE_VOL_SIZE`) | — |
| Smallest | 4 MiB for `bytes=`; `size=` is whatever lvcreate accepts | Rounded up. |
| Largest | No cap in abe; free VG space (thick) or the pool's limits (thin) decide (*inherited*: lvcreate, lvmthin(7)) | 500 with lvcreate's message. |
| Volume ids | 32 hex characters | Other LVs in the VG are ignored. |
| `name`, `base` | 1-128 of `[A-Za-z0-9._+:-]` | 400. |
| Same `name` again | The existing volume | 409 if it is smaller than asked. |
| Grow | Up only | Smaller: no-op. No `revalidate_size`: 409. |
| Snapshot layers | Warning past 10 | The clone is still made; deep chains read slower. |
| Volumes per VG | No cap in abe | LVM metadata area (*inherited*: `pvcreate --metadatasize`). |
| Thin pool metadata | The pool stops when it is full (*inherited*: lvmthin(7)) | abe does not refuse; watch `metadata_percent`. xdebbied stops placing at 85% data, 80% metadata. |

### fio on each new volume

| Limit | Value | When reached |
|---|---|---|
| Time | 3 s warm-up + 5 s measured | A create takes at least 8 s. |
| Region | At most 1 GiB: from 0 on a raw volume, from 1 MiB inside partition 1 otherwise, 1 MiB clear of the end | — |
| Smallest measured | 16 MiB region: raw volumes of 16 MiB, partitioned ones of 18 MiB | Smaller ones skip the check (`perf: null`). |
| Afterwards | `blkdiscard` (thin) or `blkdiscard --zeroout` (thick) on the region | `perf.trimmed: false` if that failed. |

### Delete

| Limit | Value | When reached |
|---|---|---|
| Wipe | Whole LV: `blkdiscard` (thin), `blkdiscard --zeroout` (thick), at `ionice -c 2 -n 7` | Thick: as long as writing the volume; the space is used until then. |
| Wipes at once | One | Others wait their turn. |
| Failed wipe | Thin: removed anyway. Thick: kept as `wipe-<id>` | Retried at the next start. |
| Thick snapshots | Not wiped | Removed without the wipe. |

### QoS arbiter

Each dimension, IOPS and bytes/s, is shared the same way.

| Limit | Value |
|---|---|
| Drive capacity C | `ABE_IOPS_CAPACITY` and `ABE_BPS_CAPACITY`, else measured once on a 4 GiB scratch LV `abe-qos-probe`: IOPS with 4k random writes, depth 32, 4 jobs; bytes/s with 1M sequential writes, depth 16; 10 s each after 2 s of warm-up |
| Quiet drive to measure | PSI `some avg60` under 2% |
| All exports together (T) | 80% of C |
| One export | 80% of C; bytes/s also at most `ABE_QOS_MAX_BPS` if set |
| Guarantee | `min(G, T / n / 2, C × 33% / n)`, G 250 IOPS or 5 MB/s, n the active exports |
| Read/write split | Each direction gets what it did × 1.25, the rest half and half, never under the guarantee |
| Shaping starts | Demand over 90% of T |
| Headroom for a busy export | Demand × 1.25 |
| Active | Any I/O in the last 12 samples (60 s at 5 s) |

### Timeouts and concurrency

| Limit | Value | When reached |
|---|---|---|
| Startup re-export wait | 90 s, retrying every 2 s | abe serves anyway and retries every 10 s in the background. |
| LVM watchdog | 10 s `connecting`, looked at every 1 s | The controller is deleted. |
| Watchdog cap | 5 s under `io_timeout` (30 s, *inherited*: `nvme_core`) | — |
| Restart | 5 s after any exit | — |
| Changes | One at a time (one process-wide lock) | Requests queue; fio and reads run outside it. |
| Blocking work | 512 threads (*inherited*: tokio) | Work queues. |
| Open files | 65,536 (`LimitNOFILE`) | — |

### Not in abe

- No disk encryption. abe exports plain LVs.
- No throttling in abe: the IOPS and bytes/s ceilings are applied by the
  initiator.
- No NVMe/TCP queue settings on the target. The initiator picks them
  (`nvme connect --nr-io-queues`; kernel default depth 128, *inherited*).
- No metrics endpoint. `/utilization`, `/volumes` and `/qos` are the
  readings; the journal has the rest.
