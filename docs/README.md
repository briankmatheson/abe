# abe documentation

abe exports LVM volumes over NVMe/TCP, driven by an HTTPS API with mutual
TLS. These pages cover abe 0.11.0 and the changes under Unreleased in
the changelog.

1. [Getting started](getting-started.md): from a stock Debian box to a
   volume attached with `nvme connect`.
2. [Network](network.md): the API listener and TLS, nvmet addresses, the
   port range, the port fence, firewall rules, the underlay wait.
3. [Storage](storage.md): the volume group and thin pool, making and
   deleting volumes, names, bases and clones, grow, tags, re-export, the
   fio check, IOPS and bytes/s ceilings, limits.
4. [Compute](compute.md): who attaches the disks (`nvme connect`, xdebbie
   VMs, abe-csi) and moving a consumer to another box.
5. [Reference](reference.md): every setting, endpoint, tag, exit code,
   path and limit.
6. [Glossary](glossary.md): every noun and verb, with where it is explained.

The [changelog](../CHANGELOG.md) says what changed in each release.
