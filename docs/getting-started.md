# Getting started

Install abe on a Debian box, make a volume, and attach it from another
box with `nvme connect`. It takes about fifteen minutes.

abe ("A Block Exporter") makes LVM volumes and exports them over
NVMe/TCP with the kernel's nvmet target. You drive it with an HTTPS API
that only lets in clients holding a certificate from your CA. Each
volume's port is open only to the address that asked for it.

## What you need

- A Debian 13 box with a spare disk for the volumes. Here it is
  `/dev/vdb` and the box's address is `192.168.10.5`.
- Root on that box.
- A second Linux box to attach from (the *initiator*), with `nvme-cli`.
  Here it is `192.168.10.20`.
- To build the package: Rust and `cargo-deb` (`cargo install cargo-deb`).

On an xdebbie cluster, follow xdebbie's how-to "Use ABE volumes" instead:
it sets the same things up with the cluster's own certificates and
underlay addresses. This page is for a standalone box.

## 1. Install the package

Build the `.deb` from a checkout and install it:

```
make deb
sudo apt install ./target/debian/abe-block-exporter_*_amd64.deb
```

The package is called `abe-block-exporter` because Debian already has a
game called `abe` with the same binary name. If that is installed, apt
refuses; remove it first with `sudo apt remove abe abe-data`.

The package pulls in `lvm2`, `parted`, `fio` and `nftables`, loads the
`nvmet` and `nvmet-tcp` modules, and lists them in
`/etc/modules-load.d/abe.conf` so they load at boot. It does not start abe
yet. It prints what is still missing:

```
Before starting ABE (systemctl start abe), make sure you have:
  1. an LVM volume group 'abe' ...
  2. a server certificate, key and client CA at /etc/abe/{cert,key,ca}.pem
```

Without the package, `cargo build --release` gives you `target/release/abe`;
run it as root with `sudo RUST_LOG=info target/release/abe` and the same
environment variables as below.

## 2. Make the volume group and thin pool

abe makes its volumes in the volume group `abe`. Give it a thin pool too:
without one, every volume takes its full size up front, and bases and
clones do not work.

```
sudo apt install thin-provisioning-tools
sudo pvcreate /dev/vdb
sudo vgcreate abe /dev/vdb
sudo lvcreate -l 90%FREE -T abe/pool
```

Leaving 10% of the VG free lets you grow the pool or its metadata later.

## 3. Make certificates

The API is HTTPS with mutual TLS. The certificate *is* the
authentication: whoever holds a client certificate from your CA can make
and delete volumes. Make a CA, a server certificate whose SAN matches the
address clients use, and one client certificate:

```
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -days 3650 -subj /CN=abe-ca -addext basicConstraints=critical,CA:TRUE -keyout ca-key.pem -out ca.pem
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj /CN=abe -keyout key.pem -out server.csr
printf 'extendedKeyUsage=serverAuth\nsubjectAltName=IP:192.168.10.5' > server.ext
openssl x509 -req -in server.csr -CA ca.pem -CAkey ca-key.pem -CAcreateserial -days 3650 -extfile server.ext -out cert.pem
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj /CN=client -keyout client-key.pem -out client.csr
printf 'extendedKeyUsage=clientAuth' > client.ext
openssl x509 -req -in client.csr -CA ca.pem -CAkey ca-key.pem -CAcreateserial -days 3650 -extfile client.ext -out client.pem
```

Install the server's three files where abe looks by default, and copy
`ca.pem`, `client.pem` and `client-key.pem` to the initiator:

```
sudo install -d -m 755 /etc/abe
sudo install -m 644 cert.pem ca.pem /etc/abe/
sudo install -m 600 key.pem /etc/abe/
```

Keep `ca-key.pem` somewhere safe and off both boxes.

On an xdebbie cluster you do not make a CA: point `ABE_TLS_CERT`,
`ABE_TLS_KEY` and `ABE_TLS_CA` at `/etc/xdebbie/api-cert.pem`,
`api-key.pem` and `api-ca.pem`. Those leaf certificates carry both
serverAuth and clientAuth, so every enrolled box can call every abe.

## 4. Configure abe

Settings live in `/etc/default/abe`. Set the thin pool and the address,
so that initiators are told something better than `0.0.0.0`:

```
sudo tee -a /etc/default/abe <<'EOF'
ABE_THIN_POOL=pool
ABE_TRADDR=192.168.10.5
ABE_ADVERTISE=192.168.10.5
ABE_LISTEN=10.222.222.0:2,192.168.10.5:2
EOF
```

Every other setting has a default; the [reference](reference.md#environment-variables)
lists them.

## 5. Open the firewall

abe adds its own nftables table but touches no other rule. If the box
has a firewall, open the API and the port range to the initiators:

```
sudo ufw allow proto tcp from 192.168.10.0/24 to any port 2
sudo ufw allow proto tcp from 192.168.10.0/24 to any port 23000:23999
```

## 6. Start abe

```
sudo systemctl enable --now abe
sudo journalctl -u abe -n 20
```

You should see the fence go up, an empty re-export pass and the
listener:

```
fence: table inet abe installed with 0 exported port(s), 0 open
re-export: exported=0 already=0 failed=0 moved=0 closed=0
vg=abe thin_pool=Some("pool") bind=192.168.10.5 advertise=192.168.10.5 nvmet=/sys/kernel/config/nvmet ports=23000-23999 nft=/usr/sbin/nft tls=true
Listening on https://10.222.222.0:2
Listening on https://192.168.10.5:2
```

## 7. Talk to it

On the initiator, ask abe what it is:

```
curl --cacert ca.pem --cert client.pem --key client-key.pem https://192.168.10.5:2/version
```

```
{"version":"0.11.0","features":["reexport","ports","name","trim","tls","fence","grow","claim","base","clone"],"tls":true}
```

Make a 1 GiB volume. abe partitions it, exports it, then spends 8
seconds measuring it with fio before it answers:

```
curl --cacert ca.pem --cert client.pem --key client-key.pem "https://192.168.10.5:2/configure?size=1G"
```

```
{"message":"sudo nvme connect -a 192.168.10.5 -t tcp -s 23000 --hostnqn nqn.2014-08.org.nvmexpress:uuid:abe0...0a14 --hostid abe0...0a14 -n 4c0f...e1",
 "id":"4c0f...e1","port":"23000","traddr":"192.168.10.5","nqn":"4c0f...e1",
 "bytes":1073741824,
 "perf":{"bs":"4k","iodepth":1,"seconds":5.0,"write_mib_s":31.2,"write_iops":7990.0,"write_lat_us":121.4,"trimmed":true},
 "existing":false,"client":"192.168.10.20","hostnqn":"nqn.2014-08.org.nvmexpress:uuid:abe0...0a14"}
```

Ids are 32 hex characters, shortened here; your `perf` numbers will
differ. `client` is your address: port 23000 is now open to `192.168.10.20` and
to nobody else.

## 8. Attach it

Run the `message` line on the initiator:

```
sudo modprobe nvme-tcp
sudo nvme connect -a 192.168.10.5 -t tcp -s 23000 --hostnqn nqn.2014-08.org.nvmexpress:uuid:abe0...0a14 --hostid abe0...0a14 -n 4c0f...e1
ls -l /dev/disk/by-id/ | grep nvme-uuid
```

The disk appears as `/dev/disk/by-id/nvme-uuid.<id with dashes>`, a name
that survives reconnects and reboots. Its one partition is labelled
with the volume id, so `/dev/disk/by-partlabel/<id>` finds it. The
partition is blank; put a filesystem on it:

```
sudo mkfs.ext4 /dev/disk/by-partlabel/4c0f...e1
```

## 9. Clean up

```
sudo nvme disconnect -n 4c0f...e1
curl --cacert ca.pem --cert client.pem --key client-key.pem -X DELETE https://192.168.10.5:2/id/4c0f...e1
```

## If it does not work

- If abe exits with status 3, then a TLS file is missing or unreadable.
  The journal names it: `cannot load the TLS configuration: /etc/abe/key.pem: ...`.
- If abe exits with status 2, then `ABE_LISTEN` or the port range in
  `/etc/default/abe` does not parse.
- If abe exits with status 4, then nft could not load abe's table. Check
  that `nftables` is installed and `nft --version` says 1.0.7 or later.
- If abe exits with status 5, then it could not bind `ABE_LISTEN`:
  something else has port 2, an address is not on this box yet, or abe
  could not add `10.222.222.0` to `lo`.
- If curl fails during the handshake (`alert`, `certificate required`),
  then you did not pass a client certificate, or it is not from the CA in
  `ABE_TLS_CA`.
- If `/configure` answers 500 with `lvs failed` or `lvcreate failed`, then
  the volume group or thin pool named in `/etc/default/abe` does not exist.
- If `nvme connect` times out or is refused, then you are connecting from
  a different address than the one that made the call (see `client` in the
  reply), or a firewall is in the way. Run `GET /id/<id>` from the
  initiator to open the port to it. [Network](network.md#the-port-fence)
  explains the fence.
- If the journal says `thin pool discards=ignore`, then the trim after fio
  cannot return space to the pool. Run
  `sudo lvchange --discards passdown abe/pool`.

Next: [network](network.md) for addresses, ports and the fence;
[storage](storage.md) for names, bases and clones;
[compute](compute.md) for who attaches the disks.
