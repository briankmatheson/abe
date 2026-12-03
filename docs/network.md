# Network

abe listens in two places: the HTTPS API on `ABE_LISTEN` (port 2; by
default only on `10.222.222.0`, on the loopback), and nvmet
on `ABE_TRADDR`, one TCP port per export from 23000-23999. Each export's
port is open only to the address that asked for it.

## What you need

- abe installed and configured ([getting started](getting-started.md)).
- One IPv4 address on the box that initiators can reach. On an xdebbie
  box that is the underlay address, `10.22.<box>.1` on `wg-flock`.

## The API listener and TLS

abe serves its API on `ABE_LISTEN`: one `IP:PORT` or a comma-separated
list, each bound. The default is `10.222.222.0:2`. abe adds
`10.222.222.0/32` to `lo` itself (`ip addr add 10.222.222.0/32 dev lo`,
logged as `added 10.222.222.0/32 to lo for the API`) whenever the list
names that address and the box does not have it yet, so with
`ABE_LISTEN` unset the API serves only this box. abe never adds any other
address, and never removes one.

A box that serves other boxes lists its address on their network too,
private address only, and keeps the local one:

```
ABE_LISTEN=10.222.222.0:2,10.22.1.1:2
```

A value set in `/etc/default/abe` replaces the default; an empty value
means the default.

The API is HTTPS with mutual TLS. abe presents `ABE_TLS_CERT` and
`ABE_TLS_KEY`, and accepts a client only if its certificate chains to
`ABE_TLS_CA`. There is no other authentication, no users and no tokens. A
client without a good certificate fails the handshake and never reaches a
handler. So guard the CA: anyone it signs for can create and delete
every volume.

abe loads the three files before it touches anything on the host. A
missing or bad file exits 3 with the path in the log, and nothing has
changed. Change a certificate by replacing the file and restarting abe.
The certificate must name (as an IP subjectAltName) every address
clients connect to: `10.222.222.0` too, if clients on the box verify it
there.

`ABE_TLS=off` serves plain HTTP with no authentication. It is for the
unprivileged test harness and for experiments; abe logs
`ABE_TLS=off: the API is served over plain HTTP without authentication`
at every start. `/version` reports `"tls": false`.

At startup abe prints one `Listening on https://ADDRESS:2` line per
address in the list. For `0.0.0.0` that is every non-loopback IPv4
address on the box.

## nvmet: listen and advertise addresses

Every export gets an nvmet port with `addr_traddr` set to `ABE_TRADDR`
(default `0.0.0.0`, every interface), `addr_trtype` `tcp` and
`addr_adrfam` `ipv4`. Set `ABE_TRADDR` to the one address initiators use.

Replies tell initiators where to connect: `traddr` and the `nvme connect`
line in `message` use `ABE_ADVERTISE`. It defaults to `ABE_TRADDR`, and
`0.0.0.0` means nothing to another box, so set it whenever `ABE_TRADDR`
is the wildcard:

```
ABE_TRADDR=10.22.1.1
ABE_ADVERTISE=10.22.1.1
```

nvmet admits one host NQN per export (`attr_allow_any_host` is always 0):
the one a [claim](#claims-one-holder-at-a-time) names. For a request that
names none, abe picks it from the caller's address: this box's own
`/etc/nvme/hostnqn` when the caller is on the abe box, else the one that
address last claimed a volume with, else one derived from the address. The
derived one is in the reply's `nvme connect` line, so use that line as it
is. A volume nobody holds admits nobody. The fence below decides
who may connect; a host NQN is not a secret, so restricting it guards
against mistakes (a confused box), not against an attacker.

## The port range

Each export takes the lowest free TCP port from `ABE_PORT_MIN` to
`ABE_PORT_MAX`, 23000-23999 by default, so 1000 exports per box. A port a
delete frees is the next one handed out. When the range is full,
`/configure`, `/clone` and `GET /id` answer 503
`no free nvmet port in 23000-23999 (1000 exported)` and leave nothing
behind.

abe refuses to start (exit 2) unless `1 <= ABE_PORT_MIN <= ABE_PORT_MAX <=
65535`.

The default range sits below the kernel's ephemeral range (32768-60999).
At startup abe also appends its range to
`/proc/sys/net/ipv4/ip_local_reserved_ports`, so a local program can never
take one of its ports as a source port. That is best effort: a failure is
logged and abe goes on.

The configfs directory of a port is named after its number
(`/sys/kernel/config/nvmet/ports/23002`). abe reads only `addr_trsvcid`,
so ports made by older versions under other names (`ports/1`) still
count.

If you change the range, volumes on ports outside it move into the new
range at the next re-export pass (they count as `moved`) and stay fenced
on their old port until then.

## The port fence

NVMe/TCP in the kernel has no certificate authentication (its TLS is
pre-shared keys only). So abe fences each port to **the address the API
call came from**: the TLS peer of the `/configure`, `GET /id` or
`/clone` that exported it. It is never a parameter. To reach a volume you
need a certificate *and* that source address.

abe owns one nftables table, `inet abe`, with three sets:

- `ports`: every exported port.
- `allowed`: `client ip . port` pairs.
- `knocks`: who tried a port fenced to someone else
  ([knocks](#knocks-who-keeps-trying)).

Its input chain (priority `filter - 10`) accepts a packet whose source
and port are in `allowed`. Any other packet of a connection *to* a port in
`ports` (conntrack's `ct direction original`) gets a TCP reset, so a
client that the port was taken away from is cut on its next packet, even
if its connection was already established. Any other new connection (a
bare SYN) is reset too, which covers packets conntrack does not track.
IPv6 to those ports is always reset. The rules need conntrack, which nft
loads with the table. The full table is in the [reference](reference.md#the-nft-table).

See it with:

```
sudo nft list table inet abe
```

```
set allowed {
        type ipv4_addr . inet_service
        comment "client ip . nvmet port opened by abe"
        elements = { 192.168.10.20 . 23000 }
}
```

How the fence follows the volumes:

1. At startup the table goes up before anything is exported, already
   holding the exports that survived the restart. If nft cannot install
   it, abe exits 4.
2. A new export is opened to its caller right after nvmet is set up. If
   the fence cannot be opened, the export is torn down and the request
   fails: a volume nobody can reach is worse than an error.
3. A [claim](#claims-one-holder-at-a-time), or `GET /id/<id>` from
   another address, moves the port: the old client's connections are
   cut and their in-flight I/O finished before the new one is admitted.
4. A delete or a seal closes the port before the export goes.
5. Every re-export pass replaces the whole table in one transaction.

The caller is recorded in the volume's `abe_client` tag, and `/volumes`
shows who the fence lets in now as `client`.

### Knocks: who keeps trying

A box that lost a port (a move, a claim, a split brain) may keep its
NVMe/TCP controller reconnecting: the kernel tries every 10 seconds, and
with `ctrl-loss-tmo -1` for ever. The fence resets every attempt; abe also
says so. Each SYN to an exported port from an address the port does not
admit updates the set `knocks` (`source . port`, a packet counter per
element, forgotten after 10 minutes of quiet). Every `ABE_KNOCK_SECS` (60)
abe reads it and logs, at most once per `ABE_KNOCK_QUIET_SECS` (600) for
each address and port, an address that tried at least `ABE_KNOCK_MIN` (3)
times since the last read:

```
ERROR fence: 10.22.5.1 keeps trying to connect to port 23005 (volume ID, which the fence admits only from 10.22.0.1 (holder BOX)): 6 attempt(s) in the last 60s, each reset. That box should drop its controller (nvme disconnect) or claim the volume (POST /claim/ID). Not said again for 600s
```

The kernel does the counting; abe reads one set a minute, and the volume
tags only when it has something to say. See them with
`sudo nft list set inet abe knocks`. xdebbie 0.25 drops such controllers
by itself.

An initiator on the abe box itself works: the SYN-ACK back to it passes
the same input hook, but it belongs to a connection the initiator
started (`ct direction reply`) and is never reset.

### Claims: one holder at a time

Every volume has a **claim**: an epoch that only goes up, a holder (a box
name), the VM it is for, since when, the client address and the one host
NQN nvmet admits. It is kept in LVM tags (`abe_epoch`,
`abe_holder`, `abe_vm`, `abe_since`, `abe_client`, `abe_hostnqn`), so it
survives restarts and reboots. A volume nobody claimed is at epoch 0.

`POST /claim/<id>` with `{"holder": "box-a", "vm": "VM_UUID",
"expect_epoch": N}` is a compare-and-set under abe's one lock: if `N` is
the epoch now, the caller gets epoch `N+1` and the port; otherwise the
answer is 409 with the claim as it stands. Of two boxes that both saw
epoch `N` (a split brain), exactly one wins. The details are in the
[reference](reference.md#claim).

When the holder changes, abe answers only after these steps, in order:

1. The new claim is written to the tags. A crash after this comes back
   fenced to the new holder.
2. The port is closed in one nft transaction: nobody is admitted, and
   the old holder's established connections are reset on their next
   packet.
3. nvmet's controllers are torn down: abe removes the port's subsystem
   link (the kernel deletes every controller on it, shuts their sockets
   and stops listening), waits until no queue socket is left on the port
   (the kernel releases one only after the queue's in-flight requests are
   done), disables and re-enables the namespace (which waits for every
   request still holding it), sets `allowed_hosts`, and links the
   subsystem again. Every connection on the port blips, including the
   new holder's, if it was already connected.
4. The new address is admitted in one nft transaction that also removes
   anything else on the port.

If step 3 does not finish within `ABE_FENCE_CUT_SECS` (10), the claim
answers 503, the port stays closed to everyone, and the holder retries
with the new epoch. A claim that changes nothing (same holder, same
address, nobody else connected) skips the cut.

`GET /id` (and `?name=`/`?base=` retries) from another address is an
**implicit claim**: the same steps, the epoch goes up, the holder becomes
unknown, and abe logs `UNCLAIMED FENCE MOVE`. With
`ABE_FENCE_REQUIRE_CLAIM=1` it is a 409 instead. Turn that on once every
xdebbied that talks to this abe claims.

At each re-export pass (startup, `GET /reexport`) abe also cuts anyone
still connected to a port who is not its client: a session from before a
move, or from before an abe that cut.

The fence admits at most one address per port. The set's type would
allow two, so every change is one transaction that removes whatever is
on the port first, and abe reads the set back afterwards: anything but
the one address it meant closes the port and fails the request.

### Adopting old exports

A volume exported by abe before 0.5.0 has no `abe_client` tag. On the
first re-export pass abe looks in `/proc/net/tcp` for established
connections to its port:

- Exactly one peer: abe *adopts* it. The port is opened to that address,
  the tag is written, and the log says `adopted <ip> for <id> on <port>`.
- None, or more than one: the port stays shut. The id is listed in `closed` in
  the pass summary, and `/utilization` warns
  `N volume(s) exported with no client; closed until attached again`.
  The next `GET /id/<id>` opens it to whoever asks.

### IPv4 only

The fence is IPv4 only today. An API request from an IPv6 address
(other than a v4-mapped one) that would export something is a 400:
`fence needs an IPv4 client address (request came from ...)`.
`ABE_TRADDR` must be an IPv4 address.

### Rebuilding it

If something has flushed or mangled the table, rebuild it from the live
exports:

```
curl --cacert ca.pem --cert client.pem --key client-key.pem https://10.22.1.1:2/reexport
```

## Firewall rules to open

abe does not touch any rule outside its own table. Open the API port
and the port range on the interface initiators use. On an xdebbie box:

```
sudo ufw allow in on wg-flock proto tcp from 10.22.0.0/16 to any port 2 comment 'abe api'
sudo ufw allow in on wg-flock proto tcp from 10.22.0.0/16 to any port 23000:23999 comment 'abe nvme/tcp'
```

Keep the word `xdebbie` out of these comments: xdebbie's bootstrap
deletes `xdebbie`-tagged rules it did not make.

## Waiting for the underlay at startup

nvmet can only listen on an address that exists. When `ABE_TRADDR` is an
address that comes up after boot (a WireGuard underlay), exports fail
with `EADDRNOTAVAIL` until it does. abe handles that in the re-export
pass:

1. It retries the pass every 2 s for up to `ABE_REEXPORT_WAIT` seconds
   (90), and serves no request until then.
2. After that it serves anyway and retries what is left every 10 s, until
   every volume is exported (`re-export: every volume is exported now`).

The API listener is different: if `ABE_LISTEN` names an address that is
not there yet (other than `10.222.222.0`, which abe adds), binding fails
and abe exits 5; systemd starts it again 5 s
later. On xdebbie boxes, make abe wait for the underlay with a drop-in:

```
sudo mkdir -p /etc/systemd/system/abe.service.d
sudo tee /etc/systemd/system/abe.service.d/underlay.conf <<'EOF'
[Unit]
After=xdebbied.service
[Service]
ExecStartPre=/usr/bin/timeout 90 /bin/sh -c 'until ip -4 addr show to 10.22.1.1/32 | grep -q inet; do sleep 1; done'
EOF
sudo systemctl daemon-reload
```

## If it does not work

- If `nvme connect` fails with `failed to connect socket` or times out,
  then compare its source address with `client` in `/volumes`. Call
  `GET /id/<id>` from the initiator to move the port to it.
- If `nvme connect` reaches nothing at all, then check `traddr` in the
  reply. `0.0.0.0` means `ABE_ADVERTISE` is not set.
- If `/configure` answers 400 `fence needs an IPv4 client address`, then
  call abe over IPv4.
- If the journal says `re-export: address not available yet; retrying in 2s`
  for 90 s, then `ABE_TRADDR` is not on any interface. Check
  `ip -4 addr`.
- If `/utilization` warns that volumes are `closed until attached again`,
  then their client is unknown. Each consumer calls `GET /id/<id>` once.
- If `nft list table inet abe` says the table does not exist, then call
  `GET /reexport`.
- If the journal says `fence: ADDRESS keeps trying to connect to port
  PORT`, then the box at ADDRESS still has a controller for a volume the
  fence gave to someone else. On that box, `sudo nvme list-subsys` shows
  it; `sudo nvme disconnect -n ID` drops it if nothing there uses it, or
  claim the volume for that box if it is the rightful holder.
- If the journal warns `could not reserve ports ... from ephemeral use`,
  then a local initiator may collide with an export now and then. The
  fence still works.

Every setting named here is in the [reference](reference.md#network-and-tls).
