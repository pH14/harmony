<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# Harmony Linux platform artifacts

This directory owns the pinned Linux kernels, direct platform fixtures, and
the workload-free OCI runtime. Sources come from `versions.lock`; the build
applies the common kernel series followed by the target architecture series,
merges the fixed configuration, and publishes hash-checked artifacts.

The standard OCI runtime contains one kernel configuration per architecture,
the pinned static `runc`, static BusyBox utilities, `/init`, and the
platform-owned PID 1 and supervisor supplied through build inputs. It does not
select or build an application image. The platform init receives the prepared
bundle and owns guest setup, device exposure, runtime invocation, and terminal
lifecycle.

Cgroup v2 device enforcement requires `BPF_SYSCALL` and `CGROUP_BPF` for
`runc`. Both architectures use the BPF interpreter with `BPF_JIT` disabled,
so cgroup policy does not introduce dynamically generated kernel instructions.
`FHANDLE` is disabled: `name_to_handle_at` and `open_by_handle_at` are outside
the supported execution contract. This keeps privileged payloads inside the
delegated cgroup view rather than exposing its device-policy ancestor through
filesystem or namespace handles.

The shipped x86 and arm64 guest kernels run only inside Harmony. Their clocks,
execution timing, entropy timing, and counter confinement require Harmony host
interfaces at every boot; running either image as ordinary Linux on another
hypervisor or bare metal is unsupported. Missing or incompatible required
clock interfaces stop boot. Build-time traps-off images are explicit
instruction-test controls, and the driver KUnit images exclude the clock at
build time to isolate driver serialization on QEMU; neither is a deployable
runtime profile.

Both kernels build in RAM disks, device mapper with `dm-log-writes`,
`dm-delay` and the VM series' `harmony-once` target, and ext4 for node disks in
faults bundles. Sixteen 1 GiB `brd` devices allocate pages only when written.
The supervisor replays the write log to cut a disk at a power loss, and loads
`error`, `delay` and `harmony-once` tables for disk error, stall and fail-once
windows ([node disks](../supervisor/README.md#node-disks)). The kernel builders
assert these options.

The common kernel policy disables `RWSEM_SPIN_ON_OWNER` when either Harmony
virtual clock is compiled in. Its reader-owner optimistic-spin timeout uses
`sched_clock()`, which remains frozen during exit-free spinning. Contended
rwsems use Linux's existing blocking and wakeup path.

## Canonical artifacts

`build-continuation-initramfs.sh` builds a separate x86 Linux qualification
fixture, `build/initramfs-continuation.cpio.gz`. Its static, libc-free PID 1
initializes a 4 KiB memory pattern, XMM15 and an x87 stack value, then announces
`X3_READY` and waits for a console line. `A` reads those guest values back,
waits for a virtual timer, reads monotonic time and kernel entropy, and emits
one `X3_RESULT` record. `B` changes the memory and floating-point values and
waits again after `X3_DETOUR`. Compiler-generated vector code is disabled so
the named SIMD register stays live across the console syscalls. This fixture
does not replace the standard initramfs or OCI runtime and adds no execution
policy to the VMM. See the [continuation cells](../../../scripts/qualification/README.md#composed-linux-continuation).

The x86 build publishes `build/x86_64/bzImage` and
`build/x86_64/initramfs-oci.cpio.gz`. The native arm64 build publishes
`build/aarch64/Image` and `build/aarch64/initramfs-oci.cpio.gz`. Each runtime
directory also contains a checksum and `oci-runtime.manifest` describing the
kernel, initramfs, BusyBox, `runc`, PID 1, and supervisor inputs.

Build the complete runtime from the repository root on native Linux:

```sh
make -C consonance/harmony-linux fetch
consonance/harmony-linux/scripts/build-platform-runtime.sh
```

`make -C consonance/harmony-linux oci-runtime-image` (and `arm64-oci-image`
on Arm64) runs the same builder. `harmony check` from a source checkout runs
both commands when the checkout has no current runtime, with a per-checkout
`GUEST_BUILD_ROOT` under the Harmony cache directory, so two checkouts on one
machine never share a build tree.

The build requires `nightly-2026-06-16` with `rust-src` and the native Linux
musl target, and installs them through `rustup` when they are missing. It builds the matching kernel and static guest binaries, packages
the platform OCI fixture, and records a source and artifact manifest. The
canonical entry point rejects `N6_TRAPS_OFF`, `TASK_PARK_PROFILE`,
`NESTED_HOST_PROFILE`, and nondefault `ARM64_KERNEL_PROFILE`; build those
separate profile kernels through the architecture's kernel builder. A profile
build must not leave an older default kernel to be sealed as the current
canonical runtime. The
lower-level `build-oci-runtime-initramfs.sh` accepts the built platform init and
supervisor through `HARMONY_RUNTIME_INIT` and `HARMONY_RUNTIME_SUPERVISOR`.
It fails when a required input is missing. Every ARM executable must satisfy
the existing LSE and counter reachability checks.

Both architectures build runc 1.5.0 from the verified source and Go 1.25.0
pins in `versions.lock`. Internal re-execution preserves `LD_BIND_NOW=1`
before child startup even when the runtime constructs a minimal environment.
Each build tests that command environment and emits `runc-build.manifest`.
The x86 builder, `build-x86-runc.sh`, uses pinned musl 1.2.6 for static linking.
The platform BusyBox links the same musl on both architectures, so a host libc
update cannot change the initramfs bytes.

The arm64 runtime uses `build-arm64-runc.sh`. The script exports UAPI
headers from the pinned kernel, builds a fresh LSE-only musl toolchain, applies
the two Go runtime patches under `patches/go`, and publishes the scan-checked
binary as `build/aarch64/runc`. Its vendored build uses Go 1.25.0 locally with
`netgo`, `osusergo`, and `urfave_cli_no_docs`; `seccomp` and `libpathrs` are
omitted because their native ARM dependencies are not part of the platform
closure, and the generated runtime requests neither feature.
ARM user images link code and read-only data into separate page-aligned load
segments. AA-4 scans every byte on executable user pages for LL/SC words,
including metadata labeled as non-executable by ELF section headers. The
kernel is qualified separately against its linker-range page map: its
`.altinstructions` table and unwind metadata reside on non-executable init
data pages. The early identity map executes only its dedicated
`.rodata.text` page between permanent and init text; the surrounding
read-only data is non-executable before the final page tables take over.
The kernel build scans the complete stripped vDSO file because the guest maps
its embedding through the final page, even when the ELF load ends earlier.
The scanner does not enforce the cooperative contract against
later JIT code, executable remapping, or file mutation.

## Supported x86 guest lifecycle

The supported workload guest is the shipped 64-bit Linux kernel and its
initramfs. The x86 loader requires the [64-bit Linux boot entry](https://docs.kernel.org/arch/x86/boot.html).
The x86 kernel build rejects RDTSC, RDTSCP, RDRAND, and RDSEED decoded at
canonical kernel-proper instruction starts. It requires direct branches to
target those starts and checks the physical entry separately. Setup's loaded
file bytes and the decompressor's executable sections are raw-scanned for the
same encodings.
Counter-shaped kernel operand and reviewed-data bytes, along with the compressed
payload while mapped executable, remain computed-entry limits
([#657](https://github.com/pH14/harmony/issues/657)).
The scan checks that the known
linker-defined code sections present in each image are marked executable before
relying on section-based disassembly. It rejects unknown or duplicate allocated
data sections and scans opcode bytes in loaded file ranges outside reviewed
sections. Kernel reviewed data and the decompressor's compressed payload are
exempt from raw-byte scanning because ordinary tables and compressed bytes can
contain the same sequences by chance. Setup
raw-scans every file-backed PT_LOAD byte across its mixed 16-/32-bit execution.
The decompressor raw-scans every executable section because its 32-bit startup
calls helpers in `.text` before switching modes; `.text` is also disassembled
in both 64-bit modes. Even opcode-shaped immediates in decompressor code fail
closed. The hardware-RNG raw scan checks every byte start, including overlapping
`0f c7` encodings, so an earlier benign match cannot hide a later RDRAND or
RDSEED. An unreadable or empty disassembly also fails the build. This guards
against an executable image whose section flags or sizes hide code from `objdump -d`.
Read-only data shares some executable ELF segments, so segment flags alone do
not identify instruction bytes. `test_x86_counter_scan.py` exercises hidden
code in shortened, non-executable, separately allocated, and duplicate-name
sections, and opcode-shaped data that is inert in 64-bit artifacts but rejected
in setup. A new data section name requires review before the image can be
published. The raw segment
walk also rejects an opcode split from code into nearby code or reviewed data,
and opcode-shaped code bytes within one maximum instruction length after a code
section ends. An x86 instruction can cross a section or short data gap and
change how the CPU decodes the next code section, while section-by-section
disassembly starts decoding it anew. The scan rejects an incomplete instruction
starting in the final 14 bytes of a code section when another code section
begins within those 14 bytes. This catches a truncated opcode followed by
otherwise complete instructions and a prefix chain that shifts decoding
farther than one maximum instruction length into the next section. Code that
ends before loaded non-code bytes or a later PT_LOAD must instead end with
fifteen consecutive INT3 bytes. The pinned x86 linker patch emits these fences
without moving setup's fixed boot header. Because an x86 instruction is at
most fifteen bytes long, straight-line execution in any 16-, 32-, or 64-bit
decoder mode cannot consume the entire fence as part of an earlier instruction
or continue into the following data or load. This includes zero-filled gaps,
page slack, and loads without the executable ELF flag; setup and the
decompressor do not use that flag as an execution boundary. For the kernel,
an in-place PT_LOAD copy leaves buffer bytes beyond its file-backed range
untouched, even when the load declares no larger memory range. Kernel code
ending at that boundary always needs the fence. The scanner rejects overlapping
PT_LOAD memory ranges so one load cannot overwrite another's fence. Kernel
loads are also checked by physical address because the decompressor copies
each segment there. Physical overlaps are rejected. All kernel loads must use
one virtual-to-physical offset, so physical adjacency matches the virtual
adjacency used by the opcode scan. The scan also rejects
an earlier kernel load whose physical destination, conservatively including
its memory tail, intersects the file source of a later load. Linux copies the
file-backed loads in program-header order within one buffer; such an
intersection could change executable bytes after scanning. Decoded direct
branches from kernel or decompressor code into loaded non-code bytes, including
reviewed data and load slack, fail admission. Every kernel direct branch target
must be a canonical instruction start in a loaded executable section. Direct
branches from either image outside all loaded sections are rejected: the VM
loader can place unscanned initramfs bytes at such a target under executable
boot page tables. The
kernel ELF's physical entry must map uniquely to a complete loaded executable
section. If that entry is inside a canonical instruction, the scanner decodes
again from the entry byte; an executable-section flag alone does not make the
ordinary disassembly's instruction boundary safe. The pinned kernel enters
`.init.text`, which is executable even though its containing PT_LOAD is writable.
The decompressor head is decoded as 32-bit code before `startup_64` and in both
64-bit modes afterward; missing mode anchors or a truncated decode at a symbol
boundary fail. `startup_64` must be exactly 0x200 bytes after the packed image
start, matching the VM's 64-bit entry offset. A single executable `.head.text`
must be the first loaded section, because its `startup_32` bytes begin the
packed decompressor image.
Its 32-bit startup must end in a far return even without zero alignment
before `startup_64`, and the scan rejects direct branches into that padding.
Indirect or computed transfers into the executable compressed payload and code
copied out of data
require separate admission review. The decompressor's other reviewed data
sections are raw-scanned for counter and hardware-RNG instruction bytes,
including encodings split across any chain of address-adjacent PT_LOADs, even
when a middle load contains only one byte. A near or far
return cannot start one of those instructions in the reviewed data itself.
Direct branches from the 32-bit head seed an i386 reachability scan through
executable decompressor sections. It restarts decoding at every reachable
branch target, including a target inside an earlier instruction, and checks
branches back into the head against its reviewed instruction starts. A path
into loaded non-code or an unresolved control transfer fails admission.
After Kbuild finishes, the publisher seals snapshots of all three ELFs,
`bzImage`, and the build configuration before running the scan. It derives the
kernel's physical load base from `CONFIG_PHYSICAL_START` and
`CONFIG_PHYSICAL_ALIGN` and requires it to match the scanned loads. The
publisher also requires the stripped embedded `vmlinux` to retain the scanned
ELF entry, ordered program headers, and every loaded file-source byte. It
verifies that the compressed kernel embedded in the decompressor expands to
that stripped `vmlinux`, and that the packed image exactly matches Kbuild's
setup binary padded to a 4 KiB
boundary followed by the decompressor binary. The setup header's `setup_sects`
must point the VM loader to that same decompressor boundary before its 64-bit
entry offset is applied. Allocated setup and decompressor
sections must map uniquely to loaded bytes without overlap; the publisher also
raw-scans the complete setup binary and checks that the embedded compressed
kernel bytes survive the decompressor binary conversion. It publishes the
verified image snapshot at both guest artifact paths and the scanned `vmlinux`
snapshot using atomic replacement for each destination. A concurrent change to
a build-tree path therefore cannot substitute different bytes between
qualification and publication.
For 64-bit kernel code and the decompressor's `.text`, the scanner disassembles
both AMD64 and Intel64 modes; operand-size prefixes can change instruction
boundaries on Intel hardware. ELF symbols can restart objdump inside an
instruction, so the scanner also decodes the bounded path across every
truncated instruction at a symbol boundary until it rejoins ordinary decoding
or terminates. An unresolved branch or path fails admission. The section-boundary
tail check requires both raw and symbol-aware dual-mode decoding to end on a
complete instruction. A direct branch into an executable section must land on
an instruction boundary in both disassemblies; otherwise operand bytes could
become a counter instruction even though the ordinary section disassembly
does not show one.

The Linux VMM rejects non-long-mode CPU records at snapshot publication and
before snapshot restore. State hashes can observe transient CPU modes during
boot without admitting them as restorable snapshots. These checks observe boundaries;
they do not trap every guest mode transition. Kernel replacement through either
kexec syscall or kexec handover is disabled, alongside modules, suspend, and
hibernation. The kernel builder
checks the resolved configuration before compiling or publishing an image;
an older cached image does not qualify a changed configuration.

Snapshot continuation relies on Linux's architectural page-table update and
translation-invalidation rules. It does not promise persistence of stale
32-bit PAE translations after software changes the PDPT without the required
synchronization. AMD NPT permits those cached entries to be discarded and
reloaded; the synthetic stale-PDPTR tests remain backend diagnostics for that
limitation. Disabling kexec prevents replacing this kernel through its normal
kernel-loading interfaces; it is not a CPU mode firewall. The 64-bit loader
entry alone does not constrain arbitrary supplied kernels or imported CPU
states to remain in long mode. Compatibility-mode userspace under long-mode
paging is distinct from legacy 32-bit PAE paging. Long mode itself requires
CR4.PAE, so that bit alone is not a legacy-PAE signal.

These constraints define the Linux guest qualification scope, not a claim
that the generic backend's AMD PAE continuation failure is fixed.

## Faults that depend on cached translations

The guest kernel must not rely on a hardware fault whose occurrence depends on
cached translations. TLB and paging-structure cache contents belong to the
physical CPU. Host interrupts, host kernel threads, the VMM's own work between
exits and an SMT sibling evict guest entries. Guest RAM is an ordinary
anonymous host mapping, so host huge-page collapse, compaction and migration
also invalidate guest translations through KVM's MMU notifier, at times the
host chooses. A fault the CPU raises from a cached entry is delivered to the
guest and handled there without a VM exit. Virtual time and the exit sequence
stay identical while guest memory diverges.

Host activity only removes translations; it never creates one. A stale entry
exists only when the guest kernel's own invalidation leaves one, so the guest
kernel invalidates every translation it makes more permissive. Upstream x86
`ptep_set_access_flags` makes a present entry writable without an
invalidation, as a write fault or `get_user_pages` does when it reuses a page.
The Intel SDM permits a later access to use the old read-only entry and raise
a spurious page fault (Vol. 3A 4.10.4.3, "Optional Invalidation"). Linux
handles that fault as one with nothing to fix but counts it in the vm event
counters, the memory cgroup events and the task's minor-fault count. Replays
of one fault-search path on an Arrow Lake P-core ended in two whole-VM states that
differed only in those counters
([#984](https://github.com/pH14/harmony/issues/984)).
`patches/x86/0020-x86-harmony-flush-access-flag-upgrades.patch` invalidates
the single entry after each such upgrade, including the PMD and PUD variants
that only transparent huge pages compile. Linux's other upgrade paths, such
as `mprotect`, already invalidate.

What the CPU does inside the guest without an exit, from state the VMM does
not control:

| Event | This guest |
|---|---|
| Spurious #PF from a stale, less permissive TLB entry after R/W goes from 0 to 1 or NX from 1 to 0 | Patch 0020 invalidates after `ptep_set_access_flags`; other upgrade paths already invalidate; N6 row `x86-translation-upgrade` checks it |
| Accessed-flag setting by page walks, including walks for speculative and prefetch accesses | Matters only after software clears the flag; audit in [#996](https://github.com/pH14/harmony/issues/996) |
| Paging-structure cache use (PML4E, PDPTE, PDE) | Linux creates upper-level entries fully permissive and invalidates when it frees page tables |
| XSAVE init-state tracking | XSAVEOPT, XSAVEC and XSAVES are hidden; patch 0008 canonicalizes saves |
| RTM and HLE aborts | Hidden by CPUID |
| Counter, entropy and wait instructions | Trapped, hidden or audited; see [`instruction-contract.toml`](../scripts/instruction-contract.toml) |
| Thermal, HFI and PMU state | Hidden by CPUID; guest MSR access is denied by default |

Snapshot restore and dirty-log drains invalidate all guest translations at
deterministic points
([KVM backend](../../vmm-backend/README.md)). Between those points the
translation caches follow the host.

The N6 row `x86-translation-upgrade` in
[`instruction-contract.toml`](../scripts/instruction-contract.toml) checks the
pin from inside the guest. It writes 1024 private pages, forks a child that
exits at once so each page is read-only but reusable, reads every page to
cache read-only translations, and upgrades them with `MADV_POPULATE_WRITE`,
which goes through `get_user_pages` and takes no hardware fault. It then
stores to every page and returns its own minor-fault count for those stores,
over eight rounds. The sweep requires zero. Run as an OCI command on one ms02
P-core, the same code counted between 4589 and 5535 spurious faults under the
kernel without patch 0020, a different total in each of 10 boots, and zero in
each of 10 boots under the patched kernel. The count depends on the CPU's TLB,
so a host whose processor walks the page tables again before raising the fault
passes with either kernel.

Whether a host shows such a difference at all depends on its TLB design:
#984's path split on the P-cores and gave one digest in 50 repeats on the same
machine's E-cores. Recheck a guest kernel change by hand on one Intel P-core
with nothing else scheduled. Point `runner.options.kernel` and
`runner.options.base_initramfs` at the candidate kernel in one configuration
and at a control kernel without the change in another. Then alternate short
batches of the same action file between the two:

```sh
for batch in 1 2 3 4 5; do
  for arm in candidate control; do
    taskset -c "${PCORE:?}" harmony debug run --config "$arm.toml" \
      --actions "${ACTIONS:?}" --repeat 10 --out "out/$arm-$batch"
  done
done
```

`debug run --repeat` exits 2 and names each repeat and state digest when the
repeats end differently. The control must split during the same batches.
Otherwise the host did not expose the channel, and the run shows nothing about
the candidate.


## Fixed x86 XSAVE layout

The Harmony kernel patch series requires the guest CPUID contract's standard
832-byte FP/SSE/AVX layout and rejects a different enabled mask or optimized
save features at boot. Kernel saves materialize absent components, normalize
reserved bytes, and clear presence bits only for initialized payloads. MXCSR
is captured independently of the SSE presence bit and remains independent in
ptrace and signal import/export. The existing legacy signal-frame epilog
sets FP/SSE bits only after those components have been materialized.

Save and normalization run with local IRQs disabled. This does not by itself
exclude NMIs or prove equality of every kernel stack byte. Whole-RAM snapshot
qualification still requires the paired Linux endpoint oracle. Present x87
register payload is retained even when its tag is empty; FNINIT after active
x87 use is a separate diagnostic case and must not be treated as padding.

Run the exact patch helper's buffer, mask, MXCSR, and checked-fault model with
`consonance/harmony-linux/linux/test-xsave-canonical.sh`. On native Linux,
compile `xsave-guest-check.c` as a static binary and run it inside the patched
guest to exercise ptrace, signal MXCSR roundtrips, and all eight x87 payload
slots. The ignored `vmm-core` test `g1_kernel_xsave_functional` boots these
artifacts with `G1_KERNEL` and `G1_INITRAMFS`; use a release test build on a
KVM host. These checks supplement the endpoint oracle; they do not replace it.

## Direct platform fixtures

The experimental `NESTED_HOST_PROFILE=1` kernel merges
`x86-nested-host-config-fragment`, builds `KVM`, `KVM_INTEL`, and `KVM_AMD` into the kernel,
and publishes `bzImage-nested-host` separately after the instruction audit.
Built-in initialization preserves the no-modules boundary. It is mutually
exclusive with the traps-off and task-park profiles and requires a matching
nested-host VMM contract. The instruction baseline must qualify the newly
compiled KVM paths before publication; a failed audit is a qualification
failure.
The guest KVM reads its host TSC through `RDMSR(IA32_TSC)`, which the outer
Consonance MSR filter completes from virtual time. Its ordered counter accessor
keeps explicit memory fences. The optional VMX hardware preemption timer is
disabled by default, and the fixture verifies that it remains disabled;
hardware countdowns cannot use Harmony virtual counter deadlines.
`HARMONY_BUILD_JOBS` bounds compiler parallelism for small shared-host proofs.
For a Harmony AMD SVM host, the kernel consumes the contract's frozen CPUID
TSC/crystal ratio and processor frequency before PIT or APIC calibration.
This path requires built-in AMD KVM, the Harmony clock request, AMD identity
and SVM; configurations without AMD KVM compile it out. The fixed crystal
frequency also initializes the local APIC period before the Harmony clock
registers, avoiding a native-counter calibration loop during early boot.
The same named SVM path accepts the empty type-1 PCI bus after its address
latch round-trip and skips physical AMD northbridge configuration and the
FCH reset-status probe. The virtual platform has no northbridge register,
FCH reset-reason register or type-2 configuration ports.
Guest KVM invalidates the memory slot's cached shadow mappings after every
automatic bitmap drain while the Harmony clock is active. Hosted Intel can
otherwise omit the five pages written by a cold inner restore's readback step,
leaving the next incremental restore with an empty page plan. Rebuilding the
mappings rearms dirty tracking without replacing the inner VM or copying all
RAM. This adds MMU faults inside the special guest kernel; manual dirty-log
protection and stock-clock KVM behavior retain their existing semantics.
`build-nested-host-fixture.sh OUTPUT` packages `nested-kvm-check.c` with a static
`NESTED_HOST_BUSYBOX`; the check opens `/dev/kvm`, requires nested state and
KVM-supported Intel VMX or AMD SVM with NPT, and creates one VM. The fixture
checks the disabled hardware preemption timer on Intel and reports it as
inapplicable on AMD. AMD SEV is disabled; this profile hosts ordinary nested
VMs without memory encryption. The Nested Host Qualification workflow builds and boots
these exact inputs on an x86 runner.
The fixture also includes `nested-kvm-cache-check.c`. With
`harmony_nested_cache_check` on the kernel command line, it runs a minimal L2
through twelve port exits and prints each completed step without reading L2
segment state. L2 increments DS before each exit and reports it as the step
number, so L2 fails the check if it resumes with a segment value it did not
save. The outer cache regression captures after step three, detours through
step five, checks that direct restore preserves every nested-state byte, and
runs the restored fixture to step twelve. This helper isolates host VMCS synchronization; the OCI milestone checks
continue to use the production inner Consonance driver.

`trace-nested-vmcs.sh start` adds host kprobes on Intel nested VM entry.
Each `vmcs12_enter` event records the first 1 KiB of the vCPU's cached VMCS12
and the host's VMCS12 dirty, rare-field sync, and VMCS02 initialization flags.
Each `vmcs02_run` event records the loaded VMCS page and the host's queued
interrupt, exception, and NMI state before the host enters L2. A host that uses
Hyper-V enlightened VMCS keeps that page in its documented memory layout, so
the event holds the guest state the host asked the hypervisor to enter.
`vmcs02_exit` records the same state when an L2 entry fails, and the
`inject_*` events record each event the host injects into L2. The script finds
offsets from the `kvm_intel` BTF with `pahole`. A failed nested entry reflected
to L1 is not dumped by `dump_invalid_vmcs`, so these events are the only record
of the state on both sides of that entry. The `kvm_nested_vmexit_inject`
tracepoint records each exit reason between entries.
`trace-nested-vmcs.sh stop` removes the probes.

These targets remain direct substrate checks and are independent of the OCI
runtime assembly:

The OCI runtime assembler accepts `HARMONY_RUNTIME_KERNEL` to identify an
explicit kernel profile in its manifest, including `bzImage-nested-host`.
The platform init and supervisor remain explicit, workload-free inputs.

```sh
make -C consonance/harmony-linux/linux image
make -C consonance/harmony-linux/linux test
make -C consonance/harmony-linux/linux arm64-image
make -C consonance/harmony-linux/linux exec-image
make -C consonance/harmony-linux/linux go-runtime-image
```

`make test` on Ubuntu 24.04 checks reproducible x86 artifacts and verifies that
boot on QEMU without Harmony's clock interface stops before `/init`. Guest
runtime qualification runs the same negative boot check on its exact x86
runtime artifact. The `vmm-core` guest boot tests cover successful
registration inside Harmony.

The x86 kernel's default, traps-off, and task-park outputs are separate test
artifacts with their own instruction audit baselines. The arm64 traps-off
output is likewise a deliberate negative control. These controls do not alter
the standard OCI runtime configuration.

Workload image recipes and their pins live under `workloads/guest-images` and
own their fetch entrypoint. Other workload packages own their inputs in the
same way. The platform fetch entrypoint downloads only the kernel, BusyBox,
musl source, the runc source, and the amd64 and arm64 Go bootstrap archives.

The reproducibility manifest records the patch series, configuration inputs,
and generated artifact hashes. Build transcripts are evidence, not inputs.

The nested-host GitHub qualification job uses Ubuntu 22.04 with an explicit
KVM-supported VMX/SVM and nested-state capacity check before building. Its pinned
Debian compiler container builds the matching GCC 14 kernel and fixture using
the nested profile's reviewed instruction baselines. The ordinary guest kernel
keeps its existing toolchain profiles. Compilation and instruction audits finish
before the job attempts to boot L1 or run the inner VMM.
