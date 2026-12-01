# Glossary

Every noun and verb in abe, one or two lines each, with the page that
explains it. Built from the code: the routes and their handlers, the
settings, the tags, the reply fields and the log lines.

## Nouns

**abe**: the daemon, "A Block Exporter". Makes LVM volumes and exports
them over NVMe/TCP. Package `abe-block-exporter`. [Getting started](getting-started.md)

**active (export)**: an export that did any I/O in the last 12 samples
(60 s). Only active exports get a guarantee. [Storage](storage.md#sharing-the-drive-ceilings)

**advertise address**: `ABE_ADVERTISE`, the address replies tell
initiators to connect to (`traddr`). [Network](network.md#nvmet-listen-and-advertise-addresses)

**allowed**: the nft set of `client ip . port` pairs the fence lets in.
[Network](network.md#the-port-fence)

**API**: abe's HTTPS interface on `ABE_LISTEN` (`10.222.222.0:2`, on the loopback, by default), twelve routes.
[Reference](reference.md#api)

**base**: a raw volume tagged `abe_base=<image>` that holds one disk
image, filled once and cloned many times. [Storage](storage.md#bases-and-clones)

**CA (client CA)**: the certificate bundle in `ABE_TLS_CA`; a client
certificate must chain to it. [Network](network.md#the-api-listener-and-tls)

**capacity**: the drive's IOPS and bytes/s, `ABE_IOPS_CAPACITY` and
`ABE_BPS_CAPACITY`, or measured once and
kept in `/var/lib/abe/drive.json`. [Storage](storage.md#sharing-the-drive-ceilings)

**ceiling**: the most IOPS, and the most bytes/s, an export may use right
now, from the QoS arbiter. [Reference](reference.md#qos)

**certificate (client)**: what lets a caller into the API. Holding one
from the CA is the right to create and delete volumes.
[Network](network.md#the-api-listener-and-tls)

**client**: the IPv4 address a volume's port is open to: the source of
the last call that exported it. Tag `abe_client`. [Network](network.md#the-port-fence)

**claim**: who holds a volume: epoch, holder, VM, since, client and
host NQN, kept in tags. Taken with `POST /claim/<id>`.
[Network](network.md#claims-one-holder-at-a-time)

**clone**: a thin snapshot of a volume, exported as a new volume. Shares
blocks with its origin until either writes. [Storage](storage.md#bases-and-clones)

**closed**: an export whose port is shut because abe knows no client for
it. Listed in the re-export summary. [Network](network.md#adopting-old-exports)

**configfs**: the kernel filesystem at `/sys/kernel/config`; nvmet's
exports live under `nvmet/`. [Reference](reference.md#files-and-paths)

**contended**: total demand is over 90% of the arbiter's total, so
ceilings are being shaped. [Reference](reference.md#qos)

**controller**: an NVMe-oF connection on an initiator, listed in
`/sys/class/nvme`. States include `live` and `connecting`.
[Storage](storage.md#the-lvm-watchdog)

**demand**: an export's IOPS and bytes/s over the last interval, from
`/sys/block/dm-N/stat`. [Reference](reference.md#qos)

**device_uuid**: the namespace UUID abe sets to the volume id, which
gives `/dev/disk/by-id/nvme-uuid.<id>`. [Compute](compute.md#attach-a-disk-by-hand)

**epoch**: a volume's claim number; it goes up by one at every claim and
implicit claim. Tag `abe_epoch`. [Reference](reference.md#claim)

**exit code**: why abe stopped at startup: 1, 2, 3, 4 or 5.
[Reference](reference.md#exit-codes)

**export**: a volume made reachable over NVMe/TCP: an nvmet subsystem,
namespace 1 and a port. [Network](network.md#nvmet-listen-and-advertise-addresses)

**feature**: a word in `/version`'s `features` list that says what this
abe can do. [Reference](reference.md#version)

**fence (port fence)**: abe's nftables table `inet abe`, which lets only a
volume's client talk to its port: anyone else's new or established
connection is reset. [Network](network.md#the-port-fence)

**fio check**: the 8-second write test on each new volume; its result is
`perf`. [Storage](storage.md#the-fio-check)

**guarantee**: the IOPS and bytes/s every active export gets however busy
the others are. [Storage](storage.md#sharing-the-drive-ceilings)

**handover**: a change of a volume's holder: record the claim, close the
port, cut, admit the new client. [Network](network.md#claims-one-holder-at-a-time)

**holder (claim)**: the box that holds a volume's claim, tag `abe_holder`.
[Reference](reference.md#claim)

**holder**: a device-mapper partition mapping that udev makes on a
partitioned LV and abe removes before `lvremove`. [Storage](storage.md#delete-a-volume)

**id (volume id)**: 32 hex characters, a UUID without dashes. Also the
LV name, the NQN and, dashed, the namespace UUID. [Reference](reference.md#the-export-reply)

**image**: the name a base is for, as in `?base=debian-13`.
[Storage](storage.md#bases-and-clones)

**initiator**: the box that connects to an export with `nvme connect`.
[Compute](compute.md)

**IOPS arbiter**: the QoS arbiter's old name, from before it shared
bytes/s too. [Storage](storage.md#sharing-the-drive-ceilings)

**knock**: a connection attempt to an exported port from an address the
fence does not admit there; counted in the nft set `knocks`, and an
address that keeps knocking is logged at ERROR. [Network](network.md#knocks-who-keeps-trying)

**layers**: how many snapshot origins lie beneath a volume; a warning
past 10. [Storage](storage.md#bases-and-clones)

**listener**: an API socket, one per address in `ABE_LISTEN`. [Network](network.md#the-api-listener-and-tls)

**lock (OPS)**: the one process-wide lock every LVM and nvmet change runs
under. [Storage](storage.md#make-a-volume)

**LV**: an LVM logical volume. Each abe volume is one, named by its id.
[Storage](storage.md)

**LVM watchdog**: watches LVM commands and deletes an NVMe-oF controller
stuck `connecting`. [Storage](storage.md#the-lvm-watchdog)

**name**: a caller's key for a volume, tag `abe_name`, which makes create
and clone idempotent. [Storage](storage.md#names-make-it-safe-to-retry)

**namespace**: the block device inside an nvmet subsystem; abe uses
namespace 1, backed by the LV. [Reference](reference.md#files-and-paths)

**nft**: the nftables tool abe runs to manage the fence; `ABE_NFT`.
[Reference](reference.md#the-nft-table)

**NQN**: NVMe Qualified Name of a subsystem. For abe it is the volume id.
[Reference](reference.md#the-export-reply)

**nvmet**: the Linux kernel's NVMe target, driven through configfs.
[Network](network.md#nvmet-listen-and-advertise-addresses)

**origin**: the volume a clone was made from, while it exists.
[Storage](storage.md#bases-and-clones)

**partition 1**: the one GPT partition abe writes on a non-raw volume,
named after its id. [Storage](storage.md#make-a-volume)

**perf**: the fio result in a `/configure` reply. [Storage](storage.md#the-fio-check)

**pool**: see thin pool.

**port**: the nvmet TCP port (trsvcid) of one export, from 23000-23999.
Tag `abe_port`. [Network](network.md#the-port-range)

**port range**: `ABE_PORT_MIN` to `ABE_PORT_MAX`, 23000-23999.
[Network](network.md#the-port-range)

**ports (nft set)**: every exported port; a SYN to one from anyone not
allowed is reset. [Network](network.md#the-port-fence)

**provisioned bytes**: the sizes promised to thin volumes, which may
exceed the pool. [Storage](storage.md#the-volume-group-and-thin-pool)

**QoS arbiter**: the part of abe that computes the ceilings and
guarantees, in IOPS and bytes/s, for every export every 5 s.
[Storage](storage.md#sharing-the-drive-ceilings)

**raw**: a volume with no partition table, `?raw=true`. Bases are raw.
[Storage](storage.md#make-a-volume)

**record (drive record)**: `/var/lib/abe/drive.json`, the measured
capacity. [Storage](storage.md#sharing-the-drive-ceilings)

**re-export pass**: the step that rebuilds the fence and exports every
volume that is not exported. [Storage](storage.md#re-export-at-startup)

**re-export summary**: `exported`, `already`, `failed`, `moved`,
`closed`, `at`. [Reference](reference.md#reexport)

**reserved ports**: abe's range added to
`net.ipv4.ip_local_reserved_ports`. [Network](network.md#the-port-range)

**sealed base**: a base tagged `abe_sealed`: never exported again,
clone-only. [Storage](storage.md#bases-and-clones)

**subsystem**: nvmet's unit of export, one per volume, named by its id.
[Reference](reference.md#files-and-paths)

**tag**: an LVM tag on a volume's LV; abe's are `abe_port`,
`abe_client`, `abe_name`, `abe_base`, `abe_sealed` and the claim's
`abe_epoch`, `abe_holder`, `abe_vm`, `abe_since`, `abe_hostnqn`. [Reference](reference.md#lvm-tags)

**target**: the exporting side of NVMe-oF: nvmet on the abe box.
[Network](network.md)

**thin pool**: the LVM pool thin volumes take space from;
`ABE_THIN_POOL`. [Storage](storage.md#the-volume-group-and-thin-pool)

**TLS (mutual TLS)**: the API's only authentication: both sides show a
certificate. [Network](network.md#the-api-listener-and-tls)

**traddr**: transport address. `ABE_TRADDR` is where nvmet listens;
`traddr` in replies is `ABE_ADVERTISE`. [Network](network.md#nvmet-listen-and-advertise-addresses)

**trsvcid**: transport service id, NVMe/TCP's word for the port.
[Network](network.md#the-port-range)

**underlay**: the private network abe listens on; on xdebbie boxes
`wg-flock`, `10.22.<box>.1`. [Network](network.md#waiting-for-the-underlay-at-startup)

**utilization**: how full the thin pool or VG is, `GET /utilization`.
[Reference](reference.md#utilization)

**VG (volume group)**: the LVM group abe's volumes live in, `ABE_VG`,
default `abe`. [Storage](storage.md#the-volume-group-and-thin-pool)

**volume**: an LV in the VG named by a 32-hex id; what abe makes,
exports and deletes. [Storage](storage.md)

**warning**: a note on a volume or in `/utilization`: too many layers,
or ports closed for want of a client. [Reference](reference.md#utilization)

## Verbs

**activate**: bring an LV up (`lvchange -ay`). The re-export pass does it
for inactive volumes. [Storage](storage.md#re-export-at-startup)

**adopt**: on re-export, open the port of a volume with no recorded
client to the one peer connected to it, and record that peer.
[Network](network.md#adopting-old-exports)

**attach**: export a volume to the caller with `GET /id/<id>` (the
handler is called `attach`); on an initiator, `nvme connect`.
[Compute](compute.md#attach-a-disk-by-hand)

**characterize**: run the fio check on a new volume (the function's
name). [Storage](storage.md#the-fio-check)

**clone**: make a thin snapshot of a volume and export it,
`GET /clone/<id>`. [Storage](storage.md#bases-and-clones)

**close**: shut a port in the fence; done on delete, seal and when no
client is known. [Network](network.md#the-port-fence)

**claim (verb)**: take a volume with a compare-and-set on its epoch,
`POST /claim/<id>`. An implicit claim is `GET /id` from another address.
[Network](network.md#claims-one-holder-at-a-time)

**configure**: create a volume (or a base) and export it,
`GET /configure`. [Storage](storage.md#make-a-volume)

**connect**: attach an export from an initiator, `nvme connect`.
[Compute](compute.md#attach-a-disk-by-hand)

**cut**: tear down every nvmet controller on a port and wait for its
in-flight I/O, with the port closed; the third step of a handover.
[Network](network.md#claims-one-holder-at-a-time)

**create**: make a volume. In the API that is configure or clone.
[Storage](storage.md#make-a-volume)

**delete**: unexport a volume and remove its LV, `DELETE /id/<id>`.
[Storage](storage.md#delete-a-volume)

**detach**: the code's name for the `DELETE /id/<id>` handler, which
deletes the volume. On an initiator, detach means `nvme disconnect`,
which deletes nothing. [Compute](compute.md#attach-a-disk-by-hand)

**disconnect**: drop an initiator's connection, `nvme disconnect -n <id>`.
[Compute](compute.md#attach-a-disk-by-hand)

**export**: set up an nvmet subsystem, namespace and port for a volume.
[Network](network.md#nvmet-listen-and-advertise-addresses)

**fence**: limit an export's port to its client. [Network](network.md#the-port-fence)

**grow**: make a volume larger and tell nvmet, `GET /grow/<id>`.
[Storage](storage.md#grow-a-volume)

**list**: `GET /volumes`, every volume with its port, client and tags.
[Reference](reference.md#volumes)

**measure**: run fio once on a scratch LV to learn the drive's IOPS and
bytes/s.
[Storage](storage.md#sharing-the-drive-ceilings)

**move (a consumer)**: claim a volume from another box (or call `GET /id`
there) so the fence opens there and the old box is cut. Moving data between abes does not exist yet.
[Compute](compute.md#moving-a-consumer-to-another-box)

**open**: let a client in on a port (`fence_open`). [Network](network.md#the-port-fence)

**rebuild (the fence)**: replace `table inet abe` from the live exports;
part of every re-export pass. [Network](network.md#rebuilding-it)

**re-export**: export every volume again, at startup or with
`GET /reexport`. [Storage](storage.md#re-export-at-startup)

**reserve**: keep abe's port range out of the kernel's ephemeral ports.
[Network](network.md#the-port-range)

**retag**: replace a volume's tags in one `lvchange`. [Reference](reference.md#lvm-tags)

**revalidate**: tell an nvmet namespace its size changed
(`revalidate_size`), part of grow. [Storage](storage.md#grow-a-volume)

**roll back**: remove a half-made volume after a failed create.
[Storage](storage.md#make-a-volume)

**seal**: freeze a filled base: unexport it for good, `GET /seal/<id>`.
[Storage](storage.md#bases-and-clones)

**shape**: hand out ceilings below the per-export maximum because demand
is high. [Storage](storage.md#sharing-the-drive-ceilings)

**trim**: discard (thin) or zero (thick) the fio region after the check.
[Storage](storage.md#the-fio-check)

**unexport**: remove a volume's nvmet export, keeping the LV. Done by
seal and delete. [Reference](reference.md#seal)
