<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# guest-images

This package owns application image recipes, their pins, and their downloads.
Each workload recipe assembles one deterministic OCI layout. The platform
package owns the kernel, the workload-free runtime initramfs, guest mounts,
and process termination separately. A workload image never selects a platform
kernel profile or provides the guest PID 1 script.

The recipes run on Linux and reuse the guest platform's shared build library.
Fetch platform and package inputs, then invoke this package's Makefile:

```
make -C workloads/guest-images fetch
make -C workloads/guest-images postgres-image
make -C workloads/guest-images docker-image
make -C workloads/guest-images k3s-image
make -C workloads/guest-images arm64-postgres-image
```

The recipes write these layouts below the standard build artifact directory:

| Recipe | OCI layout |
| --- | --- |
| `postgres-image` | `build/oci-images/postgres.oci` |
| `campaign-image` | `build/oci-images/campaign.oci` |
| `uuid-image` | `build/oci-images/uuid.oci` |
| `docker-image` | `build/oci-images/docker.oci` |
| `k3s-image` | `build/oci-images/k3s.oci` |
| `arm64-postgres-image` | `build/aarch64/oci-images/postgres.oci` |

When the locked Nix guest-image builder runs with `--n6`, a failed build
preserves the N6 guest binaries, generated assembly/header, and entropy-audit
logs under `OUTPUT/diagnostics/n6` before deleting its temporary workspace.
The failed build retains its nonzero status; these files are diagnostic
witnesses and do not constitute a completed or qualified guest bundle.

Each layout contains a single deterministic layer and an OCI config whose
entrypoint is the application workload. The outer platform runtime supplies
`/proc`, `/dev`, `/sys`, `/run`, and `/tmp`, runs the entrypoint as the OCI
process, and owns signals and the final VM terminal. PostgreSQL benchmark
variants share `postgres-workload.sh`; the campaign and UUID
supervisors remain separate payloads so their fault behavior is preserved.
The UUID supervisor draws its branch value after the base snapshot through the
seeded `/dev/harmony` entropy transaction. Native RDRAND can return host entropy
even when guest CPUID hides it, so the image build rejects any RDRAND or RDSEED
in the supervisor object and exercises the device request and failure path.
Run that check alone with `python3 workloads/guest-images/test_uuid_entropy.py`
on Linux x86-64.

The x86 PostgreSQL ledger fixture uses PostgreSQL's built-in UUID generation
and disables JIT. It omits the unused uuid-ossp, XML2, SELinux and LLVM JIT
providers, their extension installation files, and LLVM bitcode. It retains
PL/pgSQL for the template databases created by `initdb`. The image does not
create an `ld.so.cache`; its recorded glibc loader resolves libraries through
its default directories. Adding an extension or provider requires rebuilding
and reviewing the complete ELF dependency inventory before qualification.

The Docker and K3s recipes retain nested container software and their
application setup. Docker drops the official postgres image's lowercase perl
`sys` header and `pod` documentation directories, which alias `Sys` and `Pod`
under image admission's case rule; the workload never loads perl. K3s also builds pinned iptables 1.8.11 from source with a
musl static compiler and packages the `iptables`, `iptables-restore`, and
related legacy aliases from one self-contained executable; the nftables backend
and dynamic extension closure are disabled. Set
`HARMONY_K3S_IPTABLES_CC` when the host's `musl-gcc` is not on `PATH`.

The nested recipes require the platform's delegated cgroup-v2 contract: an
empty namespace root, the workload at `/runtime`, and a writable cgroup mount.
Docker's nested spec uses the absolute `/pg-container` child path and does not
set controller resources, so it does not require a particular controller set.
K3s validates and uses `cpu`, `cpuset`, and `memory`, and its agent requires
`pids`; K3s creates its own pod and container leaves below the same delegated
root. Both workloads fail before launch when their required contract is absent,
and retain the privileges needed for nested namespaces, cgroups, network
devices, and netfilter rules. The ARM PostgreSQL image is built natively with
its LSE-only binary scans; a native ARM host is required for that recipe.
Its PostgreSQL and BusyBox links keep read-only metadata in page-separated
non-executable load segments so AA-4 can scan every executable page.

The K3s image deliberately omits `/usr/lib/libvoidstar.so`. The pinned K3s
binary includes the Antithesis Go SDK, which probes that path and calls `dlopen`
when it exists. The workload image is otherwise static and has no dynamic loader,
so installing the shared compatibility library makes K3s abort during startup;
the canonical Harmony runtime supplies the deterministic entropy and timing
surfaces without that SDK bridge.

The K3s recipe starts the API server with its watch cache off
(`watch-cache=false`). The watch cache's watches are the only ones that ask
the datastore for progress notifications. K3s's kine datastore gives each such
watch a progress channel, and when the watch is cancelled it closes that
channel while the watch goroutine still selects on it. The goroutine then
loops in user space without a system call until another goroutine closes the
watch's event channel. Guest virtual time advances only at exits, so on the
single vCPU no timer interrupt preempts that loop and the guest stops making
progress at a fixed exit count. Without progress notifications the channel is
nil and the loop blocks instead.

The K3s workload also starts the server with
`CONTAINERD_GODEBUG=gcstoptheworld=2`, which K3s passes to containerd as
`GODEBUG`, and containerd passes on to each runc shim. The shim sets
`GOMAXPROCS=4` for itself, so it runs several Go threads on the single vCPU.
After a collection, its background sweeper loops in user space until every
other sweeper finishes. If the kernel has descheduled the thread of one of
those sweepers, the same missing timer interrupt leaves the loop running
forever and the guest stops making progress. With `gcstoptheworld=2` the
runtime sweeps the whole heap before it restarts the world, so the background
sweeper never runs.

The arm64 platform kernel recipe owns its generic namespace and filesystem
configuration. Workload packages do not select a named platform kernel profile.

The `Docker` and `K3s` jobs in `Checks / Harmony Workloads / OCI` run each
nested recipe twice through the canonical x86 runtime and compare complete
serial logs, application and runtime exit statuses, and readiness evidence. The
Docker recipe launches the official PostgreSQL image with Docker's bundled
`runc`; the K3s recipe also checks pod-to-PostgreSQL traffic through the guest
CNI. Both require an exact qualified platform artifact and preserve image hashes
and run records. They run on a schedule and on dispatch, because building a
pinned workload image and booting it twice exceeds the pull request budget. Run
them independently on a proposed branch with:

```sh
gh workflow run harmony-workloads-oci-checks.yml --ref YOUR_BRANCH
```


`verify-prepared-admission.py` checks a prepared dump against its own manifest
and against the fixed composition rules: archive order and offsets, the prepared
API identity, the `/harmony-oci` namespace boundary, `LD_BIND_NOW=1` in the
kernel command line and both process environments, read-only external mounts and
the expected argv. It then runs the executable property scan from
`consonance/harmony-linux/scripts/x86-xstate-admission.py` over the platform and
workload archives. No step compares an image against a stored digest, so
rebuilding a guest does not require a new approval.
