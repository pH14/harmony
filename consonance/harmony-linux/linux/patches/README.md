<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# Guest-kernel patch series

These diffs apply to the Linux version pinned in `../versions.lock`. The
platform build applies every numbered patch in `common/` first. The x86 and
arm64 VM kernels then apply every numbered patch in `vm/`. Every build ends
with the numbered patches in the selected architecture directory. The series stamp
includes directory names, patch names, and SHA-256 values, so a partially
applied or changed tree is rejected and must be re-extracted.

Kernel patch content remains under the kernel's GPL-2.0 license and is kept in
diff form under the repository's kernel-patch exception. First-party code
elsewhere uses the repository license.

## Common series

The common series owns the architecture-independent Harmony character device
and observation handles. The device allocates and bounds its shared pages in
the kernel; platform userspace interacts through the stable character-device
interfaces. Its coverage ioctl carries one SDK coverage exchange in a single
system call.

## VM series

The VM series applies only to the x86 and arm64 VM kernels. Its first patch
gives each time namespace a realtime offset that can change while tasks use it.
The
process supervisor starts every node in its own time namespace and changes
that offset to inject a per-node clock fault. CLOCK_REALTIME,
CLOCK_REALTIME_COARSE and CLOCK_TAI reads, `gettimeofday`, `time` and the vDSO
add the offset. Absolute realtime deadlines convert to host time when they are
armed. CLOCK_MONOTONIC and CLOCK_BOOTTIME keep their fixed namespace offsets,
and kernel-internal realtime uses such as file timestamps stay on host time.

The second patch adds the `harmony-once` device-mapper target, built in as
`DM_HARMONY_ONCE`. Its table is `<dev_path> <offset> <write|flush> <skip>`. It
remaps like `linear`, with `linear`'s `DM_TARGET_PASSES_INTEGRITY` and
`DM_TARGET_NOWAIT` features, passes the first `skip` requests of its class,
fails the next with `EIO` and passes every later one. Each submitted request
counts once. The target leaves `flush_bypasses_map` unset, so device mapper
sends a data write with `REQ_PREFLUSH` to it as an empty flush and then as the
data without `REQ_PREFLUSH`, and drops the empty flush's error when it
reissues the data. The target reads that flush's `dm_io` through the private
`dm-core.h` header, passes it uncounted, and counts the request at its data
stage. The write class is data writes without `REQ_FUA` or `REQ_META`, so
ext4's journal writes, which carry `REQ_META`, pass, and a preflush data write
without either flag counts as one write. The flush class is empty flushes
submitted on their own and data writes with `REQ_FUA`, so a jbd2 commit block,
which carries `REQ_PREFLUSH`, `REQ_FUA` and `REQ_META`, counts as one flush at
its data stage. Its status line reports the requests seen, the requests of the class seen
and the ordinal of the failed request, followed after the failure by that
request's operation and flags, first sector and length in sectors. The
supervisor loads it for a DiskFailOnce window
([disk faults](../../supervisor/README.md#disk-faults)), and
[`workloads/faults/tests/disk-fail-once`](../../../../workloads/faults/tests/disk-fail-once)
replays a failed write, a failed flush, a failed journal commit and a failed
write into a preallocated extent through it.

The third patch makes `shrink_dcache_parent()` sleep for one jiffy, under
either Harmony clock, each time its walk finds children that another task is
tearing down and none it can dispose of itself. The walk causes no exit, so
without the sleep virtual time stops and the scheduler never runs the task that
owns the teardown. The Harmony clocks exist only in the VM kernels, so the
patch lives in this series and leaves the UML kernels unchanged.

The UML trees lack the generic vDSO time-namespace support and node disks, so
they omit this series.

## Architecture series

The x86 series supplies the paravirtual clock, counter confinement and
emulation, syscall tick (skipped for the coverage ioctl), idle port, retry ticks, and x86-specific clock and trap plumbing.
Its KVM host-counter patch uses the outer VMM's intercepted TSC MSR for shared,
LAPIC, PMU and nested-VMX counter reads, and disables the optional VMX hardware
preemption timer by default. KVM hosting is compiled only in the nested-host
profile; the ordinary guest kernel continues to omit those paths.
The SVM boot extensions consume the frozen CPUID frequencies, accept the
empty type-1 PCI bus after its latch check and omit physical northbridge
initialization and FCH reset-status diagnostics. They require AMD KVM, AMD
identity, SVM and the Harmony clock;
ordinary guest configurations compile them out.
The KVM bitmap-drain extension invalidates the drained slot's shadow mappings
after automatic protection while the Harmony clock is active. This prevents
cached writable mappings from hiding later L2 writes on hosted Intel nesting.
It uses the existing KVM slot invalidation API, keeps RAM and the VM allocated,
and leaves manual-protection mode unchanged. The Nested Host job qualifies it
on the vendor its runner provides, VMX or SVM.

The arm64 series supplies the exit-count clock page, LSE-only atomic contract,
virtual clock event, fixed counter and cache topology, interrupt handling,
canonical state, counter trap switch, idle register, the syscall tick
that skips the coverage ioctl, and the retry ticks. Its IRQ-unmask fence
exits only while the clock page's `irq_pending` word says a due deadline waits
for the unmask.
The series moves alternative and unwind metadata after `__initdata_begin`, so
the pinned kernel maps those tables NX rather than leaving data within its
executable init-text range. The artifact scan uses the same linker boundaries.
With the Harmony clock, the kernel's virtual timer shutdown uses only the MMIO
clockevent, and the physical timer paths stop if reached. This removes all
architected timer control instructions from the shipped arm64 image so the
instruction scanner can reject them without exceptions.

Both series ring the execution tick where the kernel can retry without an
exit: once per request the device-mapper `error` target fails, and once per
page-allocation retry. A disk error window or an allocation that reclaim cannot
satisfy then still advances virtual time to the next timer deadline.

The um series applies after the common series to the separate User-mode Linux
source tree. It makes SECCOMP userspace the only UML mode, charges virtual
time per system call and clock read, carries `/dev/harmony` to the host over
an inherited socket, seeds the random pool from the boot command line,
emulates the x86 time-stamp counter, keeps host child-process signals out of
the guest, fixes the guest's physical memory layout, and lets the host capture
and restore the kernel while it waits for a bridge answer. Its pinned-auxv patch
refuses a child whose initial auxiliary vector differs from the admitted host
identity.

The um-arm64 series applies after the common series to the pinned arm64 UML
RFC tree. It carries the um series with counter emulation for the arm64
counter and its frequency register (the stub then waits without the RFC's
counter-bounded spin), two RFC build fixes (host headers that compile against current
glibc and a stub without a frame pointer), zeroed floating-point state for
every new guest program, a copy of the host platform name that outlives the
host stack, synchronous reaping of killed stubs, and the same early
auxiliary-vector check on arm64.

After a clock or trap patch changes, run the matching instruction reachability
scan. After any series change, run `test-patch-series.sh` and the platform
image checks. Generate a patch from a pristine extract of the pinned source;
preserve its explanatory preamble before the first diff header.
