# Harmony supervisor

`harmony-supervisor` is the platform-owned child-process supervisor installed
inside the OCI rootfs at `/usr/lib/harmony/supervisor`. It reads the one
canonical execution document from `/run/harmony/execution.json`. The launcher
does not accept command-line policy: a missing bundle runs the document's
command once, while a bundle path selects the same binary's structured node,
hook, readiness, and standing-window path.

Before starting children, the supervisor creates a delegated child below the
device-policy cgroup, enters a cgroup namespace rooted there, and replaces the
mounted view. It moves into the delegated cgroup's `runtime` leaf and enables
available controllers at its empty namespace root.
The writable cgroup mount exposes only this container's subtree, so nested
runtimes can create sibling cgroups without managing the outer guest hierarchy.

The supervisor owns its child process groups and reaps descendants in the PID
namespace. Every child receives the resolved uid, gid, and supplemental groups
from the execution document. The supervisor retains its own privilege for
platform device operations. `/dev/harmony` is accessed through the shared
`hypercall-doorbell::linux::DeviceTransport`; the supervisor has no raw MMIO
transport. Device errors fail execution rather than silently omitting a
requested process action.

An application exit marker is emitted only after the plain execution command has
started and returned. Malformed execution input, structured setup errors, and
spawn failures emit `HARMONY_OCI_SUPERVISOR_FAILURE` with the preserved
errno-derived code, so a failed spawn with code 127 remains distinct from an
application that actually exits 127.

Tracked node and hook children retain their exit status until their owning
`Child` consumes it. Orphan cleanup enumerates the supervising thread's other
children and reaps them individually, so a finished hook, workload, check, or
readiness probe cannot lose its status to the node reaper. The canonical
kernels require `CONFIG_PROC_CHILDREN` for this enumeration.

The `ready` command is checked before setup completes. After setup, every
supervised node start begins a recovery generation and launches the command as
an asynchronous child probe. Standing-window polling continues while the probe
runs, and a failed attempt is retried on the next tick. New hook requests remain
queued in request order until the current generation becomes ready; hooks that
were already running retain their results. The hooks-started register advances
only after a queued or immediate request successfully spawns. A bundle without
a readiness command launches hooks immediately.

Every child the supervisor starts receives `ANTITHESIS_OUTPUT_DIR=/run/antithesis`.
The supervisor links `/run/antithesis/sdk.jsonl` to `/dev/harmony` at startup
and again after the setup command, because setup may mount a fresh `/run`, so a
process that follows the Antithesis fallback SDK writes each JSON record
straight to the host. The driver attributes each record to its writer's process
id in the writer's PID namespace, which the supervisor shares with the children
it starts. Before launching nodes, the supervisor opens its own assertion sink
through that link and retains the descriptor. A child that later replaces the
link or its containing mount cannot divert the built-in node-exit assertion.
Child stdout is discarded; assertions travel only as SDK records.

The supervisor declares three built-in Always assertions. The first is
`workload node ends only by a fault the search injected`. A node that dies
while no kill, restart or event kill targets it, by a signal its own execution
raises (`SIGSEGV`, `SIGBUS`, `SIGABRT`, `SIGILL`, `SIGFPE`, `SIGTRAP` or
`SIGSYS`) or a nonzero exit status, violates it; the record's details name the
node and the exit. A death while a node start waits for the ready probe is
exempt only while recovery from an injected kill, restart, or event kill is
still pending. A later natural restart keeps that exemption until the current
readiness probe passes. A natural restart without pending fault recovery still
runs the ready probe and queues hooks, but a later independent crash remains a
violation.
The supervisor also checks the final child status after signaling a scheduled
kill or replacing a child. Its injected kills use `SIGKILL`, so a fatal signal
or nonzero exit status proves the child ended independently before the kill
took effect, even when that exit is reaped after the kill decision.

The exemption above lets a restarted node fail while the system is still
recovering, so a node that never recovers would go unreported. A second
built-in Always assertion covers that case:
`workload becomes ready within 30 seconds after faults end`. Once no fault
window is active and no injected fault is pending for 30 seconds of virtual
time, measured on the standing answer's moment rather than by counting polls, with a
fault replayed in one catch-up poll restarting the count at its end, a readiness generation that has still not passed its `ready` probe
violates it, once per generation. The 30 seconds count from the later of the
end of faults and the restart that last made a ready workload unready. A
restart long after faults end therefore gets its own 30 seconds, and a node
that keeps restarting before the probe passes keeps the earlier start. A node
that a kill or power-loss window left down counts as a fault still in effect:
both keep their node down until a later restart window, so the 30 seconds
start only once every node is meant to run.
A bundle's `heal` line names the hook that lifts the faults its other hooks
leave in force. In such a bundle every other hook is a cut, and each cut launch
counts as a fault still in effect until a heal hook launched after it exits
successfully, so a cluster still partitioned by a hook does not start the 30
seconds. A heal launched while a cut hook still runs never counts, because the cut can
install its fault after the heal; the heal that runs when the last cut window
closes does. Without a `heal` line, a hook counts only while its window is active.

The supervisor heals a cut when its window closes, as it restarts a killed node
when the kill window closes. When the last open cut window closes, it drops cut
requests still queued for readiness, waits for running cut hooks to exit, and
then runs the heal hook if a cut is still in force. The heal does not wait for
readiness, because a cut can be what keeps the workload unready. The supervisor
sees only standing windows and no end of faults, so window close is the
point it can act on, and each `Hook` action then holds its cut for its own
window. A shrunk input that keeps a cut and drops the heal action still heals.
The 30 seconds above start only after the heal succeeds. The details give
the generation and the quiet time in nanoseconds. A node that crash-loops after an injected kill, or a cluster that never
regains readiness after a restart, reports through this assertion.

The ready probe passes when any one node answers, so a cluster whose majority
recovered stays ready while one member is still stuck. The third built-in
assertion is the per-node form of the second:
`every workload node answers a pinned check read within 30 seconds after faults end or is still applying entries`.
It uses the same 30 second bound (ours), which follows the Antithesis practice
of checking recovery only once faults stop. Each check receives
`HARMONY_QUIET_NS`, the virtual time since faults last ended at the check's
start (`0` while a fault is in force), `HARMONY_RECOVERY_NS`, the bound, and
`HARMONY_CHECK_NODES`, the path of a file the check may write with one line per
node it reports, holding the node, a tab and the reason. The
supervisor removes the file before each check. When a check that started with
`HARMONY_FAULTS_IN_FORCE=0` exits successfully, no disturbance happened while it
ran, and at least 30 seconds have passed since faults ended, the supervisor
reports each listed node as a violation whose details give the node, the quiet
time in nanoseconds and the error. A check that does not write the file reports
nothing. A path that is not a regular file, or an earlier file the supervisor
cannot remove before the check, is logged and the check reports nothing, so a
workload that leaves something else there can neither stop the supervisor nor
make one check report another's nodes. The retry window starts when the
check begins its pinned reads, after its own setup, and lasts the longer of one
check timeout and the time left to 30 seconds by the quiet time passed at
spawn. An answer can therefore count up to one check timeout plus the check's
setup time after the 30 seconds. The
harness kit writes it only for an adapter that reports applied
indexes, retrying each pinned read until the bound has passed
and leaving out a node whose applied index still rises
(see `workloads/harness/README.md`).

After initial readiness, an optional `workload` command starts once and remains
independent of node recovery. An optional `check` command runs serially and
continuously. The supervisor publishes the checks-started register before it
spawns each check, and after a check exits successfully it publishes the run
number, the check's pid, and the disturbance-generation range the check
spanned. The host treats the Sometimes and Reachable assertions that pid passed
after that start as the check's evidence; a check that passed none leaves the
prior evidence intact. Process transitions and accepted instrumentation reports
advance the disturbance generation, which keeps stale pre-fault evidence
distinct from a check completed after recovery. Starting a cut hook and the heal that lifts it
also advance it. Each check receives its starting generation in
`HARMONY_DISTURBANCE_GENERATION`, allowing a stateful checker to invalidate
cached results without importing process-fault semantics. Each check also
receives `HARMONY_FAULTS_IN_FORCE`: `1` when, at the check's start, a fault
window is active, an injected fault is pending, a node is held down or a cut is
unhealed, and `0` otherwise. This is the condition that holds the recovery
clock, so a convergence check can wait for the same end of faults. Each tick
the faults-in-force register publishes that condition and the recovery-pending
register publishes whether a restarted workload has not yet passed its ready
probe. The fault-free-checks-started and fault-free-checks-finished registers
count the checks that started with `HARMONY_FAULTS_IN_FORCE=0` and the ones of
those that exited successfully, so the host can tell how many checks in an
execution ran the comparisons a check skips under faults. The
fault-free-check-passed register holds the ordinal, among those checks, of the
latest one that exited successfully, so the host can tell whether a check that
started after a given moment has passed even when an earlier one failed.

Instrumented nodes receive a pair of inherited event descriptors. The generic
control and report frames live in `process-proto`; the supervisor acknowledges
runtime readiness, orders arms and disarms, and only credits an event kill when
its report matches the acknowledged rarity and window-start identity. A report
that arrives before its arm acknowledgement has been fully read stays buffered
until that acknowledgement is available. While a
park is in effect, each tick's status reply gives its fire count and whether a
thread is held. The runtime acknowledges a disarm at once, and the park stays
in effect until a status reply shows it neither armed nor holding a thread.
The event-park-held register has one bit per node with a held thread, and the
event-kill-armed register has one bit per live node with an acknowledged event
kill that has not fired. A node's held bit clears at a status reply without a
held thread or when the node dies or restarts. A paused node answers no status,
so its held bit keeps its last value until the node continues. When
multiple event-kill windows overlap for one node, a reported kill advances the
supervisor to the next unfired window identity. Outstanding windows, commands,
arms, and a reported kill awaiting observed child death contribute to the
pending-fault fence. A protocol failure while work is outstanding marks the
execution as an infrastructure failure. A kill or restart retires the node's
channel before it signals the process. The killed process can close its
descriptors before the supervisor reaps it, so a retired channel ignores a
closed transport. A node that exits on its own also closes its descriptors
before it can be reaped, and its exit can take many ticks, for example while the
kernel releases a file system held by the node's mount namespace. A closed
transport therefore stays pending while the node's process is exiting or is a
zombie, as `/proc/<pid>/stat` reports it. The closure is an infrastructure
failure only when the process is still running a tick after it.

Each tick, a ready channel with nothing in flight also asks its runtime for
edge-coverage status. The supervisor adds each node's new bucket crossings and
digest change to the edge-crossings and edge-digest registers. These are
coverage evidence only: they do not advance the disturbance generation or the
pending-fault fence.

A process window addressed to node `EVERY_NODE` (`u16::MAX`) applies its
kill, pause, restart or power loss to every node at once.

A clock window shifts one node's wall clock. When the guest kernel has time
namespaces, the supervisor starts every node in its own time namespace. Each
tick it computes the window's offset plus its rate in parts per million times
the guest time since the window start, and writes any change to
`/proc/PID/timens_offsets` as a `realtime` offset. The offset returns to zero
when the window ends. A node that starts during a window gets the offset in
effect at its start edge before it executes, even when the supervisor replays
later edges in the same poll. The supervisor never moves a node's clock before
the epoch. A clock window for `EVERY_NODE` with a nonzero spread scales the
offset and rate for each node by a factor in [-1, 1] derived from the spread
and the node index. Start and end of a clock window advance the disturbance
generation, and an active clock window counts toward the pending-fault fence.
A clock window on a kernel without time namespaces is an infrastructure
failure. Hooks, the workload and the check stay on guest time.

Each standing poll sends the moment of the previous answer
(`encode_standing_question` in `process-proto`). The host answers with the
windows open at the new moment and the windows that closed after the previous
one. The supervisor ([`Standing::steps`](src/reconcile.rs)) then takes every
window start and end between the two moments in time order and applies the
changes at each one as a separate poll would. A slow loop iteration, such as a
power loss that rebuilds a disk for two seconds of guest time, therefore drops
no window: a restart, a kill or another node's fault that opened and closed
meanwhile takes effect in order when the loop returns. Such a window lasts only
as long as the supervisor takes to apply the changes after it. The first poll
has no previous moment and sees only the open windows. The actions depend only
on the answers and the poll moments, so the same execution repeats them.

The faults workload owns the semantic fault policy and composes its optional C
instrumentation runtime with `libvoidstar`. The supervisor consumes only the
generic process actions and event protocol and does not depend on that workload.

`bundle`, `disk`, `page`, `reconcile`, `recovery`, and `supervise` are portable library
modules. Linux block-device wiring lives in the Linux-only `blockdev` module,
and process wiring is isolated to the binary. The
standalone crate can be checked on a development host with:

```sh
cargo test --manifest-path consonance/harmony-linux/supervisor/Cargo.toml
cargo clippy --manifest-path consonance/harmony-linux/supervisor/Cargo.toml --all-targets -- -D warnings
```

Miri covers the portable parsing, reconciliation, write-log replay and park
page protocol modules; the park page's `memfd` mapping test runs natively.
The device-mapper and block-device ioctls in `blockdev` need a guest kernel and
run only in guest executions. Process integration
tests run natively: Miri cannot execute the credential, spawn, and wait syscalls.
The native suite checks process-group isolation, descendant cleanup, and readiness
probes alongside running nodes; the OCI fixture checks guest credentials. Linux
event-channel socket regressions run natively because the pinned Miri interpreter
does not support their nonblocking ioctl. Descriptor duplication and ownership
remain covered under Miri.

## Parked pause

A parked pause (ours) is a pause followed by a park on the same node that
counts from the resume. The host sends it as two standing windows: the pause,
and an event-park window with the at-resume flag that is open when the pause
closes. An at-resume park is never armed over the event channel, at its
window's start or at a node restart. When a pause closes while an at-resume
park window is open on that node, including one that opens at the same step,
the supervisor emits `ContParked`: it writes the park record to the node's
park page and then sends `SIGCONT`. At the park window's end, if it wrote that
record, it emits `ClearParked`, which writes a record with zero edges to the
page; a restart drops the park with the process and its page. The page is the
only way an at-resume park ends. A disarm on the event channel can sit unread
in a stopped node's socket until after the next resume, by which time the page
can hold the next parked pause's record, so the runtime ignores a channel
disarm while its park came from the page.

The page exists only when the bundle has a `park-page` line, which takes no
words and appears at most once. With it, every node start creates a one-page
`memfd` (`page::PageMapping`), passes it in `HARMONY_EVENT_PAGE_FD`, and keeps
the mapping for the life of that process. Before the node starts, the
supervisor seals the `memfd` against shrinking, growing, `write` calls, new
writable mappings and further seals (`F_SEAL_FUTURE_WRITE` with the rest), so
the node's copy of the descriptor can only map the page for reading, while the
supervisor's own writable mapping, made before the seals, keeps working. A
node without the line runs the event protocol alone, with no page. An at-resume park that reaches a node
without a page fails the run. The write order (odd generation, fields, then the
next even generation with release ordering) and the matching read live in
`page::ParkPage` over plain atomics, so Miri runs a concurrent writer and
reader over ordinary memory; the mapping is a thin Linux wrapper. The runtime
side, and why the first visit after the resume counts, are in
`workloads/faults/runtime/README.md`.

Right after each spawn, before any record, the supervisor writes the node's pid
into the page's sixth word. The runtime arms a record only in the process with
that pid, so a node whose instrumented process is not the spawned process, such
as a wrapper that forks the server instead of `exec`ing it, never adopts a
record, and its parked pauses run as plain pauses. The runtime compares bare
pid numbers, so a server in its own pid namespace whose pid there equals the
spawned pid does adopt the record. A node chain that `exec`s through to its
server keeps the pid.

`ContParked` writes the record only once the node has stopped. A
process-directed `SIGSTOP` marks one thread, and the node's other threads can
run user code until the group stop takes effect, so a record written earlier
could reach a thread that is still running. `process::await_child_stop` calls
`waitid(P_PID, WSTOPPED | WEXITED | WNOHANG | WNOWAIT)` on the node's pid up to
51 times, sleeping 1 ms with `std::thread::sleep` between calls, so it waits
50 ms at most. The kernel reports the stop once every thread of the process has
stopped, and `WNOWAIT` leaves the state waitable, so the supervisor's own
reaping is unchanged. If the node has stopped, the supervisor writes the
record and then sends `SIGCONT`. If it is still running after the last call,
or has exited, the supervisor sends `SIGCONT` without a record, and the pause
runs as a plain pause.

The sleeps are `nanosleep` calls, which Linux measures on the guest's
monotonic clock, the same clock the poll loop's 10 ms tick sleeps on. In a
Consonance guest that clock is virtual time (`docs/DETERMINISM.md`): it
advances at normalized machine events, never from host wall time, and a timer
fires at the first event boundary that reaches its deadline. A replay of an
execution runs the same guest events with the same deadlines, so each `waitid`
call sees the same node state, and the wait ends at the same call with the
same result.

After the write the supervisor treats the park as in effect, as it does after a
command arm. The park status reply carries the page generation the runtime has
adopted, and the supervisor ignores a reply that shows the park neither armed
nor holding until that generation reaches the one it wrote, so a status reply
sent before the resume cannot end the park. The same check applies to a clear:
the park stays in effect until a reply has seen the clearing record and shows
the park neither armed nor holding. The reply also carries the last generation
that armed a park in the node and whether that park fired; a reply counts for
the parked pause only when that generation is the one the supervisor wrote, so
an earlier pause's fire is never credited to a later one.

Each parked pause ends with one SDK line from the supervisor,
`{"harmony_parked_pause":{"node":N,"outcome":"O"}}`, written to the same
`sdk.jsonl` sink as the node exit record, at the end of the poll in which the
outcome is known. The outcomes are:

- `fired`: the park adopted from the record fired.
- `expired`: the runtime armed the record and the park ended without firing.
- `unadopted`: the record was written and no reply ever showed it armed, as
  for a node whose process is not the spawned pid.
- `cleared_in_batch`: the clearing record was written in the same poll as the
  park record, so the park window ended at the resume.
- `not_stopped`: the node had not stopped within the wait, and no record was
  written.
- `not_running`: the node had exited or had no process, and no record was
  written.
- `retired`: the supervisor stopped following the park before it ended,
  because the node was restarted or killed or its event channel failed, and no
  reply had shown it fired.

The precedence is `fired`, then `cleared_in_batch`, then `expired`, then
`unadopted`. A later record on the same node ends the earlier park with its
outcome. A parked pause still open when the execution stops writes no line.
The faults host keeps these lines with the observation in which they arrived
and counts them by outcome in the archive report's `parked_pauses` map
(`workloads/faults/README.md`).

## Role pause

A bundle line `role <command...>` names a command that prints the name of one
node, such as the node that leads. It appears at most once. A standing pause
window whose target is the reserved node id `ROLE_NODE` (`u16::MAX - 1`) is a
role pause (ours): the node is resolved inside the guest when the window
opens, by running that command, and the pause goes to the node it names.
`role::RoleWindows` holds each role pause's answer, keyed by the pause
window's start, and rewrites the standing answer before `Supervisor::poll`
sees it, so the reconciler only ever sees node indices. A role pause window can
be longer than the pause length it carries: the host opens it a lead ahead of
the drawn pause so the answer can arrive first. A resolved pause starts at the
later of its window's end minus that length and the moment of the poll that
resolved it, so an answer inside the lead leaves the drawn length intact and
catch-up steps across earlier edges see no pause. It ends where the standing
answer now ends it, so an `EndFaults` that shortens it keeps its answer. An at-resume park
window on `ROLE_NODE` follows the one pause whose drawn end is where the park
starts, so a parked pause parks the node it paused even after leadership has
moved.

The command starts in the first poll whose moment lies inside the pause window,
with its stdout sent to an unnamed temporary file in `/run/harmony/supervisor`,
and runs in its own process group. Its exit is read before each standing poll,
so an answer counts only when the command had exited before a poll whose moment
is still inside the window. An answer that arrives after the lead shortens the
pause by the time past it. When the answer is taken, or the
window ends or leaves the standing answer first, the command's whole process
group and the command itself are killed, so no helper in its group outlives its
pause. The first line of its output names the node: it must end within the first
4 KiB, be valid UTF-8 and, trimmed, be a node name the bundle declares. When the
command does not start, exits nonzero, prints no declared name, is still running
when the window ends, or the bundle has no `role` line, the role pause is
unresolved: its pause and park windows are dropped, so the action runs as a wait
of the same length. A role pause whose window has ended before any poll could
ask is unresolved too, and one command runs at a time, so a role pause that
opens while another is being resolved waits for it. A park that two role pauses
could own, including one whose pause ended before any poll saw it, is dropped.
Each role pause writes one SDK line when it resolves,
`{"harmony_role_pause":{"node":N}}`, or `{"harmony_role_pause":{"node":null}}`
when it is unresolved. The command runs in the deterministic guest, so a replay
asks the same nodes at the same virtual times, gets the same answers, and
resolves the same node or the same no-op.

## Node disks

A bundle line `disk <node> <path> <size> [checksummed]` gives the named node
its own ext4 filesystem mounted at `path`. The supervisor accepts the optional
`checksummed` flag and ignores it; the faults search reads it to decide which
disks draw corruption faults. Sizes take a `K`, `M` or `G` suffix and must be
whole 4 KiB pages from `16M` through `1G`; a bundle has at most five disks. The
supervisor builds each disk before the setup command runs:

1. Three guest RAM disks (`brd`, 1 GiB each, pages allocated on write) hold the
   data, the write log, and the replay base. The guest kernels set
   `CONFIG_BLK_DEV_RAM_COUNT=16` and `CONFIG_BLK_DEV_RAM_SIZE=1048576`.
2. A `dm-log-writes` device named `harmony-log-<node>-<generation>` writes
   through to the data disk and logs every completed write, flush, FUA write and
   discard, with the flags of each. The kernel logs FUA writes and marks when
   they complete, and holds a copy of every other write until the next flush,
   which logs the held writes in completion order ahead of itself. A kernel
   thread writes queued entries to the log in order. When the target is torn
   down, it queues the held writes ahead of every entry not yet written, then
   its end mark.
3. A linear device named `harmony-disk-<node>-<generation>` maps the whole log
   device. The filesystem lives on this device, and disk fault windows swap its
   table.
4. The image's `mkfs.ext4` formats it with the execution uid and gid as root
   owner. The supervisor mounts it with shared propagation, removes
   `lost+found`, syncs, and adds a `harmony-formatted` mark to the log.

A power-loss window (`PowerLoss { choice }` in `process-proto`) kills its node
as a kill window does and keeps it down until a later restart window. It then
cuts the disk:

1. It suspends the log device without flushing or freezing the filesystem,
   so no write reaches the log after the moment of the cut, and waits for a
   compaction's fold still running on that disk. It then adds a
   `harmony-drain` mark to the log and waits until the entry headers,
   followed from the start of the log, end at that mark in the last allocated
   sector. No entry is then still queued when the target is torn down. It
   then swaps an `error` table under the log device and then under the
   disk device. Unwritten page cache never reaches the data disk, and the old
   `dm-log-writes` target writes its end mark.
2. It detaches the mount and requests deferred device removals, so other
   nodes' mount namespaces can let go of the old filesystem later.
3. It reads the log ([`disk`](src/disk.rs)) and drops the drain mark. Every
   write before the last flush and every FUA write is kept. Of the other writes
   after that flush, a prefix in log order is kept: its length is the choice,
   mixed with the node index, modulo the number of such writes plus one. A
   choice of zero keeps none.
4. It applies the kept writes to the replay base, which then holds the disk as
   it would be after the power cut, and copies the base back over every range a
   dropped write touched. The data disk then equals the base.
5. It zeroes and discards the log, attaches new devices under the next
   generation's names, and remounts. ext4 replays its journal on mount.

Every 100 poll ticks the supervisor reads the status of each disk's
`dm-log-writes` device. A poll tick sleeps 10 ms of guest time and then does
its work, so the checks are at least a guest second apart; with three database
nodes they were about 4 guest seconds apart.
When a disk with no error, stall or fail-once window open has logged 64 MiB or more, the
supervisor compacts its log:

1. It suspends the disk device without flushing, so no write is in flight,
   waits for the drain mark as a cut does, and swaps a linear table onto the
   data disk under the log device. The old `dm-log-writes` target logs the
   writes waiting for a flush and its end mark.
2. It copies the log into its own memory in 1 MiB reads up to the end mark,
   discarding each range of the log RAM disk once copied, loads a new
   `dm-log-writes` table and resumes the disk. The disk is suspended only for
   these steps.
3. A thread of its own folds the copy: it applies to the replay base every
   entry up to the last flush and the FUA writes and marks after it, keeps the
   writes still waiting for a flush and their data, drops the end mark, and
   keeps the extents of the applied plain writes after the format mark for
   corruption draws. The poll loop goes on meanwhile, and other disks fold in
   their own threads. A cut on that disk waits for the fold with the log
   device suspended. If the new log reaches 64 MiB before the fold ends, the
   next compaction suspends the disk and waits for the fold before it waits
   for the drain mark, so a workload that logs faster than the supervisor
   folds is held back.

The supervisor checks the logs after it applies a tick's actions, so a cut
never waits for a fold that started in the same tick. It logs a compaction at
the first check after the fold ends, or, when a cut waited for
the fold, at the first check after that cut; an execution that ends first does
not log it. A fold that fails ends the execution with an infrastructure error
when the supervisor collects it, at a check or at a cut.

Waiting for a drain mark and reading a log walk the entry headers through 1
MiB reads. The drain check reads the drain mark directly, then walks the
headers only once the mark is in the last allocated sector, so every read of
the walk comes after the kernel logged the entries before the mark.

A later cut or compaction puts the kept writes after the new log's FUA writes
and marks that come before its first flush or first other write, where the
kernel would have logged them in one log. A power loss, a remount or a
corruption draw then sees the entries one uncompacted log would hold, in the
same order, and reaches the same disk bytes, kept prefix and flipped bit.

A log that fills its RAM disk stops logging and has no end mark; the supervisor
reports that as an infrastructure error at the next cut or compaction. A
power-loss window for a node without a disk acts as a kill. Every disk and log
page lives in guest memory. Each disk can cost its size for the data disk, its
size for the replay base, the log, the writes since the last flush, and 16
bytes of supervisor memory for each plain write applied by a compaction since
the format mark or the last cut. The kernel holds the writes since the last
flush; after a compaction the supervisor holds those that were waiting. While a
fold runs, the supervisor holds the copied log in place of the log RAM disk,
and the new log fills beside it; a disk has at most one fold running. Each
waiting write the fold keeps is held twice: once in the copied log or the
supervisor's previous copy, and once in the new copy.

The log holds what was logged since the last cut or compaction. The supervisor
bounds one part of it: once it starts polling, it compacts a disk with no error,
stall or fail-once window open as soon as a check finds 64 MiB or more allocated in the
log. The rest depends on the workload, and the supervisor does not bound it:
everything logged before polling starts (the setup command and node startup),
what the kernel queues for the log between the last check below 64 MiB and the
teardown (a flush queues every write held for it), the writes still waiting for
a flush that the teardown logs, and everything logged while a stall window is
open. Raise the guest RAM (`ram_mib`) to match.
A guest that runs out of memory ends the execution: the supervisor reads the
`oom_kill` counter in `/proc/vmstat` whenever a node exits and every 100 poll
ticks, and reports the first kernel OOM kill as an infrastructure error. A
structured supervisor sets its own `oom_score_adj` to -1000 and that of every
process it starts back to 0, so the OOM killer picks another process, never the
supervisor, which holds the copied logs while folds run. The guest
kernels charge one execution tick for each page-allocation retry, so an
allocation that reclaim cannot satisfy still lets timers fire and the OOM
killer run. The OCI runtime allows the container every block device and
`/dev/mapper/control`; the supervisor creates the device nodes itself.

### Disk faults

Four more windows act on a node's disk:

- A disk error window (`DiskError`) loads an `error` table. Every read, write
  and flush fails with `EIO` until the window closes and the linear table
  returns. The error target fails a request inside the guest without an exit,
  so the guest kernels charge one execution tick (100 us of virtual time) for
  each request it fails. A task that retries a failed read without bound, as a
  page fault under `MAP_POPULATE` does, then still reaches its timer deadlines,
  and the window closes on time. When a journal write fails, ext4 aborts the
  journal and marks the filesystem read-only. The 6.18 kernels set ext4's emergency read-only flag,
  which leaves `ST_RDONLY` clear in `statvfs` and shows as `emergency_ro` in
  the superblock options of `/proc/self/mountinfo`, so the supervisor checks
  both. ext4 may notice an aborted journal only at a later write, so when the
  window closes the supervisor also opens the mount and calls `syncfs`, which
  fails with `EIO` on an aborted journal. If the sync fails with `EIO` or
  `EROFS`, or the filesystem is read-only, the supervisor treats the close as
  a host reboot after a transient disk fault. A filesystem that syncs cleanly
  keeps running, so the error stays transient. It kills the node if it still runs and cuts the disk as a corruption
  does, keeping every logged write and flipping no bit. It then remounts the
  disk and starts the node as a restart after a fault. Writes that failed
  during the window stay lost, as unwritten page cache is lost in a reboot.
  Before each start of a node whose disk had a fault, the supervisor checks the
  read-only signals again and remounts a read-only filesystem the same way.
- A disk stall window (`DiskStall { hold_nanos }`) loads a `dm-delay` table
  that holds every request for the window's length, at least 50 ms. dm-delay
  serves shorter delays from a polling kernel thread instead of a timer. When the window closes, the
  linear table returns and dm-delay submits the held requests at once. Before
  the supervisor starts a node again, it releases the held requests so the
  old process can exit.
- A disk corruption window (`DiskCorrupt { choice }`) acts as a restart window:
  the node is killed when it opens and started when it closes. In between, the
  supervisor syncs the filesystem, cuts the disk as a power loss does but keeps
  every logged write, and flips one bit in the data disk and the replay base.
  The bit lies in a plain write logged after the format mark or the last cut: a
  write with no flush, FUA, discard or metadata flag. ext4 tags its journal
  writes as metadata, so the bit lands in file data or in metadata written back
  in place. The choice, mixed with the node index, picks the write, the sector
  within it, the byte and the bit. If the disk then fails to mount, the
  supervisor formats a new filesystem on it and logs the mount error.
- A fail-once window (`DiskFailOnce { choice }`) loads a `harmony-once` table,
  a target from the guest kernel's
  [VM patch series](../linux/patches/README.md). It maps the disk as the linear
  table does and counts the requests of one class from the moment it loads:
  plain writes, which are data writes with neither the FUA nor the metadata
  flag, or flushes, which are empty flushes and data writes with the FUA flag.
  Each submitted request counts once. Device mapper splits a data write with
  the preflush flag into an empty flush, whose error it drops, and the data
  without the flag; the target passes that empty flush uncounted and counts
  the data, so a jbd2 commit block is one flush, logged as `WRITE|FUA|META`,
  and a preflush data write without FUA or metadata is one plain write. If the
  device is suspended between the two stages, the data goes through the next
  table, so the outgoing table misses that request in its total. ext4
  tags its journal writes as metadata, so the write class fails file data or
  metadata written back in place. The target passes the first K requests of the class,
  fails the next with `EIO`, and passes every later request, so the page cache
  keeps the data of a failed write and the node keeps running.
  `DiskFailure::from_choice` in `process-proto` decodes the choice: the top bit
  picks flushes over plain writes, bits 60 to 62 hold an exponent e, and K is
  2^e - 1 plus the low e bits of the choice, so K runs from 0 through 254 with
  each exponent equally likely. Whenever a `harmony-once` table leaves, at the
  window's close or when a power loss, corruption or remount inside the window
  reloads it, the supervisor suspends the device, reads the target's status,
  and logs the outcome before it loads the next table:
  `node N fail-once disk failed request 5, the 1st plain write: WRITE sector
  2048 for 8 sectors; 12 requests since the table loaded, 3 of them plain
  writes`, or `failed no request, since the 2nd flush never came` when the
  class never reached K + 1 requests. The request number counts every request
  the table saw, and the operation lists its preflush, FUA and metadata flags.
  A reloaded table counts again from zero, so a window can fail one request
  per table load. jbd2 only marks its journal aborted when a commit fails, and
  ext4 turns that into a read-only filesystem at the next journal handle
  start, which `syncfs` does not make. So the close first sets the change time
  of the mount's root, keeping its access and modification times, which starts
  a handle on the root's own inode and creates nothing on the node's disk; the
  inode update adds one journal write to the disk's write log. It
  then calls `syncfs` and ignores its result, because `syncfs` reports the
  failed write's error to the supervisor's descriptor whether or not the node
  has already seen it, and treats the close as a host reboot only when the
  filesystem is read-only or shut down.

When disk windows overlap, the disk loads the error table while an error
window is open, then the fail-once table, then the stall table. Once an error
or stall window has opened, the close that returns the linear table checks the
sync result as an error window's close does, even when a fail-once window
closes last. A power loss or corruption remounts the disk with the linear table
and then loads the table of any open disk window. After an error, stall or
corruption window, the supervisor does not report the node exiting on its own
for the rest of the execution, because a node may stop on purpose when its disk
fails. A fail-once window excuses an exit from its opening until the first poll
tick after its close, since the supervisor processes the deaths it reaps before
it ends an excuse. If a table of the window failed a request and no power loss,
corruption or remount replaced it, the error can wait in the page cache and
reach the node at a later `fsync`. The supervisor decides the excuse in the
step where that table leaves the mounted disk, and the poll loop hands it each
report from such a replacement in order; a report with no table leave, or a
table leave with no report by the end of the poll, stops the run with an error.
If the node restarts in or after that step, the restarted node is excused until
the first poll tick at which no readiness probe is pending. Otherwise the
node's next exit is excused whenever it comes, and that excuse ends the same
way after the node next restarts, for any cause. A restart inside the window
after the failed request is treated like one before it, so the new process's
next exit is excused until it restarts and is ready. A process restarted after
the failure that opens the file before any process has seen the kept error can
get `EIO` from its first `fsync` after it is ready, and that exit is reported.
A power loss, corruption or remount unmounts the filesystem and drops the page
cache with any kept error, so it ends the excuse, and a table it replaces
leaves none; a table loaded after it, even later in the same poll, can still
leave an excuse. A window that failed no request excuses no later exit. A node
that exits during an error, stall or fail-once window stays down until the
window closes, then restarts after a fault. For a node without a disk, error,
stall and fail-once windows do nothing and a corruption window only restarts
the node.

Six Sometimes assertions tell a search that a fail-once window had an effect.
When a fail-once report names a failed request, the supervisor writes
`disk: a fail-once window failed a plain write` or
`disk: a fail-once window failed a flush`, by the window's class, in the step
where it logs the report; the details give the node, the request's number, its
operation, first sector and length. This includes a report from a power loss,
corruption or remount, although such a report arms no excuse. A report that
failed no request writes nothing. The third assertion,
`disk: a node exited after a fail-once request failed`, marks a node that
ended on its own, not by an injected kill, restart, power loss, corruption or
event kill, after its table failed a request. The supervisor learns of the
failure only when the table leaves, so a node that ended while the table was
in place is written with that table's report, with `inside_window` true in the
details. Such a record does not say whether the node ended before or after the
failed request, because the report gives no time for the failure. A table cut by a power loss, corruption or remount carries no such
exit. A node that ends later while a failed request excuses its exit is
written in the poll that reaps it, with `inside_window` false. Each exit
writes at most one record. The supervisor writes these records only when they
pass and declares none at startup, so a run without a failed request carries
none of them.

Three more come from the guest kernel's log, because whether a failed write
loses data depends on filesystem state that neither the report nor the search
sees, and ext4 says so in its log when it does. When the supervisor builds the
disks it opens `/dev/kmsg` without blocking and starts at the log's end, so
nothing logged before then counts ([`kernel_log`](src/kernel_log.rs)). When a
`harmony-once` table loads, the supervisor reads the log up to its end and then
watches the disk's device-mapper device under its kernel name, `dm-` and the
device's minor number, which it learns when it creates the device. A table
swap keeps the device and its name, and the device created after a power loss,
corruption or remount gets a new watch with its own name. When the table
leaves, the supervisor reads the log again while the device is suspended; the
messages read since the watch started that name the watched device count for
its node. A power loss, corruption or remount ends the watch before it cuts the
disk, so the errors from the cut itself never count. Each read takes at most
4096 records and then skips to the end of the log, and a read that finds older
records overwritten continues at the oldest record the kernel still holds. A
record counts only when its header carries the kernel facility, a prefix value
below 8, so a line a guest process writes to `/dev/kmsg` never counts. A
message counts by its fixed text and its device name alone:

- `EXT4-fs (dm-N): failed to convert unwritten extents to written extents`,
  which ext4 logs when a write into an unwritten extent fails. The extent stays
  unwritten, so once the page cache drops the page, as a power loss does, the
  block reads back as zeros although the node may have synced later data in
  the same file. It writes
  `disk: a fail-once window left an unwritten extent the filesystem could not convert`.
- `Buffer I/O error on dev dm-N, logical block B, lost async page write` or
  `lost sync page write`, which the kernel logs when a buffered write of a
  block device page, usually filesystem metadata, fails and is dropped. It
  writes `disk: a fail-once window lost a buffered page write`.
- `Aborting journal on device dm-N-I.`, where I is the journal's inode, which
  jbd2 logs when a journal write fails. It writes
  `disk: a fail-once window aborted the filesystem journal`.

The supervisor writes each class at most once per report, in the step where it
logs the report, and only when the report names a failed request; the logged
report names the classes it saw. The details give only the node, so per-run
values such as inode and block numbers never reach the record. ext4 lets
through ten messages per filesystem in five seconds, and the buffer cache ten
buffer error messages of any kind in five seconds, read errors included, and a
message they suppress does not count. ext4 converts unwritten extents on a
kernel work queue after the write completes, so a failure just before a table
leaves can log its message after that table's last read. That message does not
count for its own window, and when the node's next fail-once window is open by
then, it counts for that window. The messages are specific to the
filesystem: the first needs ext4 with delayed allocation or preallocated
extents, and a filesystem that loses such a write without saying so leaves
these assertions silent.

A power loss, corruption or read-only remount runs inside the supervisor's
poll loop and takes from about 200 ms to a few seconds of guest time, growing
with the log. Windows
that open and close in that time take effect in order when it ends, as the
standing poll description above explains.

## Node logs

A bundle line `log <node> <path>` names a log file the named node writes. The
path is absolute and may be a glob. The supervisor checks the node and the path
and otherwise ignores the line. `harmony explain` reads these paths, and the
`disk` paths as data directories, when its own settings name none.

## Investigation terminal

The supervisor polls the process-proto debug namespace alongside standing policy.
When enabled by the host, it runs a shell or uploaded script on a guest PTY with
the workload environment, credentials and working directory. The image supplies
`/bin/sh`. The helper creates a session and controlling terminal, preserving job
control and terminal signals. Input is acknowledged once; output and status are
SDK events. Ordinary execution replies with no debug command. The terminal, its
children and filesystem changes live entirely in guest memory and snapshots.
The host saves the post-session snapshot rather than replaying interactive input.

The shell helper resets inherited terminal signal dispositions before exec;
otherwise the background runtime launcher can leave child commands ignoring
Ctrl-C. Linux unit and CLI PTY tests exercise this path. Miri does not model the
`signal` syscall; the syscall test is excluded there, while terminal buffer and
protocol tests remain interpreter tests.
