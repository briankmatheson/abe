# ABE Security Audit

Revised for 0.5.0, with claims and handovers (Unreleased, 0.10) added
below. The original audit (0.1) is kept at the bottom with each
finding's status; the first sections are what matters now.

## Controls in 0.5.0

### Mutual TLS on the API

The API is served only over TLS with a required client certificate
(`rustls`, `WebPkiClientVerifier`, no unauthenticated clients). A client
whose certificate does not chain to `ABE_TLS_CA` never reaches a
handler: the handshake is refused. Holding such a certificate is the
whole authorisation model: any authenticated client may create, attach,
clone, seal and delete any volume. There is no per-volume ownership and
`DELETE /id/<id>` does not check the caller against the volume's
`abe_client` tag; the certificate is the authority for destroy.

`ABE_TLS=off` is plain HTTP with nothing in front of it, for the
unprivileged test harness. abe logs a warning at every start with it.

### The nvmet port fence

NVMe/TCP in the kernel offers no x.509 authentication (its TLS is
PSK-only) and `allowed_hosts` by hostnqn is unverifiable, so the control
on *who can read a volume's bytes* is an nftables table abe owns
(`inet abe`): a set of `(client ipv4, port)` pairs and an input chain
that resets every other TCP connection to the nvmet port range, IPv6
included. The client address is the TLS peer of the request that
exported the volume (`/configure`, `GET /id`, `/clone`), never a request
parameter, so opening a port to an address requires a certificate *and*
connecting from that address. The table goes up before any export does
(startup fails otherwise), is rebuilt atomically on every re-export
pass, and a port is closed before its export is torn down.

What the fence does **not** do:

- It trusts the source address. On an untrusted L2 (a flat LAN with
  hosts that can spoof or ARP-poison) a source address is not an
  identity. It is sound behind a WireGuard underlay, where the
  address is bound to a peer key, or on any link where every host is
  trusted not to spoof. Do not expose the nvmet range on a flat LAN
  and rely on the fence alone.
- It does not encrypt or authenticate the NVMe/TCP stream itself.
  Confidentiality and integrity of the data path come from the
  underlay (WireGuard) or nothing.
- It is IPv4 only. IPv6 clients of the API are refused (400) and IPv6
  to the port range is rejected.
- Volumes exported by an older abe have no recorded client. On the
  first pass, exactly one established connection to the port is
  adopted; otherwise the port stays closed until the next `GET /id`.
  The adoption trusts whoever was connected at that moment.
- *(0.5 to 0.9; fixed in 0.10, see below)* Only new connection attempts
  (bare SYNs) were judged, so a session established while its address
  was allowed kept running after the port moved to another client, and
  `GET /id` from the new client did not cut the old one.
- The fence is keyed on exported ports, not the configured range, so a
  port left over from an earlier range stays fenced after the change.
- Other base chains on `input` still run (`accept` only ends abe's
  chain); abe never widens another table's policy.

## Claims and handovers (0.10)

xdebbie issue #64: a second box started duplicates of the first box's
VMs, one of them with an abe disk. With 0.9 both boxes could write that
disk: the fence moved to whoever called `GET /id` last, and the old
box's established NVMe/TCP session was never cut.

### What the fence now guarantees

- **One holder per volume.** `POST /claim/<id>` is a compare-and-set on
  an epoch kept in the volume's LVM tags (durable across restarts and
  reboots) and run under the process-wide lock. Of two claimers that saw
  the same epoch exactly one wins; the other gets 409 and the current
  claim. An unclaimed move (`GET /id` from another address) also bumps
  the epoch, so it cannot slip between another claimer's read and its
  claim. `ABE_FENCE_REQUIRE_CLAIM=1` refuses unclaimed moves.
- **One address per port.** The `allowed` set's type
  (`ipv4_addr . inet_service`) would hold two clients for one port, and
  0.9's parser kept only one per port, so a second element would have
  survived a close. Every change is now one nft transaction that deletes
  every element for the port and adds at most one, then reads the set
  back; anything else closes the port and fails the request.
- **The old holder is cut before the new one is admitted**, and the
  claim answers only after: claim recorded, port closed (one
  transaction), nvmet controllers torn down by removing the port's
  subsystem link, abe waits until no queue socket on the port has an
  owner, the namespace is disabled and enabled again, `allowed_hosts`
  set, link restored, then the new address admitted (one transaction).
  Kernel sources (mainline `drivers/nvme/target/`, read 2026-11-28, no
  tag pinned): removing the link calls `nvmet_port_del_ctrls`, which
  calls `delete_ctrl` for every controller of the subsystem on that port;
  `nvmet_tcp_delete_ctrl` shuts each queue socket down; the queue's
  release work runs `nvmet_sq_destroy` (kill the queue's percpu ref,
  wait for every request on it) *before* `fput` of the socket's file. So
  "no owned socket left" means "every request from those queues has
  completed". `nvmet_ns_disable` then waits for every request still
  holding the namespace. No write from the old holder can complete after
  the claim returns.
- **Established connections are reset on the data path too.** The chain
  resets every packet of a connection *to* an exported port
  (`ct direction original`) from an address not admitted, so the old
  holder's next packet after step 2 is answered with a reset, before
  nvmet's teardown. A local initiator's SYN-ACK is `ct direction reply`
  and passes. Tested with real sockets in a network namespace
  (`fence_handover_resets_the_old_connection_in_a_namespace`).
- **A crash in the middle comes back safe.** The claim is recorded
  first, so a restarted abe fences to the new holder, and every re-export
  pass cuts anyone still connected to a port who is not its client.
- **One host NQN.** `attr_allow_any_host` is always 0 and `allowed_hosts`
  holds the one host the claim names, or the one abe picked for the
  client's address; after a release it is empty.

### What it does not guarantee

- **Two holders that both believe they hold the claim.** The claim is
  exclusive at abe, not in the cluster: the loser must stop its VM when
  it gets a 409 (or loses its disk). abe cannot stop a VM; it only makes
  sure a cut-off VM's writes go nowhere.
- **Writes the old holder had already completed.** Everything acked
  before the cut is on the disk; a VM that keeps running on the old box
  sees its disk fail and may have written a partial state the new holder
  then sees. That is a crash-consistent image, the same as a power cut.
- **Who the holder is.** The claim's `holder` and `vm` are names the
  caller gives; any client certificate may claim any volume. The
  compare-and-set stops races and stale leaders, not a malicious client.
- **Source addresses** are still trusted as before (see above), and a
  host NQN is not a secret.
- **Packets conntrack does not see** (a `notrack` rule elsewhere) are
  not reset by the data-path rule; nvmet's teardown still cuts them.
- **A cut that does not finish.** If the old sockets are not gone after
  `ABE_FENCE_CUT_SECS`, the claim answers 503 and the port stays closed
  to everyone: safe, but nobody has the disk until a retry succeeds.
- **The cut blips everyone on the port**, including a new holder that
  was already connected; initiators reconnect (xdebbie uses
  `--ctrl-loss-tmo -1`).
- **Unclaimed moves** stay allowed by default for old xdebbied
  versions; until `ABE_FENCE_REQUIRE_CLAIM=1` is set, the last caller of
  `GET /id` still wins (but the loser is now cut).
- The nvmet steps were verified against kernel source and the manual
  test `tests/fence-handover.sh`; CI has no nvmet and runs only the unit
  and namespace tests.

### Input validation

Volume ids are 32 hex characters (`is_volume_id`) and anything else in a
path is answered 404 without touching LVM or configfs: every route with
an `<id>` (`/id`, `/clone`, `/seal`, `/grow`, `/qos`, `/claim`,
`/claim/<id>/release`) takes it through one extractor (`VolumeId`)
before the handler runs. *(Fixed after 0.15.0: until then the handlers
looked the path up as an LV name, so a client certificate could export,
grow, claim, seal or delete any LV in the VG, such as a `wipe-<id>` LV
or another program's LV.)* `name` and
`base` values are restricted to `[A-Za-z0-9._+:-]{1,128}` before they
become LVM tags. Sizes go through `lvcreate` as `-L`/`-V` arguments,
never a shell.

### Process

Every LVM/configfs mutation runs under one process-wide lock, which
removes the port-allocation race of early versions. External tools are
run with `Command` argument vectors; no shell is involved. The
`.unwrap()`s left are on startup configuration (bad listen address, no
TLS material, no nft) and exit with a distinct code.

### Remaining

- One certificate class: there is no distinction between an operator
  and a node, nor per-volume ownership. A compromised node certificate
  can delete every volume on the ABE it can reach.
- No request logging of the client certificate's subject (only the
  peer address is logged).
- No rate limiting; `/configure` runs fio for several seconds per
  volume, so an authenticated client can keep the box busy.
- The systemd unit runs as root (configfs, LVM and nft need it).

## Original findings (0.1) and status

1. **No authentication** — *fixed in 0.5.0* by mutual TLS (above).
2. **Command injection via id** — *fixed*: ids are validated as 32 hex
   characters; tag values are whitelisted; no shell.
3. **Arbitrary firewall rules (`ufw allow`)** — *fixed*: abe no longer
   calls ufw. It owns exactly one nftables table of its own and nothing
   else.
4. **Hardcoded volume group** — *fixed*: `ABE_VG`, `ABE_THIN_POOL`.
5. **No input validation** — *fixed* for ids, names, sizes and the port
   range; capacity is reported by `/utilization` and refused by LVM.
6. **Excessive `.unwrap()`** — *mostly fixed*; the rest are at startup.
7. **Port allocation race** — *fixed* by the `OPS` lock.
8. **Listening on 0.0.0.0** — *fixed* for the API: `ABE_LISTEN`
   defaults to `10.222.222.0:2` on the loopback, and lists only the
   addresses it is given. `ABE_TRADDR` still defaults to `0.0.0.0`; with
   mTLS and the fence a wide bind exposes only the handshake.
9. **No TLS** — *fixed in 0.5.0*.
10. **No volume lifecycle** — *fixed*: `/volumes`, `DELETE /id`,
    `/utilization`.
11. **No metrics / health** — *partly*: `/version` and `/utilization`
    serve as health; no Prometheus endpoint.
