# Storage

abe's volumes are LVs in one volume group, thin when you give it a thin
pool. Their state lives in LVM tags, so a reboot loses nothing: abe
exports them all again when it starts.

## What you need

- A volume group, `abe` unless you set `ABE_VG`.
- For bases and clones: a thin pool in it (`ABE_THIN_POOL`) and
  `thin-provisioning-tools`.
- A client certificate to call the API ([getting started](getting-started.md)).

The examples use `$ABE` for the API and `$C` for the curl options:

```
ABE=https://10.22.1.1:2
C="--cacert ca.pem --cert client.pem --key client-key.pem"
```

## The volume group and thin pool

Without a thin pool, every volume is a plain LV (`lvcreate -L`) and takes
its full size from the VG at once. With one, volumes are thin LVs
(`lvcreate -V ... -T abe/pool`): they take space only as they are
written, and the pool can promise more than it has.

```
sudo vgcreate abe /dev/nvme1n1
sudo lvcreate -l 90%FREE -T abe/pool
echo ABE_THIN_POOL=pool | sudo tee -a /etc/default/abe
sudo systemctl restart abe
```

Watch the pool with `GET /utilization`. `provisioned_bytes` is what the
thin volumes were promised; `data_percent` and `metadata_percent` are how
full the pool really is. abe does not stop handing out volumes at any
fill level. A thin pool whose data or metadata fills up stops working, so
the caller must watch (xdebbied stops placing volumes at 85% data or 80%
metadata). Grow the pool before then:

```
sudo lvextend -L +100G abe/pool
sudo lvextend --poolmetadatasize +1G abe/pool
```

abe treats every LV whose name is 32 hex characters as one of its
volumes and ignores all others, so the pool, xdebbie's `base-IMAGE` LVs
and anything else can share the VG. The API acts only on those: a path
like `/id/<id>` with any other name is a 404.

## Make a volume

`GET /configure` makes a volume, exports it to you and returns its id:

```
curl $C "$ABE/configure?size=20G"
```

- `size=20G` goes to `lvcreate -L` as written. `bytes=21474836480` is
  rounded up to a whole MiB, at least 4 MiB, and wins over `size`. With
  neither, the size is `ABE_VOL_SIZE` (10G).
- By default abe writes a GPT with one partition, from 1 MiB to the end,
  named after the volume id. The partition is blank: filesystem and
  encryption are up to you.
- `raw=true` leaves the volume blank, with no partition table. Use it for
  VM disk images, which bring their own.
- The reply's `bytes` is the real size.

Every change to LVM or nvmet runs under one lock, so two creates at once
get different ports, and they queue. A create that fails half-way removes
the LV and its nvmet entries again.

### Names make it safe to retry

Pass `name=` and the call becomes idempotent:

```
curl $C "$ABE/configure?bytes=10737418240&raw=true&name=vm-42-data"
```

abe tags the volume `abe_name=vm-42-data`. Asking again with the same
name returns the same volume, exported to you, with `"existing": true`
and no fio run. If the existing volume is smaller than you ask for now,
the answer is 409. Names are 1-128 characters of `[A-Za-z0-9._+:-]`.

### The fio check

On a new volume from `/configure`, abe runs fio before it answers: 3
seconds of warm-up, then 5 seconds of 4k random direct writes, one at a
time. The reply carries the result as `perf`:

```
"perf": {"bs":"4k","iodepth":1,"seconds":5.0,"write_mib_s":31.2,
         "write_iops":7990.0,"write_lat_us":121.4,"trimmed":true}
```

`write_lat_us` is what one small synchronous write costs on this pool
right now. It is a floor for latency, not the drive's throughput. The
same numbers go to the journal, so the pool's history is there too.

Where it writes: at most the first GiB, from the start of a raw volume,
or inside partition 1 (from 1 MiB, ending 1 MiB short of the end) on a
partitioned one, so neither copy of the GPT is touched. abe checks the
partition is still there afterwards. Then it trims the region:
`blkdiscard` on a thin volume gives every chunk back to the pool,
`blkdiscard --zeroout` on a thick one blanks it. You get a blank volume
that takes nothing in the pool.

The check is skipped for volumes with less than 16 MiB to write on (raw
under 16 MiB, partitioned under 18 MiB), for bases, clones and named
volumes that already existed, and when `ABE_FIO_SECONDS=0`. Tune it with
the [`ABE_FIO_*` settings](reference.md#new-volume-fio-check). With it on,
a create takes at least 8 seconds.

## Bases and clones

A **base** holds a disk image once, so that every VM's root disk can be a
thin clone of it instead of a full copy. A **clone** is an LVM thin
snapshot: it shares the origin's blocks until either side writes. Both
need a thin pool; `/version` lists `base` and `clone` only when there is
one.

1. Make or find the base for an image:

   ```
   curl $C "$ABE/configure?base=debian-13&bytes=3221225472"
   ```

   abe tags it `abe_base=debian-13`. It is raw and gets no fio. Asking
   again for the same image returns the same base (`"existing": true`),
   exported to you while it is unsealed. The reply carries
   `"base": "debian-13", "sealed": false`.

2. Fill it over NVMe/TCP: connect, write the image (`qemu-img convert -n
   -O raw`), flush, disconnect.

3. Seal it:

   ```
   curl $C "$ABE/seal/BASE_ID"
   ```

   Sealing unexports the base, frees its port and tags it `abe_sealed`.
   A sealed base is never exported again: `GET /id` answers 409, and
   `?base=` returns it without a port. Sealing is idempotent; sealing a
   volume that is not a base is a 400.

4. Clone it, once per VM:

   ```
   curl $C "$ABE/clone/BASE_ID?bytes=21474836480&name=vm-42-root"
   ```

   The clone is exported to you at once. `bytes` grows it past the
   origin's size; smaller is a 400. `name=` works as for `/configure`. An
   unsealed base cannot be cloned (409).

Any thin abe volume in abe's pool can be cloned, not only a base. The clone
drops the `abe_*` tags it inherits, and abe clears the activation-skip
flag LVM gives thin snapshots, so the clone comes up after a reboot.

Each clone of a clone adds a snapshot layer. `layers` in `/volumes` and
in the clone reply counts them. Past 10, the volume carries a
`warning`, `/utilization` lists it, and abe logs it. The clone is still
made; deep chains just read slower.

To refresh an image, delete its base (`DELETE /id/BASE_ID`). Its clones
keep their data. The next `?base=` call makes a new one.

Bases are not made read-only with `lvchange -p r`, since that bit would
carry over to their snapshots. The tag and the API's refusals protect
them.

## Grow a volume

```
curl $C "$ABE/grow/VOLUME_ID?bytes=32212254720"
```

abe runs `lvextend`, then tells each nvmet namespace exporting the volume
to re-read its size (`revalidate_size`), so a connected initiator sees
the new size without reconnecting. The reply is
`{"id", "from", "bytes", "revalidated"}`. It never shrinks; asking for
less does nothing. The filesystem is yours to grow. If the kernel's nvmet
has no `revalidate_size`, the LV still grows, and the answer is 409: the
initiator sees the new size after it reconnects.

## Tags

abe keeps each volume's state as LVM tags, in the VG metadata, with no
state file:

```
sudo lvs -o lv_name,lv_size,lv_tags abe
```

```
  4c0f...e1  20.00g abe_client=10.22.0.1,abe_name=vm-42-root,abe_port=23001
```

`abe_port` and `abe_client` say where it was exported and to whom;
`abe_name`, `abe_base` and `abe_sealed` come from the API. The
[reference](reference.md#lvm-tags) has the table. Do not edit them by
hand while abe runs.

## Re-export at startup

Exports live only in configfs, so a reboot or a fresh `nvmet` load
erases them. At startup, before it serves a request, abe exports every
volume again:

- each on its `abe_port` port if that is free and in range, otherwise the
  lowest free one (logged as moved);
- each fenced to its `abe_client` address;
- inactive LVs activated first (`lvchange -ay -K`);
- sealed bases left unexported (and unexported, if something exported
  them).

One line sums the pass up:

```
re-export: exported=12 already=0 failed=0 moved=0 closed=0
```

`GET /reexport` runs the same pass on demand and returns those numbers
with the failed and closed ids. `/utilization` carries the last result as
`reexport`. [Network](network.md#waiting-for-the-underlay-at-startup)
covers the wait for the listen address.

## Delete a volume

```
curl $C -X DELETE "$ABE/id/VOLUME_ID"
```

abe closes the port in the fence, removes the nvmet export, removes the
partition mapping udev made for the GPT (it holds the LV open), and
renames the LV `wipe-VOLUME_ID`. The reply comes now; the wipe runs in
the background:

- a thin volume is discarded (`blkdiscard`): its chunks go back to the
  pool, and with `discards=passdown` the drive learns they are free;
- a thick volume is zeroed in full (`blkdiscard --zeroout`), because its
  extents go straight back to the VG and the next volume would get them.

Then abe runs `lvremove`. Wipes run one at a time at the lowest
best-effort I/O priority (`ionice -c 2 -n 7`), so live volumes come first;
zeroing a thick volume takes as long as writing it (about 100 s for
100 GiB at 1 GB/s). Until then its space still counts as used. The
journal says `wipe-ID: zeroed N bytes in S s`, then `removed`.

A `wipe-` LV is no longer a volume: it is not listed, not found by name,
and not exported again. A restart in the middle starts the wipe again. If
zeroing a thick volume fails, abe keeps the LV rather than hand its old
data to a new volume (ERROR in the journal), and tries again at the next
start. A failed discard on a thin volume only warns; the LV is removed.

A volume with thick (non-thin) snapshots is removed without the wipe:
zeroing it would copy every block into them. abe never makes those; its
clones are thin.

Deleting something already gone is a 404 only when neither the export
nor the LV exists; while its wipe runs the reply is still 200 (`deleted
ID (still wiping)`). Disconnect initiators first: abe does not check
whether anyone is still connected.

A thin pool should zero new chunks (`zero` on, LVM's default). With it
off, a new volume reads whatever a deleted one left in a chunk until it
writes there itself; abe logs an ERROR at startup and the fix is
`sudo lvchange -Zy abe/pool`.

## Sharing the drive: ceilings

abe's volumes share the drive with whatever else the box runs. Every 5 s
abe reads each export's I/O counters and gives it a ceiling in IOPS and
one in bytes/s. Both are worked out the same way:

- all exports together at most 80% of the drive;
- one export at most 80%, so it can burst while the others are quiet
  (for bytes/s, `ABE_QOS_MAX_BPS` can cap it lower; unset by default);
- every active export guaranteed `min(G, T / n / 2, 33% of the drive / n)`,
  with G 250 IOPS or 5 MB/s (`ABE_QOS_GUARANTEE_IOPS`,
  `ABE_QOS_GUARANTEE_BPS`), T the 80% total and n the active exports;
- below 90% of T nothing is shaped.

cgroup `io.max` limits reads and writes apart, so each ceiling is also
split into a read and a write ceiling: each direction gets what it did
plus 25%, the rest goes half and half, and neither gets less than the
guarantee.

abe never throttles anything itself. It publishes the ceilings at
`GET /qos` and `GET /qos/<id>`, and the initiator applies them.

The arbiter needs the drive's IOPS and bytes/s. Set `ABE_IOPS_CAPACITY`
and `ABE_BPS_CAPACITY`, or let abe measure once on a 4 GiB scratch LV
`abe-qos-probe`: 10 s of 4k random writes (depth 32, 4 jobs) for IOPS,
then 10 s of 1M sequential writes (depth 16) for bytes/s. It measures
only while the drive is quiet (I/O pressure under 2% over the last
minute) and tries again every 10 minutes. The result is kept in
`/var/lib/abe/drive.json`; delete it to measure again.
`ABE_QOS_MEASURE=0` never measures. While a capacity is not known, that
dimension is not shaped (only `ABE_QOS_MAX_BPS`, if set, applies).

A `drive.json` recorded by an older abe has IOPS but no bytes/s, so
bytes/s is not shaped until you set `ABE_BPS_CAPACITY` or delete the
record to measure again. abe logs a warning at startup when that is so.

## The LVM watchdog

LVM scans every block device, including NVMe-oF disks this box has
attached. If one of their targets is gone, the scan hangs, and so would
abe. So while an LVM command runs, abe looks every second and logs what
it sees. A controller seen `connecting` for `ABE_LVM_ALARM` seconds (10)
in a row is deleted, the stuck I/O fails, and the scan moves on. The
deadline stays 5 s under the kernel's NVMe `io_timeout`. `ABE_LVM_ALARM=0`
turns it off. This only matters on a box that is also an initiator.

## Limits

The ones that bite first:

1. **The thin pool's data and metadata.** abe does not refuse at any
   fill level; whoever calls it must.
2. **The one lock** under bursts of creates, each with 8 s of fio.
3. **1000 ports** per box, only with many exported volumes.

Every other limit is in the [reference](reference.md#limits).

## If it does not work

- If `/configure` answers 500 `lvcreate failed: ... insufficient free
  space`, then the VG or pool is full. Check `GET /utilization`.
- If `/clone` answers 400 `is not a thin volume in abe's pool`, then
  `ABE_THIN_POOL` is not set, or the origin is a thick LV.
- If `/clone` answers 409 `base ... is not sealed yet`, then finish the
  fill and call `/seal`.
- If `?name=` answers 409 `fewer than the ... requested`, then the name
  is taken by a smaller volume. Grow it, or use another name.
- If `perf.trimmed` is false, then `blkdiscard` failed; the journal says
  why. The volume is fine.
- If the journal says `thin pool discards=ignore`, then run
  `sudo lvchange --discards passdown abe/pool`.
- If the journal says `does not zero new chunks`, then run
  `sudo lvchange -Zy abe/pool`.
- A `wipe-ID` LV that stays: zeroing it failed (the journal says why).
  Restart abe to try again, or wipe it and `sudo lvremove abe/wipe-ID`.
- If a re-export logs `install thin-provisioning-tools`, then the thin
  pool did not activate at boot. Install the tools and check
  `journalctl -b | grep -i thin`.
- If `/utilization` answers 500 `reports no usage (inactive?)`, then the
  thin pool is inactive: `sudo lvchange -ay abe/pool`.
