abe
===

![abe](./logo.svg)

**abe exports disks over NVMe/TCP.** You ask it for a volume over HTTPS;
it makes an LVM volume, exports it with the kernel's NVMe target, and tells
you where to `nvme connect`. That's the whole job.

abe is the storage under [xdebbie](https://github.com/briankmatheson/xdebbie)
VMs and Aviary's Kubernetes volumes (abe-csi), and it works fine on its own.

## What you get

- **Volumes by name.** Ask twice for the same name, get the same volume.
- **Bases and clones.** Fill a base once, seal it, clone it in a second
  (with a thin pool).
- **Mutual TLS.** A client certificate signed by your CA is the only key.
- **A port per export, fenced.** Each volume gets its own TCP port in
  23000-23999, open only to the address that asked for it.
- **One holder at a time.** `POST /claim/<id>` takes a volume with a
  compare-and-set on its epoch; the old holder's connections are cut,
  and their in-flight writes finished, before the new holder is let in.
- **Nothing to lose on reboot.** Metadata lives in LVM tags; abe exports
  everything again when it starts.

## Install

On Debian 13, from the `.deb` on the
[releases page](https://github.com/briankmatheson/abe/releases):

```bash
sudo apt install ./abe-block-exporter_*_amd64.deb
sudo vgcreate abe /dev/nvme1n1          # a disk (or partition) for volumes
sudoedit /etc/default/abe                # certificates, addresses
sudo systemctl restart abe
```

Or build it: `cargo build --release`.

## Try it

```bash
CURL="curl --cacert ca.pem --cert client.pem --key client-key.pem"
$CURL https://abe.example:2/version
$CURL 'https://abe.example:2/configure?name=scratch&size=20G'
# the reply says where it is: {"id": ..., "traddr": ..., "port": ..., "nqn": ...}
sudo nvme connect -t tcp -a <traddr> -s <port> -n <nqn>
```

## Learn more

The docs are in [`docs/`](docs/README.md): getting started, network,
storage, compute, reference, and a glossary of every noun and verb in abe.

## Status

In daily use in a home lab of a few boxes. IPv4 only for now. Moving a volume
live between boxes is specced, not built.

## Licence

GPL-3.0-or-later. See [LICENSE](LICENSE).
