# Max values: abe's limits

Every hard-coded or configurable limit in abe, with its default, where it is
set, and what happens when it is reached. Values are read from `src/main.rs`
and `src/qos.rs` on `main`, and from the packaged `debian/abe.default` and
`debian/abe.service`. A limit that comes from somewhere else (the kernel,
LVM, systemd, a library) is marked **inherited** with its source.

Every `ABE_*` setting goes in `/etc/default/abe`.

## Exports and ports

| Limit | Value | Where | When it is reached |
|---|---|---|---|
| nvmet TCP ports | 23000–23999: **1000 exports** per host | `ABE_PORT_MIN`, `ABE_PORT_MAX`; `port_range()` (`src/main.rs:3007`) | `GET /configure` and `GET /clone` answer **503** `no free nvmet port in MIN-MAX (N exported)` (`pick_port()`, `:3040`). At startup, a volume that cannot get a port stays unexported and is retried. |
| Port numbers | 1–65535; `ABE_PORT_MIN` ≤ `ABE_PORT_MAX` | `port_range()` | abe refuses to start. |
| Subsystems and namespaces | one subsystem and one namespace (nsid 1) per export, so the same 1000 | export code | — |
| Port choice | the lowest free port; after a restart, the port in the volume's `abe_port` tag if it is still free | `lowest_free()` (`:3034`) | — |
| Who may connect | one client address per exported port (nftables `table inet abe`) | the fence (`nft`, `:187`) | Other addresses are dropped. |
| Ephemeral ports | abe reserves its range in `ip_local_reserved_ports` | `RESERVED_PORTS` (`:241`) | Without it, an outgoing connection could take an export's port. |

## Volumes

| Limit | Value | Where | When it is reached |
|---|---|---|---|
| Default size | 10G | `ABE_VOL_SIZE` (`default_vol_size()`, `:531`) | Used when `/configure` has no `size` or `bytes`. |
| Smallest volume | 4 MiB; sizes round up to whole MiB | `bytes_to_lv_size()` (`:550`) | Smaller requests are rounded up. |
| Largest volume | no cap in abe. LVM and free space decide: thick volumes need that much free in the VG, thin ones fit the pool's virtual size limits (**inherited**: `lvcreate`, lvmthin(7)) | — | `lvcreate` fails and abe answers 500 with its message. |
| Size forms | `bytes=` (a byte count) or `size=` (passed to `lvcreate -L` as given) | `configure()` | A `size` lvcreate rejects is a 500 with its message. abe parses `size` itself (`parse_lv_size()`, `:1697`: k, m, g, t, p) only to compare with an existing volume. |
| Volume ids | 32 hex characters (a UUID without dashes) | `is_volume_id()` (`:2653`) | Other LVs in the VG are ignored. |
| `name` and `base` | 1–128 characters of `[A-Za-z0-9._+:-]` | `valid_tag_value()` (`:1611`) | 400. |
| Same `name` asked again | the existing volume comes back, unless it is smaller than asked | `existing_named()` | 409. |
| Grow | only up; nvmet is told with `revalidate_size` | `grow_locked()` | A smaller size is a no-op. A kernel without `revalidate_size` answers 409. |
| Snapshot layers | warning above 10 | `MAX_SNAPSHOT_LAYERS` (`:830`) | Only a warning in `/volumes` and `/utilization`; the clone is still made. Deep chains slow reads. |
| Volumes per VG | no cap in abe; ports cap the exported ones at 1000 | — | LVM's metadata area fills up eventually (**inherited**: `pvcreate --metadatasize`). |
| Thin pool metadata | the pool stops working when it is full (**inherited**: lvmthin(7); the metadata LV is at most about 16 GiB) | reported as `metadata_percent` in `GET /utilization` | abe itself does not refuse; xdebbied stops placing volumes at 80% metadata, 85% data. |

## fio on each new volume

| Limit | Value | Where | When it is reached |
|---|---|---|---|
| Run time | 5 s, after a 3 s warm-up; `0` turns it off | `ABE_FIO_SECONDS`, `ABE_FIO_RAMP` (`:771`) | A create takes at least 8 s with fio on. |
| Block size | 4k | `ABE_FIO_BS` | — |
| Queue depth | 1 | `ABE_FIO_IODEPTH` | — |
| Region written | the first GiB (inside partition 1 unless `raw`); skipped below 16 MiB | `fio_region()` (`:1841`) | Small volumes are not measured. |
| Afterwards | the region is discarded (thin) or zeroed (thick) | `trim` | `perf.trimmed` is false if that failed. |

The result is in the reply's `perf` (`write_iops`, `write_mib_s`,
`write_lat_us`). It is one 4k, depth-1 write test: a floor for latency, not
the drive's throughput ceiling.

## IOPS arbiter (QoS)

abe computes a ceiling for each export; the initiator enforces it (abe-csi
writes it to cgroup `io.max`). abe itself never throttles.

| Limit | Value | Where | When it is reached |
|---|---|---|---|
| Drive capacity C | `ABE_IOPS_CAPACITY`, else measured once and kept in `/var/lib/abe/drive.json` | `src/qos.rs` `capacity()` | Without C, nothing is shaped. |
| Measurement | fio 4k random writes, depth 32, 4 jobs, 10 s after 2 s warm-up, on a 4 GiB scratch LV | `measure_drive()` (`src/main.rs:2104`); `ABE_QOS_FIO_SECONDS` | — |
| Quiet drive needed to measure | I/O pressure (PSI `some avg60`) under 2% | `ABE_QOS_QUIET_PCT` (`:2106`) | Not measured; retried every 600 s (`ABE_QOS_RETRY_SECS`, `src/qos.rs:317`). `ABE_QOS_MEASURE=0` never measures. |
| Interval | every 5 s | `ABE_QOS_INTERVAL_SECS` (`src/qos.rs:357`) | — |
| All exports together | at most 80% of C | `ABE_QOS_CEILING_PCT` (`src/qos.rs:79`, capped at 100) | — |
| One export | at most 80% of C | same | Its ceiling. |
| Guarantee | `min(T / n / 2, C × 33% / n)` per active export | `ABE_QOS_GUARANTEE_PCT` (`src/qos.rs:78`, capped at 100) | — |
| Shaping starts | when demand passes 90% of the total | `UNCONTENDED` (`src/qos.rs:49`) | Below it, every ceiling is the per-export maximum. |
| Headroom for a busy export | demand × 1.25 | `HEADROOM` (`src/qos.rs:52`) | — |
| Active | any I/O in the last 12 samples (60 s at 5 s) | `ACTIVE_WINDOW` (`src/qos.rs:47`) | An idle export keeps only its guarantee. |

## Timeouts and retries

| Limit | Value | Where | When it is reached |
|---|---|---|---|
| Startup re-export wait | 90 s, retrying every 2 s | `ABE_REEXPORT_WAIT` (`:945`); `:1539` | abe serves anyway and retries the rest every 10 s (`:1550`) until all are exported. |
| LVM watchdog | a controller `connecting` for 10 s while an LVM command runs is deleted; checked every 1 s | `ABE_LVM_ALARM` (`:956`), `LVM_TICK` (`:964`); `0` turns it off | Stops one dead NVMe-oF target from hanging every LVM command. |
| Watchdog cap | at least 5 s under the kernel's NVMe I/O timeout, never under 1 s | `LVM_IO_MARGIN` (`:967`), `lvm_deadline()` | — |
| NVMe I/O timeout | 30 s (**inherited**: `nvme_core` module parameter `io_timeout`; abe reads it and assumes 30 when it cannot) | `nvme_io_timeout()` | — |
| Restart | 5 s after exit, always | `debian/abe.service` `RestartSec=5` | — |

## API and process

| Limit | Value | Where | When it is reached |
|---|---|---|---|
| API address | `0.0.0.0:443`, mutual TLS on | `ABE_LISTEN` (`:82`), `ABE_TLS` | — |
| Request body | every route is `GET`; the body limit is axum's 2 MiB (**inherited**: axum `DefaultBodyLimit`) | — | — |
| Concurrent changes | one at a time: every LVM and configfs change runs under one lock (`OPS`); fio and reads do not | `with_ops()` | Requests wait their turn; a slow `lvcreate` delays every other create. |
| Blocking work | tokio's blocking pool, 512 threads (**inherited**: tokio default) | `run_blocking()` | Further work queues. |
| Open files | 65,536 | `debian/abe.service` `LimitNOFILE` | — |

## Not in abe

- **No disk encryption.** abe exports plain LVs; nothing sets up LUKS.
- **No bandwidth (MB/s) caps**, only IOPS ceilings, and the initiator
  applies those.
- **No NVMe/TCP queue settings.** abe sets no queue count or depth on the
  target. Initiators choose them at `nvme connect` (kernel default depth
  128, **inherited**: `NVMF_DEF_QUEUE_SIZE` in `drivers/nvme/host/fabrics.h`).
- **No metrics endpoint.** `GET /utilization`, `GET /volumes` and
  `GET /qos` are the readings.

## How to measure what abe does not know

- **Drive IOPS** (C above): let abe measure it, or run the same fio by hand
  on a scratch LV and set `ABE_IOPS_CAPACITY`:

  ```
  fio --name=c --filename=/dev/VG/SCRATCH --rw=randwrite --bs=4k \
      --iodepth=32 --numjobs=4 --group_reporting --direct=1 \
      --ioengine=libaio --time_based --ramp_time=2 --runtime=10
  ```

- **Throughput ceiling**: the same with `--rw=write --bs=1M --iodepth=8
  --numjobs=1`, and again with `--rw=read`. Run it only on a quiet drive:
  a full-depth run stalls everything else on it.

## Which limits bite first

1. **The thin pool's data and metadata.** abe does not stop at a fill level;
   the caller (xdebbied: 85% data, 80% metadata) must.
2. **The one-at-a-time lock** under bursts of creates, each with 8 s of fio.
3. **1000 ports** per host, only with many exported volumes.
