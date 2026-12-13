<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# Fault workload runtime

This directory contains the instrumentation runtime composed into fault
workload binaries. It owns the event-kill and event-park protocol, including
command validation, the report hello, kill rarity matching, the park edge
count, and the report-before-signal rule. `fault_runtime_shim.c` connects that runtime to the
generic `harmony_instrumentation_event` hook supplied by `libvoidstar.so`.

Build and run its portable protocol test with:

```sh
make -C workloads/faults/runtime check
```

The resulting `build/libvoidstar.so` is a composed shared library containing
the generic ABI source, the runtime, and its shim. Fault image builds install
this composed library at `/usr/lib/libvoidstar.so` for every instrumented
workload; the composition is fixed by the image recipe and has no workload
switch. A process without the event file descriptor environment remains
inactive, while the host agent still receives the normal coverage and SDK
behavior.

The agent waits for the runtime's 16-byte hello before sending event commands.
Commands use five little-endian `u64` words in a 40-byte frame. The runtime
writes the acknowledgement while holding the callback lock, so an armed
callback cannot fire before its acknowledgement has entered the channel. A
callback made while its own thread holds that lock or is starting the runtime,
for example from an instrumented signal handler that interrupts the
acknowledgement write, returns without counting. Kill reports
use a 16-byte rarity/site frame and are sent before the requested signal. A
report write failure leaves the caller alive, so the agent cannot credit an
injection without runtime acknowledgement.

An armed park counts instrumented edges across every thread of the process
and holds the thread whose edge brings the count to `k`, where `k` is from 1
through `1 << 24`. Each edge counts one over its site's visit count, including
this visit, so the first visit to a site counts 1 and the hundredth counts
1/100. A site visited at a steady rate therefore draws parks at the same rate
as any other active site, and code that runs once per operation competes with
the loops inside that operation. The count is kept in units of 2^-20, so a
visit to a site past its millionth visit counts 2^-20. A park command's fourth
and fifth words give an optional target: a half-open range of module offsets,
with `(0, 0)` for none. With a target, only edges whose site falls in the range
count toward `k`, and an empty range makes the command invalid. A park armed
by the command keeps the visit share, except under a target one offset wide,
where each visit counts one. A park adopted from the park page,
described below, counts from its arming instead: each counted edge counts one
whatever its site's visit count, so the `k`-th counted edge after the resume is
held. Before the hold the runtime writes one JSON line through `fuzz_json_data`:
`{"harmony_park":{"site":S,"edges":K}}`. When the instrumentation passes a
code address, the site is that address's offset into the loaded module that
contains it, so parks in different processes of one executable share site
values and `addr2line` maps them to source lines. Any other site value, such
as a trace-pc-guard index, is reported unchanged. On Linux the control thread
lists the loaded modules with `dl_iterate_phdr` when it starts and before each
command that follows a load or unload. It appends new segments to a fixed list
of 4,096, and callbacks search that list newest first without a lock. Callbacks
never take the loader lock, so a thread holding it cannot deadlock with an
instrumented thread. A park in a module loaded since the last command, or on
another system, reports its address unchanged. A pending kill takes
priority over a park on the same edge.

On Linux on x86_64 and arm64, a park also records whether the held thread,
once released, reads shared memory that another process changed during the
hold. Before the hold, the runtime copies every `rw-s` mapping listed in
`/proc/self/maps`, up to 16 mappings and 1 MiB in total. Another thread can
unmap, shrink, replace or change the protection of a mapping while the parked
thread sleeps or after it is released, so the runtime decides page by page
whether a recorded page is still the one it copied. A page is still recorded
when the line of `/proc/self/maps` that contains it is shared, names the same
device and inode, and maps the page at the same file offset as when it was
copied. After the hold the line must be `rw-s`; during the watch, `---s` also
counts, since the watch itself sets that protection. Any other protection on
the line means the program changed it. A page that is no longer recorded is
dropped. The rule runs on the parked thread, outside the signal handler: in
the comparison after the hold, when an edge removes access again, and when the
watch ends. If `/proc/self/maps` cannot be opened, or a read fails partway
through it, the comparison drops every page, the re-protection at an edge
releases every page it would have protected, and the end of the watch treats
every page as still recorded. The runtime compares each still-recorded page
with its copy and removes all access to the pages that changed, up to 256
pages, then installs a `SIGSEGV` handler with `SA_ONSTACK`, so it runs on the
thread's signal stack where Go requires it. A dropped page reports nothing:
its changed bytes do not count as changes, and a hold whose changed pages are
all dropped is not watched. Two mappings that share an inode and offset, such
as an io_uring ring unmapped and mapped again at the same address, pass the
identity check, so differences between them count as changes.

The handler acts on any fault, from any thread, at an address inside a page
the watch protected. It restores read and write access to that page and
returns, so the access runs again. If restoring access fails, as it does for a
page that was unmapped, the fault goes to the handler that was installed
before the watch. The handler reads no file and does not apply the per-page
rule, so a page that the program made read-only during the watch becomes
writable again if the program touches it before the watch ends, and a page
that was replaced by another mapping at the same address gets read and write
access. When the faulting thread is the parked one, the handler also decodes
whether the access is a read from the fault context. On arm64 the syndrome
register also gives the access width; an access of unknown width, and every
access on x86_64, counts as 16 bytes. A read that covers a changed byte marks
the watch. The parked thread's next instrumented edge removes access again
from up to four of the pages it touched since the previous edge, the ones that
are still recorded, and releases the rest; a touched page beyond those four
stays accessible until the watch ends. A fault from another thread releases
its page, so the page stays accessible for the rest of the watch. If the
parked thread reads a changed byte within its first 50 instrumented edges
after release, the runtime writes `{"harmony_park_read":{"site":S,"edges":N}}`
through `fuzz_json_data`, where `S` is the park's site and `N` is the edge
count at the read. The watch ends at that report or at the 50th edge,
restoring access to every listed page that is still recorded, released or not,
and restoring the previous handler. A page that the program made read-only and
did not touch during the watch keeps the program's protection. While a page is
protected, a system call that reads or writes it from the kernel, such as
`read` into it or `write` from it, returns `EFAULT` instead of faulting, so
the handler never sees that access.

A fault outside the watched pages goes to the handler that was installed
before the watch. The runtime calls that handler with the handler's own signal
mask applied. When the earlier disposition is the default, or is ignore and
the fault came from the hardware, the runtime ends the watch: it restores
access to every listed page and the earlier disposition, and clears the watch
so the parked thread's next edge changes nothing. If the signal was sent
rather than raised by a fault, it then raises the signal again so the process
ends as it would have. A sent signal that the earlier disposition ignores is
ignored. One park at a time owns the watch; a park that lands while another
hold or watch is in progress is not watched. A forked child ends any watch it
inherits and closes any pipe it inherits from a copy or comparison in
progress. A shared mapping names state that other processes can change, so a
read of changed bytes right after release marks a stop placed between reading
and using that state. The runtime saves `errno` when an instrumented edge
enters it and restores it on return, because the park path makes system calls
that fail by design, such as `process_vm_readv` on a kernel without it.

The copy and the comparison never read a recorded mapping through a pointer. A
thread can unmap a mapping between the second read of `/proc/self/maps` and
the comparison, and a load from an unmapped address would raise `SIGSEGV` in
the instrumented thread and end the node as if the program had crashed. The
runtime reads memory with `process_vm_readv` on its own process ID, which
returns `EFAULT` or a short count for an unmapped range. When the call does
not read the whole range, the runtime writes the range into a pipe and reads
it back, 4096 bytes at a time; `write` from an unmapped address returns
`EFAULT` instead of faulting. Any error other than `EFAULT`, whatever its
cause, makes the runtime stop calling `process_vm_readv` for the rest of the
process and use the pipe alone. A range that the pipe cannot carry in full is
not recorded, and a page that the pipe cannot carry in full after the hold is
dropped as above. The x86_64 KVM guest kernel starts from `allnoconfig`
without `CONFIG_CROSS_MEMORY_ATTACH`, so `process_vm_readv` returns `ENOSYS`
there and guest nodes use the pipe from their first watched hold. The pipe is
opened on first use, closed after any failed transfer, opened again for the
next one, and closed at the end of the copy and of the comparison. Each 4096
bytes therefore costs at most five system calls: a `process_vm_readv` attempt,
a pipe creation, a write, and either a read or the two closes after a failure.
With two closes at the end of each pass, a park makes at most 2 * (5 * 256 +
2) = 2,564 system calls to read memory for the 1 MiB limit. Each read of
`/proc/self/maps` goes through a 256-byte buffer, with no limit on the file's
length. The runtime reads the file once before the hold, once after it, once
at each instrumented edge that has pages to protect again, and once when the
watch ends.

## Park page

When the supervisor's bundle carries `park-page`, each node process inherits a
one-page shared memory file in `HARMONY_EVENT_PAGE_FD` beside the two event
descriptors. The runtime maps it read-only before it sends the hello and keeps
the descriptor open, so an image the node `exec`s inherits the descriptor with
the event descriptors and maps the page again. A runtime starts with
generation 0 as seen: each node process gets a new page, so the record on the
page is always the node's current parked pause (ours), and a runtime that
starts after a record was written, in a late first callback or after an
`exec`, adopts it at its first callback. If the variable is set but the mapping
fails, the runtime does not start and sends no hello. Without the variable the
runtime takes the path described above, with no page.

The page holds six `u64` words: generation, edge count `k`, hold in
nanoseconds, the target start and end, and the pid of the node process the
supervisor spawned. The supervisor writes the pid once, right after the spawn
and before any record. It writes a record while the node is stopped for a
parked pause (ours) and sends `SIGCONT` after it. It makes the generation odd,
writes the fields, and stores the next even generation with release ordering.
The runtime reads the page at the start of
every callback and of every control command, under the callback lock. It loads
the generation with acquire ordering, stops if it is already seen, and skips it
if it is odd. Otherwise it reads the fields and loads the generation again; a
changed generation is skipped too. A callback that skips a read spends no park
at all, neither the new record's nor one armed before it, and the read retries
at the next callback. An accepted record with zero edges clears a park adopted
from the page. Any other accepted record arms a park that counts from its
arming, as above; a record outside the command's ranges is marked seen and
arms nothing.

Only the spawned process arms a record: a runtime whose `getpid()` differs
from the page's pid word marks each record seen and arms nothing. So a node
whose instrumented process is not the spawned pid never adopts a record. A
wrapper that forks the server instead of `exec`ing it is such a node: its
parked pauses run as plain pauses, and the supervisor reports each one as
`unadopted` (see the supervisor README). A server in its own pid namespace
usually is too, but the check compares bare numbers, so a server whose pid
inside its namespace equals the spawned pid adopts and fires the record. rqlite's node chain keeps the pid: `node.sh` `exec`s `harness-net`,
which `exec`s `ip netns exec`, which `exec`s `rqlited`, and none of the node's
namespaces is a pid namespace. The pid word also covers a
process that forked before its runtime started, which has no fork handler to
drop the page.

A park adopted from the page ends only through the page. A disarm command
leaves it armed, because a disarm the supervisor sent before a pause can be
read after the resume that published the next record. A clearing record leaves
a park armed by command alone, and an arm command replaces a park adopted from
the page with its own.

The claim that the first visit after the resume counts rests on that order and
on the supervisor's stop check. A process-directed `SIGSTOP` marks one thread,
and the node's other threads can run user code until the group stop has taken
effect. So the supervisor writes a record only after `waitid` reports the node
process stopped, which the kernel reports once every thread of the process has
stopped, and it sends `SIGCONT` after the record is complete. No callback runs
while the record is being written, and each thread's first callback after the
resume reads the new generation before it counts its edge. A visit before the
pause saw the old generation and was not counted. A node that has not stopped
within the supervisor's wait, or has exited, gets no record: the supervisor
sends `SIGCONT` alone, the pause runs as a plain pause, and the supervisor
reports it as `not_stopped` or `not_running`.

The park status reply's fourth word is the generation the runtime has seen, so
the supervisor can tell a reply sent before the resume or before a clear from
one sent after it. Its fifth word is the last generation that armed a park in
this process, and flag 4 is set once that park has fired. A clearing record
leaves both unchanged, so the supervisor can still read whether the park it
published fired after the clear has ended it.

A fork takes no runtime lock, so the runtime adds no lock order to an
application's own fork handlers. The runtime registers its `pthread_atfork`
child handler exactly once, from whichever runs first: its constructor, or the
first callback before the runtime has started. The constructor alone is not
enough, because in a static link the application's own constructors run
before the runtime's, and a library loaded with `LD_PRELOAD` runs its
constructors after those of the libraries it does not depend on, so callbacks,
the start and the control thread can all come first. Every use of the lock
follows the first callback, so every fork that can inherit a held lock runs
the handler. Child handlers run in the order they were registered, so an
application child handler registered before the runtime's runs while the child
still holds the parent's lock and state, and must not run instrumented code.
The handler is async-signal-safe on glibc and musl. It writes plain memory and
makes one `fcntl` call. On Linux, when a watch is active or installed, it also
opens, reads and closes `/proc/self/maps`, calls `mprotect` once for each
watched page it finds still mapped, calls `sigaction` to restore the previous
`SIGSEGV` handler, and closes the two descriptors of the watch pipe.

A forked child has one thread. When the forking thread was outside the lock,
the handler gives the child a fresh event lock by copying a statically
initialized mutex over its copy, which is enough on glibc and musl because
their default mutexes hold all their state in the object. If another thread
held the lock at the fork, that thread may have been changing an armed kill or
park, so the child disarms both. When the forking thread itself held the lock,
which happens only when it forks from a signal handler, the handler changes
nothing the interrupted code may still be using: the child keeps the lock as
it is, and its reset runs when the interrupted code releases the lock, so the
section finishes on the state it started with. In both cases the child then
sets the count of parks in progress to its own thread's park, starts with an
empty queue of unresolved crossings, stops collecting new sites, ends any
watch, and restores access to any page a watch on another thread had protected
or was still unprotecting.

The runtime marks the lock as its thread's only after the mutex is acquired,
and clears that mark just before releasing it. A fork from a signal handler
that interrupts the runtime between acquiring the mutex and marking it, or
between clearing the mark and releasing the mutex, gives a child that treats
the lock as free: it resets a mutex that its own thread holds, and that thread
later unlocks a mutex that is already unlocked. A signal handler that forks
while it interrupts the runtime's own lock or unlock call is unsupported.

The runtime starts at its first callback, with every signal blocked on the
starting thread, so that thread cannot fork or run an instrumented handler in
the middle of the start. Thread cancellation is disabled on the starting thread
for the same span, so a pending cancellation cannot end the start halfway and
leave other threads waiting for it. The control thread restores the starting
thread's signal mask before it reads its first command, so an application
signal handler can run on the control thread. Such a handler must not fork and
return in the child, because the child would carry on as a copy of the control
thread and read the parent's commands. A runtime whose start failed, or
that never had the event descriptors, runs every later callback as a no-op
without taking the lock. While a start is in progress, the start state holds
the pid of the starting process. A callback in that process waits for the
start with `nanosleep`, beginning at one microsecond and doubling to about one
millisecond, so the starting thread can run whatever the scheduling priorities.
A child forked while another thread of its parent was starting the runtime, or
a process whose start state names a pid other than its own, turns the runtime
off for good, because that start will never finish there.

`vfork`, `posix_spawn` and a raw `clone` system call do not run fork handlers.
A `vfork` or `posix_spawn` child must `exec` or exit before it runs
instrumented code. A raw `clone` child that shares no memory with its parent
keeps the parent's lock, armed kill and park, page and watch exactly as they
were at the clone. If another thread held the lock then, the child's first
callback blocks forever, and otherwise it can fire a park adopted from the
page. A `clone` with `CLONE_VM` and without `CLONE_SETTLS` shares the parent's
memory and also its thread pointer, so the child reads and writes the parent
thread's per-thread variables, including the runtime's record of whether that
thread holds the lock. Such a child must not run instrumented code at all.

A forked child drops the page in the same child handler, together
with any park it inherited from the page, and marks its copy of the descriptor
close-on-exec. It never fires its parent's parked pause and never adopts a
later record, and an image it `exec`s finds no page and runs without the event
runtime. It keeps a park armed by command unless another thread held the lock
at the fork. `tests/page_test.c` runs each case on its own node with a real
`SIGSTOP` and `SIGCONT`, and gives each case its own ten-second alarm: a record
written before the runtime starts is adopted at its first callback; a clearing
record disarms the park; a disarm queued while the node is stopped leaves the
record published before the resume armed; a forked child of a node with an
adopted park neither fires it nor adopts a later record; a child forked while
another thread of the node, or its control thread in the middle of a reply,
holds the event lock completes its callback, and the node fires a later record;
the holder keeps the lock until the child has finished, so the check does not
depend on timing; a child forked from a signal handler while the node holds the
lock with a queued crossing finds the queue and page unchanged until it
releases the lock and has dropped both after, and the node fires a later
record; a child of a process whose runtime never started returns from its
callback while another thread holds the lock; a runtime whose first callback
runs on a thread with a pending cancellation finishes its start, and the node
fires a later record; a process the node forked before
its first callback acknowledges a record and never arms it; an image the node
`exec`s maps the page and fires the record written before the `exec`; and an
image that a forked child `exec`s fires nothing. Each forked child exits with a
failure status unless its callback ran, or returned without running in the
stopped runtime and in the image a forked child `exec`s, which has no page and
so never starts the runtime. `tests/event_test.c` checks that a record whose pid word names
another process is marked seen and leaves the reply's fifth word and fired flag
unchanged.

## Kill rarity and coverage

Kill rarity is evaluated per instrumentation site. Before each callback the runtime
uses the site's saturating visit count; rarity `r` is eligible only while that
count is below `1 << r`, so rarity zero selects a site's first visit and rarity
63 remains well-defined for large counts. Counts live in a fixed table of 524,288 hashed `u64` counters
(4 MiB per instrumented process). Each callback performs one lookup. Colliding
sites share a saturating count, so a collision can make a site look hotter but
cannot make it look rarer. New sites remain eligible after startup rather than
being excluded by a full exact-site table.

The same table gives the process bucketed edge coverage. Each slot remembers
the highest AFL hit-count bucket its count has entered: 1, 2, 3, 4-7, 8-15,
16-31, 32-127, and 128 or more. When a count enters a higher bucket, the
runtime adds one crossing and adds a hash of the site's module offset and the
bucket to a wrapping sum. A crossing whose module is missing from the list
waits in a queue that the control thread resolves after its next module
listing, before it answers any command. A crossing in a module that unloads
before then hashes its address. A coverage-status command returns both values
and a saturating count of all callbacks. The language park check uses that
count, because hit-count buckets stop changing once they saturate.
They cover the process since it started. Module offsets make each crossing's
hash independent of where the loader placed the module. Slots are chosen by
address, so which sites share a slot can change with placement. Another 512 KiB
of bucket bytes holds the levels.

A crossing into bucket 1 is the process's first visit to that slot, so the
runtime also keeps the site's module offset, or its address when no listed
module holds it, in a list of new sites. After the control thread answers each
command it takes the list, releases the callback lock, and writes it through
`fuzz_json_data` as lines of the form `{"harmony_sites":[S,...]}` of at most
2,048 bytes, below the SDK device's limit on one JSON write. The list holds at
most 65,536 sites between two commands; later new sites in that interval are
dropped. A forked child stops keeping the list, because it has no control
thread to send it. A runtime started where `/dev/harmony` cannot be opened for
writing keeps no list, so a process outside a Harmony guest writes no site
lines. The fault workload counts these lists per action to weight park sites by
rarity (see the fault workload README).

`tests/language_park_launcher.c` runs a language fixture, parks one of its
threads at a coverage site, and requires the callback count to grow while the
hold lasts. A fixture can print `HARMONY_LANGUAGE_PARK_RANGE start end` to
limit the park to a range of sites. The launcher then arms that range before
the fixture starts its spinner, and requires a new timer marker during the
hold. The Python fixture uses this to park at a Python-level site, which
releases the GIL.

A claimed kill keeps the callback lock through its report and signal, so a
later disarm acknowledgement cannot overtake enforcement. Parks release the
lock during the hold: other application threads keep running. When the last
running hold finishes, the park counts again from zero toward the same `k`, so
one arming can hold threads many times until a disarm arrives. A disarm stops
the count and is acknowledged at once. A thread already in a hold finishes it,
and a new arming during that hold counts from its own arming, so its first
hold can overlap the old one. Park status reports the fire count and two
flags: armed while the park counts toward `k`, and held while any thread is in
a hold. At least one flag stays set from arming until the last hold after a
disarm finishes, so the agent can distinguish a held thread from a recovered
process without guessing a sleep duration.
