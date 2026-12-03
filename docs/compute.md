# Compute

Who uses abe's disks, and how: any Linux box with `nvme connect`,
xdebbie's VMs, and Kubernetes pods through abe-csi. A disk can follow its
consumer to another box; its data cannot move between abes yet.

## What you need

- A volume on an abe ([storage](storage.md)) and a client certificate.
- On the consuming box: `nvme-cli` and the `nvme-tcp` module.
- A route from that box to `ABE_ADVERTISE`, with the API port and
  23000-23999 open ([network](network.md#firewall-rules-to-open)).

## Attach a disk by hand

1. Ask abe for the volume from the box that will use it. The port is
   opened to the address the request comes from, so this must be the
   same box:

   ```
   curl --cacert ca.pem --cert client.pem --key client-key.pem https://10.22.1.1:2/id/VOLUME_ID
   ```

2. Connect. The reply's `message` is the command:

   ```
   sudo modprobe nvme-tcp
   sudo nvme connect -a 10.22.1.1 -t tcp -s 23001 -n VOLUME_ID
   ```

   If the reply's line has `--hostnqn` and `--hostid`, keep them: nvmet
   admits no other host.

3. Find the disk by its stable name:

   ```
   ls -l /dev/disk/by-id/nvme-uuid.*
   ```

   abe sets each namespace's `device_uuid` to the volume id, so the disk
   is `/dev/disk/by-id/nvme-uuid.<id with dashes>` on every box, after
   every reconnect. `/dev/nvmeXnY` changes; do not use it. A partitioned
   volume also has `/dev/disk/by-partlabel/<id>`.

4. When you are done, unmount and disconnect:

   ```
   sudo nvme disconnect -n VOLUME_ID
   ```

`nvme connect` options are yours to choose. Two that matter:

- `--ctrl-loss-tmo -1` keeps reconnecting forever when abe is away
  (restarting, rebooting), so I/O stalls instead of failing. The kernel
  default gives up after 600 s.
- `--nr-io-queues 4` caps the TCP connections per volume. The default is
  one per CPU, which adds up quickly with many volumes.

Disconnecting does not delete anything. The volume stays exported and
fenced to you until someone calls `GET /id` from elsewhere or deletes it.

## xdebbie VMs

xdebbie runs VMs on a few Debian boxes. A VM created with `--storage abe`
gets its disks from the abe on the box it is scheduled on, so I/O stays
local, but they are ordinary NVMe/TCP disks another box can attach.

What xdebbied asks abe for, per VM:

| Disk | Call |
|---|---|
| Base for the image (once per image per abe) | `GET /configure?base=IMAGE&bytes=N`, fill, `GET /seal/ID` |
| Root | `GET /clone/BASE_ID?bytes=N&name=vm-UUID-root` |
| Data | `GET /configure?bytes=N&raw=true&name=vm-UUID-data` |
| Attach on a box | `GET /id/ID` from that box, then `nvme connect ... --ctrl-loss-tmo -1 --nr-io-queues 4` |
| Grow | `GET /grow/ID?bytes=N` |
| Delete | `nvme disconnect`, then `DELETE /id/ID` |

The names make every step safe to retry after a crash. The call that
exports a disk and the `nvme connect` run on the same box (that box's
xdebbie agent makes both), so the fence opens to the right address.
xdebbied also reads `/version`, `/utilization` and `/qos` to place VMs
and report capacity. Setting this up is in xdebbie's how-to "Use ABE
volumes"; abe's side is [getting started](getting-started.md) with the
cluster's certificates.

## Kubernetes with abe-csi

abe-csi gives pods abe-backed persistent volumes. On an Aviary cluster
whose nodes are xdebbie VMs, a PVC is an xdebbie volume, hot-plugged
into the worker VM as a virtio disk; PVC expansion goes through
xdebbie's `POST /v1/volumes/{id}/grow` to abe's `GET /grow/<id>`.

abe-csi also enforces the [IOPS ceilings](storage.md#sharing-the-drive-ceilings):
it reads them through xdebbied (`GET /v1/qos`, abe's `/qos` passed on)
and writes each volume's `ceiling_iops` to `io.max` of the node's
`kubepods.slice` cgroup, as both the read and the write limit. It does
not apply the bytes/s ceilings yet. abe itself never throttles.

abe-csi's own settings are in its repository; abe needs nothing special
for it.

## Moving a consumer to another box

A disk can be attached from a different box without copying it. The
data stays on the same abe; only the fence moves.

1. Stop using the disk on the old box and disconnect it:
   `sudo nvme disconnect -n VOLUME_ID`.
2. From the new box, claim it: `GET /claim/VOLUME_ID` for the epoch, then
   `POST /claim/VOLUME_ID` with `{"holder": "NEW_BOX", "vm": "VM_UUID",
   "expect_epoch": EPOCH}`. (`GET /id/VOLUME_ID` still works, unless
   `ABE_FENCE_REQUIRE_CLAIM` is on.)
3. Connect from the new box with the same `nvme connect` line.

If the old box did not disconnect, abe cuts it: its connections are reset
and nvmet's controllers for them deleted, and every write it had in
flight has finished before the claim answers. Nothing it sends after
that reaches the disk. Its initiator will try to reconnect and be
refused. A 409 means someone else claimed it since you read the epoch:
read the claim and decide, do not just retry with the new epoch.

What does **not** exist yet:

- **Moving a volume's data to another abe.** abe can create, clone,
  seal, grow, export and delete, but not relocate. A volume lives on the
  abe that made it until it is deleted. Specs for a cold move and a live
  move are drafts in xdebbie's `specs/` (`abe-disk-move-spec.md`,
  `abe-live-move.md`); nothing of them is in abe yet.
- **Live migration of an abe-backed VM.** xdebbie refuses it:
  `live migration of abe-backed VMs is not supported yet`. A stopped VM
  can start on another box, which reattaches its disks as above.

## If it does not work

- If `nvme connect` says `failed to connect socket: -110` or is reset,
  then the port is fenced to another address. Call `GET /id/<id>` from
  this box.
- If `nvme connect` says it is already connected, then check
  `sudo nvme list-subsys`; xdebbie treats that as success.
- If the disk stalls after abe restarts, then wait: abe re-exports every
  volume on its old port before it serves again, and an initiator with
  `--ctrl-loss-tmo -1` reconnects by itself.
- If a controller stays `connecting` for good after its volume was
  deleted, then `sudo nvme disconnect -n VOLUME_ID`. With
  `--ctrl-loss-tmo -1` it would otherwise retry forever.
- If LVM commands hang on a box that is both abe and an initiator, then
  a target it is connected to is gone. abe's
  [LVM watchdog](storage.md#the-lvm-watchdog) deletes such a controller
  after 10 s while an LVM command runs.

The calls are in the [reference](reference.md#api).
