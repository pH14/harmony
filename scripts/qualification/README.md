# Host SHA qualification

The separate [native math corpus](native-math/README.md) retains one static
executable and exact arithmetic observations across AMD/Intel hosts. It reports
bounded agreements and differences while preserving standard math support and
advisory replay CPU warnings.

`python3 scripts/qualify-host-sha256.py --check` first builds `oci-support`, `unison`, and `searcher` independently, with no VMM feature
unification. It reads compiler-artifact features from each actual target build
and requires ARM acceleration on native ARM64 Linux/macOS, existing defaults on
x86, and no forced software backend. Removing a component's ARM declaration must
fail this check even when another component enables it.

It then builds the production Unison and searcher beside same-source copies
using a renamed software-only SHA crate, all in one executable. The software
source archive is verified against the lockfile checksum and compared with the
production SHA source. Unison machine state hashes, postcard result digests, and derived worker seeds must agree. These checks preserve the existing digest
algorithms, serialized input bytes, and seed derivation.

Omit `--check` for nine alternating native/software timing pairs per operation.
The Unison hash includes its complete 64 KiB machine state; postcard digests
include serialization and hex formatting. Inputs range from empty and SHA padding boundaries to
32 MiB. Every result is checked; there are no timing thresholds in CI. The output
records the executable digest and compiled SHA features. These operation costs
are not a measurement of whole-campaign throughput.

The compiler checks cover all independent dependency owners. Native NES and
other compositions inherit acceleration through these libraries, while VMM
compositions retain their existing explicit selection. The client's image hashes
are checked by its in-process feature, which already brings in the VMM, so the
client needs no additional acceleration declaration. Root and standalone
workspace lockfiles keep the same SHA version. No CPU policy exposed to a guest
changes.

Run `cargo fetch --locked` and
`cargo fetch --locked --manifest-path dissonance/Cargo.toml` before using the
offline qualifier. Both ARM host compatibility jobs and the x86 Snapshot and
Restore job run the bounded check. The VMM's separate SHA qualifier retains its
streaming, alignment, and full-state checks.

## Consonance execution cells

`consonance.json` declares the required production execution cells consumed by
`../qualify-consonance.py`. The hardware workflow builds one static X1 executable,
runs that retained artifact on two hosts, then requires every oracle log and
compares the execution digests. The binary embeds the guest bytes; identity
records bind it to source, instruction contract and registry. Receipts retain
host CPU/kernel identity, the DMI product UUID, and exact test logs. The runner
reads the firmware UUID into the required `--host-id-file`; duplicate instance
UUIDs are refused even if hostnames differ. Cloned runner images may reuse a
hostname. Distinct VM UUIDs establish separate virtual host instances, not
physical CPU diversity. Unknown fields, duplicate JSON
keys, missing oracles, repeated hosts, mismatched artifacts and contradictory
digests fail the check. A failed comparison records an inconclusive or divergent
verdict rather than a passing cell.

The X1 fixture explicitly initializes its code, stack and task-register segment
types before guest entry. KVM reset defaults differ between AMD and Intel;
retaining those defaults would compare different initial states. Checkpoint
hashes retain the segment fields without masking them. They omit the saved
host CPU vendor and core class, so an AMD host and an Intel host running the
same guest produce the same digest.

Each oracle receives its own `X1_DIAGNOSTICS_DIR` below the report's
`diagnostics` directory. Numbered run directories retain the initial and setup
CPU states, each checkpoint's saved and logically canonical CPU states, exact
hashed state text, RAM bytes, virtual-time fields and hashes, followed by the
normalized log and interrupt schedule. Direct invocations must select one oracle
with `--exact` and set this variable to a distinct existing empty directory for
that oracle. Sharing one directory across tests is refused, as are existing run
directories, to preserve earlier witnesses. Files already emitted survive a
failed oracle process, and the hardware workflow uploads the report tree even
when execution fails. These files diagnose contradictions; they do not change
the compared digest or qualify a failed cell.

The registered cell names its finite instruction surface and checkpoint state.
It does not grant qualification to arbitrary instructions, other backends or
snapshot migration. Adding a relation requires a production adapter and evidence
for that relation; local repetitions alone cannot satisfy a cross-host cell.

## Composed Linux continuation

`linux-continuation.json` and `../qualify-linux-continuation.py` define a
separate x86 KVM Linux cell. Its retained static test executable drives the
production VMM with an exact kernel and owned continuation initramfs. The
bundle binds source, executable, both guest images, the guest CPU contract and
registry by SHA-256. Execution never rebuilds the test executable. Every
receipt retains the DMI instance UUID, CPU vendor and full `/proc/cpuinfo`,
host kernel, execution log, artifact hashes and exact cut file hashes.

The local arm first boots without capture, then compares a second boot with
capture-and-continue. Capture explicitly retires the outstanding hardware
completion through `prepare_snapshot`. Two fresh restores must produce the
same guest record, including one with a 32 MiB host working set touched
between guest steps. This varies host memory/cache pressure; it does not
claim globally cold caches or all possible host loads. A reused restore
first takes a guest `B` detour that changes memory, XMM15 and x87. It advances
to a completion-free idle exit before restoring the original cut. Intel must
reproduce the record. AMD's existing reused-vCPU admission refusal must be
exact, preserve the detoured state and RAM, and leave the guest usable.

The guest computes its own memory checksum, reads live SIMD and x87 values,
waits on a Linux virtual timer, and reads guest clock and entropy values.
Known initial memory and register constants prevent a broken fixture from
comparing two empty observations. Planted RAM corruption and an omitted SIMD
value in an otherwise valid canonical XSAVE image must each change the
guest record. These controls execute in the same retained executable as the
positive arms; snapshots and their shared state-hash inventory are not the
observation oracle.

The cell separates three acceptance obligations. O1 enables production VM-state
hashing and compares the complete modeled VMM hash at READY and DONE boundaries and at termination
across same-seed boots, capture, fresh/reused restore and pressure variation.
A planted byte outside the emitted memory buffer must change the hash while
preserving guest observations and continuation work. O2 checks the reviewed
4096-byte memory checksum and SIMD/x87 constants; it does not call the time or
entropy outputs specification goldens. O3 repeats seeds `0028c0ffee5eedc0` and
`0028c0ffee5fedc0`, compares each seed's complete state and output, requires
entropy to differ and every nonentropy readback to agree, and requires equal
positive continuation event counts and virtual nanoseconds. Both runs continue
past DONE to the exact `Terminal(Idle)` outcome after the owned guest requests
Linux `POWER_OFF`; arbitrary errors and time limits cannot count as completion.

Raw `VmState` capture restores logical machine state, not cumulative event
history. The additional production `ControlServer` path captures and exports
its full portable snapshot, imports and replays it in a fresh server, then
compares both complete VMM hashes and the separately preserved history count
and digest at READY, DONE and termination. All checkpoints retain absolute
V-time, and both the READY→DONE and DONE→termination intervals must have positive
event count and V-time deltas. Capture itself must preserve both. These paths retain distinct
oracles rather than copying an expected history into the raw VMM fixture.

The exporter retains RAM, encoded raw VM state, raw checkpoint oracles, the
composed portable snapshot and its oracles, the expected guest record and
source backend core class; the encoded VM state records the exporting host's
CPU vendor. Importers validate every file hash and print the snapshot's and
their own CPU vendor and core class before running both raw and composed
portable restoration. An import on a host of the other CPU vendor must produce
the public `HostCpuVendorMismatch` admission error naming both vendors, from
raw restore and from portable import, with no snapshot minted. A same-vendor
core-class mismatch must produce the public `HostCoreClassMismatch` error
naming both classes. Either refusal must leave CPU, RAM, virtual time and
serial state unchanged, then successfully restore and continue an admitted
local snapshot in that same target. Arbitrary errors never count as
unsupported combinations. Accepted imports reproduce
READY/DONE/terminal whole state hashes, exact guest observations and
continuation work, and the composed portable path's cumulative event history.
The aggregate rejects a changed hash or history even if every guest-emitted
field agrees. Missing oracles, a repeated seed, stable entropy under changed
seeds, zero/unequal work, or an unexpected terminal outcome refuse
qualification. A native planted control changes a
modeled POST-port write after DONE and restores the instruction before shutdown:
terminal state and output reconverge with equal count/time, while the terminal
history digest and composed oracle must distinguish the executions.

X3 registry, artifact identities, receipts and aggregate verdicts use schema 4.
The raw and composed oracle exports contain all three checkpoints plus both
work intervals, and import evidence records source and target CPU vendors;
receipts of other schemas cannot satisfy this cell. This fixture schema is
independent of the production EventHistory and portable snapshot versions.

Build and run on Linux x86-64 with Rust's musl target and `musl-gcc`:

```sh
bash consonance/harmony-linux/linux/build-continuation-initramfs.sh
python3 scripts/qualify-linux-continuation.py bundle x3-bundle \
  --kernel consonance/harmony-linux/build/bzImage \
  --initramfs consonance/harmony-linux/build/initramfs-continuation.cpio.gz
sudo cat /sys/class/dmi/id/product_uuid | tr '[:upper:]' '[:lower:]' > host-id
python3 scripts/qualify-linux-continuation.py run x3-bundle x3-export \
  --test linux_snapshot_continuation::composed_linux_snapshot_continuation \
  --host-id-file host-id --ignored
```

Transfer the unchanged bundle and exporter directory to distinct hosts with
the same source checkout. Each importer runs:

```sh
python3 scripts/qualify-linux-continuation.py run x3-bundle x3-import \
  --test linux_snapshot_continuation::composed_linux_snapshot_continuation \
  --host-id-file host-id --import-from x3-export --ignored
python3 scripts/qualify-linux-continuation.py compare x3-bundle \
  x3-export/receipt.json x3-qualification.json x3-imports/*/receipt.json
```

The hardware workflow runs ten import replicas on hosted runners, which draw
Intel and AMD hosts. A snapshot restores only on a host of the CPU vendor that
captured it, because the x87 last-instruction pointer reaches guest RAM: after
an x87 instruction such as `fstpl`, Intel records its address and AMD records
zero when no x87 exception is pending, and the guest kernel's own `XSAVE`
copies that field into its FPU image without a VM exit. A cross-vendor
continuation therefore diverges in whole state even when READY state and guest
readback match, and KVM's
[x87 errata](https://docs.kernel.org/virt/kvm/x86/errata.html) explain why
CPUID absence flags do not make the hardware behave uniformly.

The aggregate passes when every import ran on a distinct host, at least two
imports ran, at least one import (`minimum_same_vendor_matches`) on a host of
the exporter's vendor matched every raw and composed oracle, and every import
on a host of the other vendor ended in the exact `HostCpuVendorMismatch`
refusal (`refused-host-vendor-unchanged`). Each import's recorded target vendor
must match its retained `/proc/cpuinfo`, and its recorded source vendor must
match the exporter's. A same-vendor import refused for its core class is
retained but does not count as a match. A cross-vendor import that is admitted,
or refused for any other reason, fails the aggregate. A run that draws no
same-vendor importer, or whose same-vendor importers were all refused for their
core class, is `inconclusive`: the verdict records that outcome and the
comparison exits with status 2 instead of 1. The workflow treats it as a failed
run. In ten sampled nightly runs with six importers, the exporter's vendor
drew two to five importers and AMD hosts were 26 of 60; at that mix, ten
importers leave about a 0.1% chance per run of an inconclusive draw, more when
the runner pool favors one vendor. Missing jobs, malformed
receipts, changed artifacts, substituted cuts and contradictory observations
fail with outcome `failed` or `diverged`. Bounds that expire mean incomplete
qualification, not a guest failure classification. Logs already written
survive failure and are uploaded. Each run prints the host CPU vendor, model,
microcode and kernel to the job log before execution, because a failed run
writes no receipt; a failed execution also prints the last 40 lines of its log
there.

The registry describes required oracles rather than recording a passing result.
A passing aggregate qualifies continuation of the named workload across
distinct hosts of the exporter's vendor, and shows that every drawn host of the
other vendor refuses the snapshot before changing the target. Equal guest
readbacks do not stand in for whole-state identity. CPU warnings remain
advisory, standard libraries remain supported, and
[#733](https://github.com/pH14/harmony/issues/733) retains the broader CPU
portability limits.

This cell qualifies only the named finite Linux workload and actual admitted
host pairs. It does not qualify arbitrary applications, nested virtualization,
other backends, reused AMD restore, Arm Linux continuation, or a complete
architectural register inventory. In particular, the Arm OS-lock regression
and its debug-register table do not establish `KVM_GET_REG_LIST` coverage.

## Runtime assurance requests

The [execution assurance contract](../../consonance/execution-contract/README.md)
keeps finite qualification separate from ordinary execution. Its closed
candidate assessments retain a failed cross-vendor continuation and
UML's unavailable whole-state capability. No production whole-composition
contract currently has the complete required transformation matrix, so an
explicit qualification request refuses at Session/worker/UML admission. Ordinary
library execution remains available, with an unqualified assurance identity
bound through snapshots, cache namespaces and replay certificates. Existing
bounded passing receipts retain their stated scope; neither their existence nor
matching CPU metadata grants a stronger claim.

## Packaged production host composition

`scripts/qualify-packaged-host.py` consumes the exact CLI and guest runtime
archives under test, rather than linking another VMM test executable. It
extracts only the expected regular files, checks the runtime manifest against
this source and its kernel/initramfs bytes, then uses the packaged frontend for
command execution, same-host replay and one completed search. The owned C
fixture emits a reviewed computed checksum readback before returning or waiting as
the supervised search node. Its static ELF uses separate code pages required
by AArch64 executable admission. Direct/replay must retain that nonempty readback,
positive work, successful application completion and the exact serial record.
Each public manifest must identify the admitted sealed host and commit the
actual kernel and composed initramfs with the supplied base prefix.

The search must finish exactly one execution without infrastructure failures or
watchdog cutoffs. Per-worker protocol counters must show completed work. A
separate minimal process/open/ioctl trace requires successful `session-worker`
exec (including `execveat`), a `/dev/kvm` descriptor, VM and vCPU creation, a
successful `KVM_RUN` on that vCPU, and normal exit in the same child process.
Parent-only KVM activity, an exec attempt, failed ioctls and another child's
activity cannot satisfy that witness. Tracing covers the host-side frontend,
sealed host and workers launched for this owned workload. It records only exec,
file-open/close and ioctl calls, with exec environments shown as variable counts.

`scripts/qualification/packaged-host.json` fixes the finite matrix. This cell
establishes local public command/readback replay and production worker
execution for its exact archives and workload. Whole-state/history equality,
fresh/reused restoration, portable import, cross-host behavior, HVF and UML
whole state remain explicitly unavailable in its receipt. Internal telemetry
that counts a restore is not an independent continuation-equivalence oracle.
No production exact-composition capability follows from this finite cell, and
the retained AMD/Intel and UML limitations remain in force.

The receipt binds the qualifier file digest and repository head, registry, input archive/fixture
digests, active executable/runtime/image bytes, loaded host identity, actual
host inventory and bounded outcomes. Input and active-file hashes must remain
unchanged through execution; a change invalidates measured passes. Attempted
transformations that fail are distinct from unmeasured unavailable relations.
Unavailable hardware records a blocked outcome
and exits unsuccessfully; required Linux release cells cannot green-skip.
Diagnostic archives retain selected command/search records and child traces
without duplicating host binaries, guest RAM or cache stores. Release publication
requires both Linux architecture cells and publishes those same CLI/runtime
archives with their composition receipts and diagnostic archives. Pull requests
exercise the same adapter on x86 using the existing CLI/runtime producer bytes.
