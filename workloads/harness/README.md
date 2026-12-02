<!-- SPDX-License-Identifier: AGPL-3.0-or-later -->

# Harness kit

The harness kit turns a distributed system into a fault-search target with one
small adapter. The kit owns operation generation, the history journal, the
correctness checkers and the Antithesis SDK assertion output. The adapter maps
generic operations onto the target's client API.

## Layout

| path | contents |
|---|---|
| `kit/sdk` | `Random()`, the `Below` choice and the SDK assertions |
| `kit/history` | the JSONL journal writer and loader |
| `kit/family` | operation families: generators and checkers |
| `kit/runner` | `Run`, `Check` and `Main` |
| `kit/cmd/harness-check` | offline checker for a copied journal directory |
| `kit/cmd/harness-net` | node network namespaces and network fault hooks |
| `targets/nats` | NATS JetStream image and adapter |
| `targets/nats-kv` | NATS JetStream key-value image and adapter |
| `targets/rqlite` | rqlite image and adapter, three nodes or one |
| `targets/etcd` | etcd image and adapter, three members or one |
| `targets/redisraft` | Redis-Raft image and adapter |
| `targets/consul` | Consul key-value image and adapter |
| `targets/tarantool` | Tarantool image and adapter |
| `targets/summitdb` | SummitDB image and adapter |
| `targets/dqlite` | dqlite image, node program and adapter |
| `targets/oxia` | Oxia image and adapter |
| `targets/garage` | Garage image and adapter |
| `targets/openbao` | OpenBao image and adapter |
| `targets/xline` | Xline image and adapter |
| `targets/minio` | MinIO image and adapter, four nodes with one drive each |
| `targets/nomad` | Nomad Variables image and adapter |
| `targets/dgraph` | Dgraph image and adapter, three nodes with one Zero and one Alpha each |
| `native.py` | runs an image in a container without Harmony |
| `jepsen` | runs Jepsen's NATS test on the same NATS versions |

## Writing a target

A target is a Go `main` package that implements `runner.Adapter` and calls
`runner.Main(adapter)`:

```go
type Adapter interface {
	Family() family.Family
	Connect(ctx context.Context, process int) (runner.Client, error)
}

type Client interface {
	Invoke(ctx context.Context, op family.Op) (any, error)
	Close()
}
```

The binary serves the bundle lines `workload BINARY drive` and
`check BINARY check`. An adapter that also implements `runner.Readier` serves
`ready BINARY ready`. Flags: `--dir` (journal directory, default
`/tmp/harness/journal`), `--processes` (default 4), `--timeout` (default 2s),
`--check-timeout` (default 10s), `--ready-timeout` (default 10s),
`--max-pause` (default 20ms), `--ops` (operations per process, default 0 for
no limit).

`ready` runs under one `--ready-timeout` deadline. A `Ready` that passes once
any member accepts a write calls `runner.AnyMember`, which tries every member
at once, returns on the first success and cancels the rest. A member that a
fault has cut off then cannot use up the deadline before the healthy members
get a turn. When every member fails, it returns all their errors joined.

`Invoke` returns an error for an operation whose outcome is unknown. Wrap the
error with `runner.Definite` only when the operation certainly had no effect.
A side-effect-free read may always do so.

An adapter that also implements `runner.Pinner` names the system's nodes:

```go
type Pinner interface {
	Nodes() []string
}
```

The check then reads once through each node as well, concurrently with its
usual read, with `Op.Node` set to the node's name. A read pinned to a node must
return that node's own copy of the data, and only once that node holds every
write acknowledged before the read started. The targets below write a fence
after the read starts and wait until the node has applied it.

A register adapter that pins reads also answers the `replicas` operation:
`Op.Node` names the node and `Op.V` is a `family.ReplicaQuery` with the keys.
It returns a `map[string]family.Copy` with an entry for every key, read from
that node's own copy under the same fence. `Copy.Value` is nil for a missing
key, and `Copy.Meta` holds the per-key metadata the system exposes, such as a
revision, or nothing when it exposes none.

The check compares replicas only when the supervisor reports no fault in force
at its start (`HARMONY_FAULTS_IN_FORCE` is not `1`). Otherwise it skips the
comparison and journals no replica reads, so a member that a fault cuts off
cannot answer from its lagging copy into a comparison. The read fence and this
skip cover the same risk from two sides: a fence makes a cut-off member's pinned
read fail, and the skip protects targets whose pinned reads answer from local
state without a fence. A check that starts before a cut still compares. A
violation needs every round to disagree, so only a cut that starts before the
first round's reads can cause one.

A pinned read that fails is retried when the adapter also implements
`Progresser` (below) and the supervisor reports no fault in force at the
check's start and passes the recovery bound. The check then
repeats each node's pinned read, each attempt bounded by `--check-timeout` and
500 ms of guest time apart, until it succeeds or until
`HARMONY_RECOVERY_NS - HARMONY_QUIET_NS` (at least one `--check-timeout`) has
passed. Every attempt goes into the check journal, and a failed attempt
constrains nothing. The check writes each node it reports, with the reason, to
the file `HARMONY_CHECK_NODES` names, and lists them under `unrecovered` in its
JSON line. The supervisor reports those nodes under
`every workload node answers a pinned check read within 30 seconds after faults end or is still applying entries`
(see `consonance/harmony-linux/supervisor/README.md`).

```go
type Progresser interface {
	Fence(ctx context.Context) (uint64, error)
	Applied(ctx context.Context, node string) (uint64, error)
}
```

`Progresser` separates a node that is still replaying its log from one that
has stopped. For the nodes that never answered, the check then writes a
progress fence through the cluster and reads each such node's applied index,
waits 10 seconds of guest time from that node's read and reads its applied
index again. It reports a node when the fence write fails, or when both reads
answer, the first below the fence's index and the second no higher. A node at
or above the fence, one whose applied index rose, or one that does not answer
both reads is not reported, so a restart that replays a long log is not a
violation. The first read comes at least 30 seconds after faults end and the
second 10 seconds later. The retry window starts when the check begins its
pinned reads, after its own setup, and lasts the longer of one
`--check-timeout` and `HARMONY_RECOVERY_NS - HARMONY_QUIET_NS`, so a node that
first answers up to one `--check-timeout` plus the setup time after the 30
seconds counts as answering. On rqlite such a node has applied the check's
fence write, made after faults end. The 30 seconds are ours and follow the Antithesis practice of checking recovery once faults stop. The
ready probe passes when any member answers, so this is the property that names
a member still stuck after the rest of the cluster recovered. An adapter
without `Progresser`, or a check without those variables, as in a native run,
gives each node one attempt and reports no node. A node that never answers
pinned reads is not enough evidence on its own: on rqlite, restarted nodes
replaying a long log answered no pinned read for more than 30 seconds after
faults ended and then caught up. Only rqlite implements `Progresser`; consul,
dgraph, etcd, nats, nats-kv, nomad, openbao, tarantool and xline implement
`Pinner` alone, so the property does not cover them.

What an answer shows depends on the target's pinned read:

| Targets | A node that answers has |
|---|---|
| consul, dgraph, etcd, nats, nats-kv, nomad, rqlite, tarantool, xline | applied a fence written after the read started, so it holds every write acknowledged before it |
| openbao | answered a read sent to it, which a standby forwards to the active node; it says nothing about the node's own copy |

On openbao a pinned read shows that the node serves requests, not that it has
caught up.

rqlite implements `Progresser`. Its progress fence is the same write to the
`ready` table that a pinned read makes, sent to a random node, and the fence's
raft index stands for the leader's commit index. The applied index is
`store.db_applied_index` from the node's `/status`. The last pinned read's
error in a reason gives the last index any of the node's `/status` answers
returned, in this or an earlier attempt, and how long before the error that
answer came, then the last attempt's own error, which may be the fence write's.
A failed `/status` attempt returns no index, so the last attempt alone does not
show how far the node got.

## Randomness

Every random value the driver uses comes from `sdk.Random()`: the operation,
its key, the pause after it and the journal token. `Random()` writes the
entropy command byte `0` to `/dev/harmony` and reads 8 little-endian bytes, the
protocol of `fuzz_get_random` in `libvoidstar`. Without that device it uses a
PCG seeded from `HARNESS_SEED`, or from `crypto/rand` when the variable is
unset.

A draw among a fixed number of options is a choice: `sdk.Below(site, n)`
names its site (such as `register.op` or `runner.pause`) and returns a value
below `n`. It first takes its own draw, `Random() % n`, as the default. When
`/dev/harmony` exists and `n` is between 2 and 65,535, it then asks the host
through one SDK opaque service request under namespace 11 (fault-policy's
`CHOICE_NAMESPACE`): the option count, the default, the guest's
`CLOCK_MONOTONIC` reading and the site name, in the form of fault-policy's
`ChoiceQuestion`. The host answers `Nominal`, which keeps the default, or a
label below `n`. The [`faults` package](../faults/README.md) answers from the
searcher's choice plan for the action (ours), so a run without a plan behaves
exactly as before. Antithesis's Test Composer treats randomness in the workload
as the platform's branch points; this is that idea with a declared default per
site. Without the device `Below` returns its own draw and asks nothing. The
journal token and `harness-net`'s delay length stay plain `Random()` values,
because neither is a pick among labelled options.

## Journal

Each `drive` or `check` run appends one JSON record per line to its own file
`<prefix>-<token>.jsonl`, opened `O_APPEND`, one `write` per record. `p` is
the logical process within the run:

```json
{"p":0,"t":"invoke","f":"append","k":"","v":"5f0c2a9e1b3d4c7a-0-17","ts":123,"i":40}
```

An invocation pinned to a node also carries `"n"`, the node's name.
`t` is `invoke`, `ok` (happened), `fail` (did not happen) or `info` (unknown).
`ts` is `CLOCK_MONOTONIC` in nanoseconds, comparable across processes. `i`
pairs an invocation with its completion within one file. The loader reads every
`*.jsonl` file in the directory, drops a torn final line and treats an
invocation without a completion as `info`. An `info` operation completes at
infinity for every checker. The loader also keeps the time of every completion
record, `info` included, as the operation's `Ended`.

Values are `<token>-<process>-<counter>`, unique per operation. The token is
the driver's journal file token, and the file is created with `O_EXCL`, so
restarted drivers never reuse a value.

## Families

`log` is an append-only, totally ordered stream. `append(v)` returns the
assigned position when the system reports one; `read()` returns every value
from the start. A read is journaled as a reference to the previous read on the
same node recorded by the same file (or, in a check, the latest such read in
the history), the length of the shared prefix and the new values, so the
journal grows with the stream and the number of reads, not their product. The
checker reports:

- an append acknowledged before a read started that the read lacks;
- a value that a read returned and a read started after it lacks. Only reads
  not pinned to a node supply these values, because an adapter answers them
  with committed state, while a node's own copy can hold entries a later
  leader replaces;
- two reads that order common values differently, or a later read that places
  a new value before a value an earlier read had already returned;
- a value twice in one read;
- a read value that no append ever invoked;
- a read value whose append failed, which means the adapter marked as
  definite an error the system returns after applying the write;
- two acknowledged appends with the same position.

The first three cover reads that are not pinned to a node. Pinned reads have
their own assertions, so a node whose copy diverges is named apart from a
loss every read shows:

- `log: every node's read includes every acknowledged append` reports a
  pinned read that lacks an append acknowledged before it started. The
  evidence has the node, the first missing value, the number missing and up to
  32 missing values.
- `log: every node's read includes every value an earlier read returned`
  reports a pinned read that lacks a value an unpinned read returned before it
  started.
- `log: each node's reads agree on one order of values` reports two reads
  pinned to the same node that order common values differently, or a later
  read on a node that places a new value before a value an earlier read on
  that node returned. Reads on different nodes are never compared, so the
  order checks name the node whose own reads disagree.

The duplicate, phantom and failed-append checks cover every read and name the
node of a pinned read.

`register` is a key-value register with `write`, `read` and optional `cas`.
Each key is checked for linearizability with
[porcupine](https://github.com/anishathalye/porcupine). The check drops each
indeterminate write or `cas` whose new value no read returns and no `cas`
expects, since such an operation can always be linearized last. Each remaining
open operation can still double the search, so the check stops after a budget
of model steps per key (`Register.Steps`, default 65,536) and then reports
neither a violation nor a pass for that property. The report counts these keys
in `UndecidedKeys`. The budget counts steps rather than time
because the check runs in the guest, where pure computation advances no
virtual time: a time limit never fires there, and an exhaustive search freezes
the guest until the host watchdog ends the job. A cheaper check reports a read
returning a value older than an acknowledged write that completed before the
read began, when the read value's own write completed before that newer write
started. It also reports a read that finds no value after such a write. Both
checks use the operations that are not pinned to a node. A pinned read gets
the cheaper check alone, against every write, under
`register: no node's read returns a value older than an acknowledged earlier write`.

`Register.Reads` sets the read consistency the store promises. The default,
`LinearizableReads`, runs the checks above. `MonotonicReads` is for a store
that promises linearizable writes and monotonic reads but allows a read to
miss a recent write. Porcupine then checks each key's writes and `cas`
operations without the reads, under
`register: each key's writes and compare-and-swaps are linearizable`, so a
`cas` that succeeds against a value another `cas` already replaced is still a
violation. Each client's consecutive reads of a key replace the stale-read
check, under `register: no client reads a value older than one it read before`.
A read violates it when it finds no value after the client read a value, or
when it returns a value whose write completed before the write of the client's
previous value started. Pinned reads and the replica comparison keep their
checks, so a replica that has applied a fence but lacks an acknowledged write
is still a violation.

`register: every node holds the same value and metadata for each key`
compares the nodes' copies from the check's `replicas` rounds. Each round reads
every key from every node concurrently. A node that fails the read, because it
is down or cannot apply the fence in time, is left out of that round. Two nodes
disagree on a key when they hold the same value with different metadata, or
when they hold different values and no write or `cas` on that key overlaps the
round (from its invocation to its `Ended`). Values are unique per operation, so
an equal value names one write, and every correct replica records that write
with the same metadata whether or not it has caught up. A key with a write in
progress during the round can differ between correct nodes, so it is compared
on metadata alone. The check reports the property when every one of the rounds
(`Register.Rounds`, default 3) had two or more answering nodes and a
disagreement, with the last round's disagreeing keys, the copies by node and
the check journal as evidence. A check that ran fewer rounds, or a round with
fewer than two answering nodes, decides nothing unless a round with two or more
answering nodes found no unexplained disagreement.

`Register.Watch` set to N adds a `watch` operation to about one operation in
N. A watch's input is a start revision, drawn from the highest revision the
client has seen: up to 100 revisions in the past, the next revision, or up to
100 revisions in the future. Its output is the list of events it delivered,
each with a revision, key and value (no value for a delete) and the start
revision of the stream that delivered it, which a watch that resumes on
another node raises. Writes and `cas`
operations then return the revision the store assigned them. With watches on,
the check also reads each pinned node's full change history (the `history`
operation), and the longest history is the reference. These assertions check
every successful watch:

- `register: a watch never delivers an event below its start revision`, or
  below the start of the stream that delivered it;
- `register: a watch delivers events in revision order, each once`, where
  events at one revision may come in any key order but no key twice;
- `register: a watch delivers every event from its start revision to its last delivered revision`,
  against the reference history where it reaches that far and against every
  acknowledged write's revision in that interval;
- `register: every delivered event matches the reference history`, where an
  event equal to an acknowledged write of that key and value at that
  revision always matches, and beyond the reference an event must be such a
  write; the family issues no deletes, so a delete beyond the reference is
  not checked;
- `register: every member's history agrees`, which compares every pair of
  histories from different nodes up to the shorter one's last revision, and
  checks that each history holds every acknowledged write up to its own last
  revision, naming the node that differs; it is decided only when nonempty
  histories from two nodes answered.

The floor, completeness and match checks are decided only when some watch
delivered an event, and the order check when some watch delivered two.

The five checks and the history read belong to the kit, not to one adapter.
A family that implements `Changefeed` (`Feed() (Op, bool)`) tells the check
runner which operation reads a node's change history, so any target whose
system has a change feed can use the same checks by answering `watch` and
`history`.

`Register.Loads` set to N adds a `load` operation to about one operation in N.
A load replaces the whole store in one operation. Its input is a fresh value
token and it names no key. A load that succeeds sets every key `kI` to
`LoadValue(token, "kI")`, `load-` followed by the token's 64-bit FNV-1a hash in
hexadecimal, a hyphen and the key. The checks model it as one write of that
value to every key at once: each key's linearizability check, the stale-read
checks and the replica comparison see a load as a write of its value to that
key, a load that ended indeterminately as a write that may or may not have
taken effect, and a failed load as no write. Watches report changes by
revision, which a load does not produce, so `Register.Validate` refuses loads
and watches together, and the runner refuses such a family before it drives or
checks.

Those per-key checks pass a load that took effect on some keys and not others,
so with loads on and linearizable reads the check adds
`register: no read misses a load that a completed read of another key showed`.
A successful read that returned a load's value on one key shows the load took
effect before that read completed. Any later-starting successful read of
another key that returns no value, or a value whose write or `cas` was
acknowledged before the load was invoked, missed the load on that key and is a
violation. A value written by an operation that overlaps or follows the load,
or by one that ended indeterminately, is never counted, since that write can
correctly replace the load's value. The property catches a load that applied
to part of the store once a read has shown it; it does not catch a partial load
that no read on a loaded key ever shows, or one that only pinned reads or reads
under `MonotonicReads` see, since those reads may lag. It is decided once some
read shows a load.

Apart from that log check, failed operations are dropped. Indeterminate
operations never produce a violation.

## Check

The bundle's `check` line performs one read through the adapter into its own
journal, plus one read per node when the adapter pins reads. For the register
family it also runs, starting with those reads, up to three `replicas` rounds
500 ms of guest time apart (`Register.Pause`), each with one read per node
bounded by `--check-timeout`. When the family reads change histories
(`Changefeed`) and `HARMONY_FAULTS_IN_FORCE` is not `1`, the check also issues
one history read per pinned node. After each round it reloads the journals and
stops when the round shows no disagreement under the register rule above, or
when fewer than two nodes answered. Guest computation advances no virtual
time, so the settle period is a fixed number of rounds with a sleep between
them. The check then loads every journal and runs the family checker. It
prints one JSON line with the read outcome, each node's read outcome under
`nodes`, the reported nodes and their reasons under `unrecovered` when pinned
reads are retried, the violations and, for the register family, `replicas`: the rounds
run, whether the last round agreed, each node's outcome in that round, or
`skipped` with the reason when the adapter pins reads to fewer than two nodes.
It writes one failing `Always` per violation, at most three per kind and node,
with evidence and the kind's total `occurrences` in `details`; evidence from a
pinned read also has `node` and that node's `node_occurrences`. It writes a
passing `Always` for each kind without a violation only once a read the kind
covers has succeeded, so a check that cannot reach the system is silent. It
also writes these `Sometimes` assertions:

- `harness: a check read succeeded`;
- `harness: a check read pinned to a node succeeded`, when the adapter pins
  reads;
- `harness: a check read succeeded after a fault`, from
  `HARMONY_DISTURBANCE_GENERATION` compared with the first check's value,
  which the check stores in `disturbance-baseline` in the journal directory;
- the family's own, such as `log: an append was acknowledged`.

When the family left keys undecided, the check writes one
`{"harmony_check":{"undecided_keys":N}}` record, which the host carries into
`undecided_checks` in `campaign-summary.json` and `report.json`. The JSON line
the check prints and the `harness-check` output both have `undecided_keys`;
the `harness-check` output also lists the undecided assertions.

The supervisor gives every child `ANTITHESIS_OUTPUT_DIR=/run/antithesis`,
where `sdk.jsonl` links to `/dev/harmony`. Each record is one `write`.
Assertion ids are the messages. The host keeps the `details` of an
assertion's first failing record in the finding, so `harmony show --finding N`
prints the values the check wrote.

## Network faults

`harness-net` gives each node its own network namespace so faults can cut
links between nodes while the driver and check, in the root namespace, still
reach every node. It needs `ip`, `tc`, `iptables` and `iptables-restore`
(Debian `iproute2` and `iptables`) and the container capabilities to create
namespaces.

| subcommand | effect |
|---|---|
| `setup N` | bridge `hbr0` at 10.77.0.254/24; namespaces `hn1..hnN`, each with `eth0` at 10.77.0.I on the bridge, loopback up, and an empty `HARNESS` iptables chain jumped from `INPUT` and `OUTPUT` |
| `exec I -- ARGV` | runs ARGV in namespace I through `ip netns exec`, keeping the process ID |
| `partition` | splits the nodes into two nonempty sides chosen at site `net.partition`; each node drops traffic to and from the other side |
| `isolate` | cuts one random node off from the others |
| `delay` | adds netem delay, log-uniform 1 to 500 ms, to one random node's `eth0` |
| `heal` | flushes every `HARNESS` chain and removes netem |

`partition` and `isolate` replace the previous cut. Each node's `HARNESS` chain
is replaced by one `iptables-restore --noflush` that declares the chain, which
empties it, and appends the new rules in the same commit, so a link that both
cuts drop never opens during the replace. Every subcommand can be run again.
A target calls `harness-net setup N` from its setup script, starts
each node through `harness-net exec I`, binds and advertises 10.77.0.I and
declares the four fault subcommands as bundle hooks, with `heal` naming the
hook that lifts the other three:

```
hook 1 /opt/harmony/harness-net partition
hook 2 /opt/harmony/harness-net isolate
hook 3 /opt/harmony/harness-net delay
hook 4 /opt/harmony/harness-net heal
heal 4
```

The supervisor then holds the recovery check's 30-second clock while a cut or
delay is still in force, and runs the heal hook when the last open cut or
delay window closes. A `kit/cmd/harness-net` test refuses a target bundle that
declares a `partition`, `isolate` or `delay` hook without a `heal` line naming
the `heal` hook, because the supervisor would then never lift the fault.

Images that install `iptables` drop the xtables extensions whose names differ
only in case, which `harmony prepare` rejects, and purge `libssl3`, which
arrives through Kerberos and carries unreviewed instructions.

## Arm64 images

Image admission on arm64 rejects every executable whose code pages hold an
allocated non-executable section and every LL/SC exclusive instruction word
([faults admission](../faults/README.md)). Debian's arm64 binaries fail both,
so an arm64 target image is built from source on a dynamic musl libc instead
of a Debian base. On arm64 the shared runtime image
(`workloads/languages/runtime/Dockerfile`, built by `harmony prepare`) adds:

| path | contents |
|---|---|
| `/out/harness/root` | a root filesystem: musl's loader at `/lib/ld-musl-aarch64.so.1`, BusyBox, iproute2 `ip` and `tc`, legacy `iptables` with built-in extensions, e2fsprogs `mkfs.ext4` for node disks, a musl `libvoidstar.so` and minimal `/etc` files |
| `/out/harness/musl` | the musl toolchain, installed at `/opt/harmony-musl`, with `bin/harmony-cc` |

`image/build-arm64-root.sh` builds both from pinned sources. musl carries the
LSE-only atomics patch from `consonance/harmony-linux/linux/patches/musl`, and
`harmony-cc` compiles with `-march=armv8.1-a+lse -mno-outline-atomics` and
links with `-z separate-code`. On x86-64 both directories are empty.

A target's Go build stages copy `image/go-env.sh` and
`consonance/harmony-linux/linux/patches/go/` to `/build/harness-go/`, copy
`/out/harness/musl` to `/opt/harmony-musl` for cgo, source `go-env.sh` before
building, and pass `-ldflags="${HARNESS_GO_LDFLAGS}"` to every `go build`. On
arm64 the script applies the two Go runtime patches to the toolchain, sets
`GOARM64=v8.1` so the compiler emits LSE atomics, points `CC` at `harmony-cc`,
and sets `HARNESS_GO_LDFLAGS` to `-buildid= -B none`, which keeps the build-ID
notes out of the internally linked text segment. On x86-64 it changes nothing.
The final stage is `FROM base-${TARGETARCH}`, where `base-amd64` is the Debian
base and `base-arm64` is `scratch` with `/out/harness/root` copied in.
`targets/rqlite` follows this pattern. The arm64 guest kernel builds in the
veth, bridge, netem and legacy iptables support that `harness-net` uses.

An rqlite search at one worker ran about 1.1 executions a minute on an msr1
Cortex-A720 core and 0.24 on a Cortex-A520 core with `ram_mib = 1536`, and 3
on an Apple M1 Max under HVF with `ram_mib = 8192`. On x86-64 it ran about 2.8
executions a minute on an ms02 E-core with `ram_mib = 1024`.

## NATS JetStream

`targets/nats` runs three `nats-server` nodes at 10.77.0.1-3 (client port
4222, cluster port 6222) in `harness-net` namespaces, with JetStream stores under
`/tmp/nats/<node>`. `ready` creates stream `S` (subject `s.x`, three file
replicas) and passes once the meta leader answers and the stream has a leader.
`append` publishes the value and waits for the `PubAck`; its sequence is the
position. Publish retries and reconnect buffering are off. An append that
fails with "outbound buffer limit exceeded" or "connection draining" is a
definite failure: nats.go returns both from `publish` before the message is
buffered. "Connection closed" stays indeterminate, because nats.go also
returns it after sending when the reply channel closes. `read` first
publishes a fence message (payload `fence-<token>`) and takes its `PubAck`
sequence as the end of the read. It then fetches sequences 1 to that end
through an ephemeral pull consumer (memory, one replica, no acks) before the
deadline and drops fence payloads. Any read error is a definite failure:
fences are invisible to the checker. The fence replaces `LastSeq` from stream
info, which a server resuming from `SIGSTOP` can answer from stale state.

Stream sequences in a read must rise by one. A consumer without acks drops a
batch the server sends after the fetch expired, and under faults a consumer can
restart delivery at sequence 1. The read skips sequences it already has. On a
gap it gets the next sequence from the stream with a message get, which the
stream leader answers because stream `S` keeps direct gets off,
treats "message not found" as a sequence the stream lacks, and replaces the
consumer with one that starts after it.

When the fence publish fails and two stream lookups 500 ms apart both answer
"stream not found", the read returns an empty log. A stream that vanished
then shows up as lost acknowledged appends.

A read pinned to node `nI` also publishes a fence, then reads only from
one-replica consumers that `nI` hosts, which serve messages from `nI`'s own
store. The meta leader places a one-replica consumer on a random stream peer,
so the read creates consumers until the create response names `nI` as the
consumer's leader, at most 16 times. It fetches until it passes the fence
sequence. A sequence the node's consumer skips is absent from that node, and
the read leaves it out. A jump in the consumer sequence means the client
dropped a late delivery, and the read starts a new consumer after the last
sequence it has. A node that misses acknowledged messages shows up as
`log: every node's read includes every acknowledged append` with its name.

Node logs are `/tmp/nats/<node>.log`. The bundle declares them with `log`
lines and the node stores with `disk` lines, so `harmony explain` compares
both without `--log` or `--data`. The check prints its result as JSON on
stdout, so it also serves as the explain history command. An empty
`ANTITHESIS_OUTPUT_DIR` keeps that extra check out of the assertion stream:

```toml
[workload.options.explain]
history = "ANTITHESIS_OUTPUT_DIR= /opt/harmony/nats-harness check"
```

The image builds `nats-server` from pinned source through the Antithesis Go
instrumentation like the
[etcd case](../bugs/historical/etcd-3.5-inconsistency/image/README.md). The
Dockerfile knows the source SHA-256 of `v2.10.20` (default), `v2.10.23`
and `v2.15.1`;
pass `NATS_SOURCE_SHA256` for other versions.

Every target builds and runs from a directory outside the checkout with the
documented commands:

```sh
harmony init /path/to/harmony/workloads/harness/targets/nats/Dockerfile
harmony check
harmony prepare
harmony search --for 30m
harmony explain SEARCH --finding 1 --jobs 4
```

`init` sets the checkout as the build context. `prepare` builds the language
runtime image, passes it as `HARMONY_RUNTIME_IMAGE` and builds with
`--format docker` under Podman, because the OCI format ignores `SHELL`. Other
build arguments go in the recipe:

```toml
[workload.options.build.args]
NATS_VERSION = "v2.10.23"
```

Each node's store directory is a 128 MiB node disk (`disk` lines in the
bundle), so `PowerLoss` and `PowerLossAll` drop the writes the node had not
flushed, `DiskError`, `DiskStall` and `DiskCorrupt` fail, delay or corrupt
its disk, and `DiskFailOnce` fails one write or flush on it ([node disks](../../consonance/harmony-linux/supervisor/README.md#node-disks)).
JetStream syncs its files every two minutes by default, so an append it
acknowledged can be lost to a power cut on every replica. Build with
`--build-arg NATS_SYNC=always` to add a server config with
`jetstream { sync_interval: always }`, which syncs every write before the
acknowledgement. `native.py` ignores `disk` lines.

## NATS key-value

`targets/nats-kv` drives the `register` family against bucket `B` (three file
replicas, history 1) on the same three nodes, scripts, network hooks, 128 MiB
node disks and log lines as `targets/nats`. `write` is `Put`, `read` is a
leader message get and `cas` is `Update` with a revision. NATS ADR-8 states
that key-value gets use direct get, which any replica answers, with no
read-after-write consistency. ADR-31 states that the non-direct message get
routes to the stream leader and gives read-after-write coherency. `ready`
therefore turns `AllowDirect` off on stream `KV_B`. Reads not pinned to a node
and the lookup before a `cas` send an explicit `$JS.API.STREAM.MSG.GET`
request, which only the stream leader answers, because the bucket handle keeps
the direct-get choice it saw when it bound.
The adapter checks with `Register.Reads` set to `MonotonicReads`. NATS
documents linearizable writes and monotonic reads for JetStream and no
read-your-writes guarantee, and a stream leader answers a get from its own
store without a quorum check, so a partitioned old leader can return an
older value
([nats-server #6557](https://github.com/nats-io/nats-server/issues/6557)).

The image runs every node with `jetstream { sync_interval: always }`, which
syncs each write before the acknowledgement, so a lost acknowledged write is a
finding under every fault the search draws, power loss included. Build with
`--build-arg NATS_SYNC=default` to keep JetStream's default two-minute sync.
NATS documents that this default can lose acknowledged writes when the
replicas lose power before the sync
([JetStream](https://docs.nats.io/nats-concepts/jetstream),
[nats-server #7564](https://github.com/nats-io/nats-server/issues/7564)), and a
search of that build finds this loss within minutes: reads return an older
value or no value for keys with acknowledged writes after a power cut to every
node. An explain report whose remaining faults cut power says so in its
summary. The loss needs a power cut, because a killed or restarted node keeps
every write it handed to the kernel. A finding whose shrunk faults include no
power cut is outside the documented loss. A replay of `actions.json` on the
default image can diverge from the run, so search the default image to check a
finding that needs a power cut.

NATS 2.11 and later depend on the Antithesis SDK's no-op module. The build
moves that dependency to the instrumentation's SDK version, so any release from
2.10 to 2.15 builds with `NATS_VERSION` and `NATS_SOURCE_SHA256`.

Each client maps every value it has written or read to that value's
revision. A `cas` from `old` updates with `old`'s revision. When the revision
is unknown, it first reads the key and fails definitely unless the key holds
`old`. A wrong-last-sequence answer and the two unsent-publish errors above
are definite failures; other write and `cas` errors are indeterminate, and
read errors are definite.

A read pinned to node `nI` puts key `fence-nI`, then creates one consumer on
`nI` that delivers the last message of every key in the bucket
(`DeliverLastPerSubject` on `$KV.B.>`), and takes the read key and
`fence-nI` from it. The consumer is a
one-replica consumer placed on `nI` the way the `targets/nats` pinned read
places it. A consumer with nothing pending at creation delivers nothing;
otherwise the read takes messages until one reports nothing pending, the rule
nats.go's key-value watcher uses. The pending count at creation is not the
number of messages the consumer delivers. The fence and the
value therefore come from one view of `nI`'s store, even when `nI` restarts
between the put and the read. When the delivered fence sequence is below the
put's revision, `nI` is not current: the read retries every 250 ms and, if
`nI` never delivers the fence before the operation's deadline, fails as a
definite error, which the checker drops. A key with no message in that view
has no value on `nI`.

A `replicas` read on `nI` writes the same fence, then creates one consumer on
`nI` the same way and keeps every key, under the same fence rule. Each key's metadata is `revision`, the
stream sequence of its last message, which is the same on every replica.

A check against a cluster that a fault left without a leader can wait out the
debug terminal's five-minute limit. `harness-check` checks a copied journal on
the host instead, with no live read. Build it with
`go build -C workloads/harness/kit -o "$PWD/harness-check" ./cmd/harness-check`,
put it on `PATH` and set:

```toml
[workload.options.explain]
logs = ["/tmp/nats/*.log"]
data = ["/tmp/nats/n1", "/tmp/nats/n2", "/tmp/nats/n3"]
host_history = "harness-check -family register -reads monotonic @/tmp/harness/journal"
```

Pass `-reads monotonic` to check the history the way the nats-kv adapter does. Pass
`-watches` to add the register watch and member history checks, as a target
with `Register.Watch` set does.
Pass `-loads` to add the cross-key load check, as a target with
`Register.Loads` set does; without it, a journal with loads still gets each
key's checks, which model a load as a write to every key.
`harness-check` checks the clients' operations without the check's final read.
It prints the journal files, the operation count, the facts and the violations
as JSON, and exits 3 when it finds violations.

## rqlite

`targets/rqlite` runs three `rqlited` nodes, or one in `bundle-single`, at 10.77.0.1-3 in `harness-net`
namespaces, with HTTP ports 4001, 4003 and 4005, Raft ports 4002, 4004 and
4006 and data under `/tmp/rqlite/<node>`. The setup script forwards the HTTP
ports on 127.0.0.1 to the nodes, and the adapter dials 127.0.0.1. `ready`
creates the tables through the first node that accepts the statements.
Each node's data directory is a 256 MiB node disk in every bundle, so the
search draws power-loss and disk faults for every node. Every bundle declares
the node logs `/tmp/rqlite/<node>.log` with `log` lines.

The default `bundle` drives the `register` family on table `kv`. `write` is an
upsert, `cas` is an `UPDATE` that matches the old value and fails definitely
when it changes no row, and `read` is a `SELECT` at level `linearizable`. Each
row's column `n` counts the writes applied to it: an insert sets it to 1, and
an upsert or a `cas` that changes the row adds 1. Column `h` is the digest of
those writes: the sum, modulo 2^52, of the FNV-1a hash modulo 2^52 of each
value written, which the client computes and sends as a parameter. Each client
sends to one random node with `redirect` and follows one redirect to the
leader.

`bundle-single` runs one node, n1, for the case where a node's own durability
decides what a client keeps: a fault that damages its Raft log or database
cannot be repaired from peers. It sets `HARNESS_RQLITE_NODES=1` on `ready`,
`workload` and `check`, which cuts the adapter's node list, node names and
stepdown targets to n1; the variable takes 1 or 3, is 3 when unset, and is
refused otherwise. `node.sh` takes the node count as its fourth argument, 3 when
absent, and passes `-bootstrap-expect` and `-join` only above one node, since
rqlited bootstraps a lone node without either. The bundle declares n1's node
disk and log and no network hooks. The setup script still builds the three
`harness-net` namespaces, so n1 runs at 10.77.0.1 as in the default bundle.
Build the image with `--build-arg HARNESS_BUNDLE=bundle-single` to select it.

`bundle-forward` sets `HARNESS_RQLITE_MODE=forward` and drives the `log`
family on table `log`. `append` inserts a row and returns its
`last_insert_id` as the position, and `read` selects every value ordered by
row id at level `linearizable`. Each operation goes to a random node without
`redirect`, so a follower forwards it to the leader. Build the image with
`--build-arg HARNESS_BUNDLE=bundle-forward` to select it.

`bundle-stepdown` drives the `register` family as `bundle` does and adds hook
5, `rqlite-harness stepdown`, a client that asks the leader to hand over
leadership. It sends `POST /leader?wait&redirect` to a node drawn at site
`rqlite.stepdown.via` and follows one redirect. The body is `{"id": "nI"}` for
a target drawn at `rqlite.stepdown.target` among the three nodes, or empty for
no target, which lets Raft pick the most caught-up follower. Raft answers
`leadership transfer timeout` when the transfer does not finish within one
election timeout, 1 second in rqlited. When the target accepts `TimeoutNow`
within that second, Raft waits one more election timeout for it to take over,
so the answer can then take about 2 seconds. On a timed-out answer the client
sends the same request again, up to a number of times drawn at
`rqlite.stepdown.retries` (0 to 2), each after a wait drawn at
`rqlite.stepdown.wait` (0 to 1 second in steps of 100 ms). The retry is ours. Each request, with its one redirect, has 10
seconds, so the hook runs for at most about 32 seconds. It appends each answer
to `/tmp/rqlite/stepdown.log` and exits 0 whatever the answers, or 1 when it
cannot open, write or close the log. The bundle's `heal` line makes the supervisor
count the hook as a cut, so it is a fault in force until the heal hook runs
after its window closes. The supervisor also holds that heal until every
running cut hook exits, so a stepdown still waiting on an answer when the last
cut window closes keeps an overlapping partition, isolation or delay in force
until it exits, unless a drawn `Hook` action for the heal hook lifts the fault
first. Build the image with `--build-arg HARNESS_BUNDLE=bundle-stepdown` to
select it.

`bundle-stepdown-oldest` is `bundle-stepdown` with hook 6,
`rqlite-harness stepdown-oldest`, which sends the same request with the same
retries, but its target is the voter whose log reaches furthest back: among
the nodes whose `/status` answers as a follower, the one with the lowest
compaction bound. The bound is the lower of `last_snapshot_index` and
`last_log_index` less the store's `trailing_logs`, or 0 while the log holds no
more than `trailing_logs` entries; it follows the compaction rule described
under `bundle-admin` below. It uses the current last index, so it is an upper
bound on what the node has deleted, and a node whose `/status` has no
`trailing_logs` counts as keeping no trailing entries. The three reads run one
after another with the 1-second status timeout each, so the hook can run about
3 seconds longer than hook 5. When no follower answers, the body is empty. A
new leader that still holds the entries a lagging follower is missing repairs
it with appends rather than a snapshot, so the hook is meant to make the
append repair after a failed snapshot restore more frequent. Two searches with
it, one on rqlite v10.3.0 and v10.3.1 and one on v10.2.7, did not show it
raising the rate of that repair, which is why it has its own bundle and the
other bundles do not spend draws on it. Build the image with
`--build-arg HARNESS_BUNDLE=bundle-stepdown-oldest` to select it.

`bundle-stepdown-load` is `bundle-stepdown` with `HARNESS_RQLITE_LOAD=50` on
the workload and the check, which turns on the register family's loads (`Register.Loads`) at
about one operation in 50. A load sends `POST /db/load` with a SQLite database
file to the client's node without `redirect`, so a follower forwards it to the
leader, and rqlite applies it as one Raft command that replaces every node's
database. The file is `/opt/harmony/load-template.sqlite`, built in the image
with the `kv`, `log` and `ready` tables, `ready` row 1 and one `kv` row per
register key whose value is a placeholder of the same length as a load value,
with `n` 1 and `h` 0. The client writes the load's value prefix over each
placeholder, so the file stays valid. HTTP 503, a redirect and the refusals
`append` treats as definite fail the load definitely; any other error leaves it
indeterminate. A load resets each row's `n` and `h` to the template's on every
node that applies it, so the replica comparison still sees equal metadata on
correct nodes. After a load rqlite takes its next snapshot in full, which
exercises the snapshot store's switch from incremental to full snapshots and
the restores that follow. `HARNESS_RQLITE_LOAD` takes 0 to 65535, is unset by
default, and is refused with `HARNESS_RQLITE_MODE=forward`. rqlite's other
whole-database client operation, `POST /boot`, needs a single-node cluster, so
no bundle drives it. Build the image with
`--build-arg HARNESS_BUNDLE=bundle-stepdown-load` to select it.

`bundle-leader` is `bundle` with a `role` line,
`role /opt/harmony/rqlite-harness leader`, so every pause the search draws,
and every parked pause made from one under `resume_park`, goes to the node
that `rqlite-harness leader` names when the pause opens instead of a node the
draw picks. The search still draws each pause's length and park.
`rqlite-harness leader` asks each node in order with `leaderOf`, the stepdown
facts' leader read, and prints the first leader it finds; the reads are
sequential, so leadership can move while they run and the name is the leader
one read saw. The whole search shares one 1-second status timeout, and
it exits 1 when no node reports a leader, which makes the pause a wait of the
same length ([supervisor README](../../consonance/harmony-linux/supervisor/README.md#role-pause)).
Kills, restarts, disk and clock faults keep their drawn node. `bundle`,
`bundle-forward`, `bundle-stepdown`, `bundle-stepdown-oldest`,
`bundle-stepdown-facts`, `bundle-admin` and `bundle-admin-facts` draw
node-indexed pauses. Build the image with
`--build-arg HARNESS_BUNDLE=bundle-leader` to select it.

`bundle-stepdown-facts` is `bundle-stepdown` with `HARNESS_RQLITE_FACTS=1` on
the stepdown hook and the workload, which then write four `Sometimes`
assertions of ours through the JSON record, each evaluated with its condition,
true or false, every time it is checked. Before each request the hook reads
the `/status` of the node drawn at `rqlite.stepdown.via` and, when that node
does not lead, of the node it names as leader. The leader is the node that
reports itself leader, with its term; when neither does, the leader and term
are unknown. The term is a sample taken before the request, and leadership can
move after it. Those reads are the only requests `bundle-stepdown` does not
send. A redirect names the request's next hop, and a request counts toward the
sampled leader only when one of its hops goes to that node. A timeout answered
by that hop to a request with a target is appended to
`/tmp/rqlite/stepdown-timeouts` as the sampled term and the target before the
hook logs the answer, so later hook runs read it. A request without a target
lets Raft choose the peer, so it is never a second transfer and its timeouts
are not kept. When the hook cannot read that file, or a line in it is not a
nonzero term and a node ID, `second_transfer` is false; when it cannot read or
append the file, the hook still sends its requests and exits 1. The register
client's facts read only the requests it already sends. A request counts as
sent once the client has written it, and as answered once an HTTP reply
arrives, whatever its status.

- `transfer_timeout` (ours): checked at each stepdown answer; holds when the
  answer is HTTP 500 with the error `leadership transfer timeout` itself.
- `second_transfer` (ours): checked once per stepdown request, just before its
  hop to the sampled leader is sent, or at its answer when no hop goes there;
  holds when a hop goes to the sampled leader and the file holds a timeout of
  the request's target in the sampled term. The hop can still fail or redirect
  after the check.
- `write_unanswered` (ours): checked once for each `write` and `cas`; holds
  when the last node the write was sent to gave no reply before the deadline
  or before the connection closed.
- `first_node_answers` (ours): checked at each request sent to a node that left
  a write unanswered, until it holds; holds when that node replies.

A third register fact, a different node leading in a higher term than the one
the write was sent under, is left out. The client would have to read a term
from `/status` before every write and poll the other nodes. That is added work
on the guest's one vCPU, and the reads sent to a paused leader are answered at
its resume, where the order that forms the `hashicorp/raft` issue 695
divergence is decided.

`bundle-admin` is `bundle` with a fifth hook, `rqlite-harness snapshot`, which
sends `POST /snapshot` to one node drawn at site `rqlite.snapshot.node`. Three
times in four it passes `trailing_logs=N`, with N log-uniform from 1 to 1023
(sites `rqlite.snapshot.exponent` and `rqlite.snapshot.offset`); otherwise the
request leaves the node's setting as it is. rqlite sets N as the node's Raft
`TrailingLogs` while the request runs and then restores the configured value,
so an automatic snapshot or a second request to the same node that compacts in
that time uses whichever value is set then. When the last index is above N,
compaction deletes entries from the first index through the snapshot index or
through N entries before the last index, whichever is lower, and deletes
nothing when the first index is already past that bound. The node answers 204
when it has nothing new to snapshot. The request goes to that node alone,
without `redirect`, and the hook waits 10 seconds for the answer. rqlite does
not stop the snapshot when the hook stops waiting, so a node can still be
writing it after the hook has logged a timeout and exited. Each call appends
the node, N and the answer to `/tmp/rqlite/snapshot.log`, and its outcome is
not part of the register model. The hook exits 0 whatever the answer, or 1
when it cannot open or write the log. As with `bundle-stepdown`, the `heal`
line makes the supervisor count the hook as a cut. It is a hook (ours) rather
than a client operation so that the search draws when it happens and no
request starts after faults end. A snapshot on the leader after the heal can
end a follower's stall: once the leader has compacted the entries the follower
lacks, replication sends the follower that snapshot instead. A client
operation would keep requesting such snapshots, so a stall could end before the
check 30 seconds after faults end could see it. Build with
`--build-arg HARNESS_BUNDLE=bundle-admin`.

`bundle-admin-facts` is `bundle-admin` with `HARNESS_RQLITE_FACTS=1` on the
snapshot hook, which then writes seven `Sometimes` assertions of ours through
the JSON record, each with its condition, true or false, once per hook run. The
hook reads every node's `/status` at once just before its request and again
after the answer, each read with a 1 second deadline. Those reads are the only
requests `bundle-admin` does not send, and they add no draw. A node that does
not answer holds the hook for up to that deadline at each of the two reads, so
a hook that a cut holds open can keep the cut up to 2 seconds longer than in
`bundle-admin`. The bundle also
sets `HARNESS_RQLITE_CONNECTIONS=1` on the workload, so the drive appends each
register process's drawn node to `/tmp/rqlite/connections` when the process
connects. A process connects when it starts and again only after an operation
outlives its deadline, so the last line for each process names the node it
sends to. The record is a sample: a hook that reads it while a process is
between its connect draw and its append sees that process's previous node. A
failed append goes to the drive's standard error and the connection goes
ahead, so the drive draws as it does without the record. The drive then
removes the file and appends nothing more in that run, because the file could
name a node a process has since left. A write sent to a follower cannot reach
a leader cut off from it: with `redirect`, the follower asks the leader for
its address before it answers. A missing file means either that no process has
connected yet, or that an append failed and the record was removed for the
rest of the run. When the hook
cannot read that file, or a line in it is not a process number and a node ID,
`client_on_node` is false and the hook exits 1 after its request. A node that
does not answer, or whose answer lacks a Raft state, term, commit index, last
log index or last snapshot index, makes every fact about it false, including
`client_on_node`. X is the node
the hook drew. The leader is another node that reports itself leader, the one
in the highest term when two do; when none does, the facts that need a leader
are false. The facts mark the steps by which a leader cut off with entries past
its commit index can compact past the index it shares with the new leader, so
that the new leader later sends it an older snapshot.

- `snapshot_on_deposed_leader` (ours): before the request, X reports a term
  below the leader's or names no leader.
- `stale_tail` (ours): before the request, X's last log index is above its
  commit index.
- `trailing_within_tail` (ours): the hook passed `trailing_logs` N, and before
  the request X holds at least N entries past its commit index.
- `client_on_node` (ours): before the request, at least one register process
  is connected to X.
- `snapshot_at_commit_with_tail` (ours): after the answer, X's last snapshot index equals its
  commit index and its last log index is above both.
- `leader_snapshot_below` (ours): after the answer, the leader's last snapshot
  index is below X's.
- `follower_compacted_ahead` (ours): `leader_snapshot_below` holds, X reports
  itself a follower, and X's last snapshot index rose across the request.

Build with `--build-arg HARNESS_BUNDLE=bundle-admin-facts`.

A read pinned to node `nI` in every bundle first runs
`UPDATE ready SET n = n + 1 WHERE k = 1` with `raft_index` through a random
node. It polls `nI`'s `/status` until `store.db_applied_index` reaches that
index, then reads from `nI` at level `none`, which answers from `nI`'s own
SQLite database. A `replicas` read on `nI` takes the same fence and selects
every row of `kv` at level `none`. Each copy's metadata is the row's write
count, `writes`, and its digest, `digest`. Equal values name one write, and
every correct node has applied the same writes to that key up to it, so both
agree. For equal values, equal digests mean the same multiset of applied
writes on that key, up to hash collision. A node that applied a write the
others never applied keeps a different digest after the key is written again,
which the value alone would no longer show, and the count alone would not show
once a retry of that write succeeds on the other nodes
([#1032](https://github.com/pH14/harmony/issues/1032)). A divergent Raft entry
that changed no row, such as a `cas` that did not match, leaves every replica's
state equal, so no comparison of replicas sees it; only a comparison of the
nodes' Raft logs does.

Every `/status` answer the adapter reads, for a pinned read's fence wait or
for the check's `Applied` query, also feeds one `Always` property (ours): a
node's `store.db_applied_index` never decreases while its process runs. The
process is named by `node.start_time`, which rqlited sets when it starts its
HTTP service, so a restart starts the value afresh, and an answer without the
field is not compared. A correct follower applies entries in order and
installs a leader's snapshot only when the leader has compacted entries the
follower lacks, so a restore moves the applied index forward. rqlited keeps
the old applied index until the restored database has replaced the old one,
so a restore reports no lower value on the way. Answers to concurrent requests
can arrive out of order, so an answer is compared only with the highest value
among the answers that arrived before its request was sent. An answer that
leaves the index out, as `/status` does while the store is not open, is not
compared. The property fails at most once per node process and names the
highest value and the lower answer. The drive and each check run in their own
processes, each with its own highest values, so the property sees a
regression only when one process reads the node before and after it. A node
that installs a snapshot older than its own applied state fails it.

`store.raft.last_snapshot_index` is not a state the node serves, and it can
fall while the state does not: hashicorp/raft records it both when a local
snapshot finishes persisting and when a remote install completes, and rqlite
lets the two overlap, so a local snapshot that finishes after a newer install
sets the index back.

A register write is a definite failure on a dial error, an HTTP status other
than 200 and 500, a 500 with body `leader not found`, a response error
`not leader` or `store not open`, or a statement error. An append is a
definite failure only on a dial error. Other write errors are indeterminate,
and read errors are definite. The Dockerfile knows the source SHA-256 of
`v10.2.7`, `v10.3.0`, `v10.3.1`, `v10.6.2` (default), `v10.7.0` and
`v10.7.1`; pass `RQLITE_SOURCE_SHA256` for other versions.

Every node runs with rqlited's default snapshot settings: a Raft snapshot once
8192 entries follow the last one, checked every 10 seconds through v10.3.1 and
every 5 seconds in v10.6.2 and later, or once the SQLite WAL reaches 4 MiB.
After a snapshot rqlited keeps 1.25 times the entry threshold in the log, so
with the default a follower installs the leader's snapshot only when it falls
10,240 entries behind, which a search's executions do not reach. Build with
`--build-arg RQLITE_RAFT_SNAP=N` to pass `-raft-snap N` and
`--build-arg RQLITE_RAFT_SNAP_INT=D` to pass `-raft-snap-int D` (whole
numbers of `ns`, `us`, `ms`, `s`, `m` or `h`, such as `1s` or `1m30s`) to every
node; the build rejects any other value. In a guest the `bundle` workload
commits about 7 entries a second, so with `RQLITE_RAFT_SNAP=64` and
`RQLITE_RAFT_SNAP_INT=1s` each node snapshots about every 10 seconds, and a
follower that misses more than 80 entries, about 12 seconds of writes, catches
up by installing the leader's snapshot.

Search every bundle with both hook options of the
[faults package](../faults/README.md) on:

```toml
[workload.options]
hooks_replace_waits = true
hold_hooks = true
```

A follower that forwards a request gives the leader 30 seconds to answer and
then resends it once on a new connection. A forwarded append is therefore
applied twice only when a cut of the follower-to-leader link outlasts that
deadline and lifts soon after, and the options make such cuts common. On
v10.6.2 `bundle-forward` with `ram_mib = 2048`, searches with both options on
found a duplicated append in each of four seeds, within 2,391 to 7,192 guest
seconds. Four seeds with both off found none in 17.6 guest hours.

Set `ram_mib = 2048` under `[runner.options]`. The node disks live in guest
memory, and their pages grow with the distinct blocks a path writes,
filesystem metadata and journal included, not with the size of the database.
ext4 is formatted and mounted there without discard, so a deleted file's
blocks keep their pages. Each node can use up to 256 MiB for its data disk and
up to 256 MiB for its replay base, which allocates pages as compactions and
power losses apply writes to it. The supervisor compacts a write log once a
check finds 64 MiB in it; the log can grow past that before a check or while
a fold runs. Allowing 64 MiB per log, three nodes come to about 1.7 GiB of
disk pages, and with the 380 MiB of other guest memory measured below
(anonymous, shared, slab, kernel stacks and page tables) to about 2.1 GiB,
more than a 2048 MiB guest as well as a 1024 MiB one. 2048 MiB is headroom
for the path lengths measured, not a bound. At `ram_mib = 1024`, where the
guest reports 978 MiB of RAM, replays of v10.7.1 search paths applied every
action with no out-of-memory kill, but available memory fell to 284 MiB after
188 actions of `bundle-stepdown` and to 225 MiB after 471 actions of
`bundle-stepdown-facts`, below the 256 MiB margin chosen for this setting.
After the 471 actions the three filesystems reported 7 to 10 MiB used each,
while the guest RAM left after subtracting free memory, buffers, page cache,
anonymous memory, slab, kernel stacks and page tables, where RAM disk pages
fall, was 361 MiB, up from 171 MiB after 100 actions. These readings fit pages
accumulating for distinct blocks written; they leave the split among data
disks, replay bases and logs undetermined. Reducing node disk memory is open
work: reclaiming discarded blocks on both the data disk and the replay base,
smaller node disks, or a replay base that shares pages with the data disk.

## etcd

`targets/etcd` drives the `register` family through the etcd v3 JSON gateway
(`/v3/kv/put`, `/v3/kv/range`, `/v3/kv/txn`) with Go's HTTP client, so no
client library retries a request; Go's transport only resends a request on a
new connection when a reused connection failed before any of it was written. The default `bundle` runs three members at
10.77.0.1-3 (client port 2379, peer port 2380) in `harness-net` namespaces
with the four network hooks. `bundle-single` sets `HARNESS_ETCD_MEMBERS=1` and
runs one member on 127.0.0.1 without `harness-net`, which needs two nodes.
Data lives under `/tmp/etcd/<member>` and logs in `/tmp/etcd/<member>.log`,
which both bundles declare with `log` lines. `bundle-single` also makes the
member's data directory a 256 MiB node disk: etcd preallocates a 64 MiB WAL
file. Members use etcd's default flags unless the bundle adds more: `node.sh`
passes every argument after the member index and count to etcd. `node.sh` also
starts every member with `ETCD_VERIFY=all`, so etcd checks its own backend and
raft invariants as it runs and panics when one fails; a failed check stops the
member, which the harness then reports as a node that exited without an injected
fault. That report is not made for the rest of an execution once a disk window
has opened on the node, nor for a member that dies while it restarts after an
injected fault and before its ready probe passes, so in both cases a failed
check shows only as the panic in the member's log. Measured on v3.6.4 with
three members and no node disks, the checks add no measurable wall time and
about 5% to peak memory.
`bundle-snapshot` runs three members with `--snapshot-count 10` and
`--snapshot-catchup-entries 10`, so a member that falls behind by a few
writes is sent a snapshot rather than log entries, and sets
`HARNESS_ETCD_DEFRAGMENT=20` for the driver. etcd 3.5 does not accept
`--snapshot-catchup-entries`, so the image build refuses a bundle that passes
it on a 3.5 release; build it with `--build-arg HARNESS_BUNDLE=bundle-snapshot
--build-arg ETCD_VERSION=v3.6.9` or another 3.6 release.

`write` is a put, `read` is a range on one key with etcd's default
linearizable consistency, and `cas` is a transaction that compares the value
and puts on success. Each operation goes to one member drawn from the SDK
stream, so reads and writes reach followers as well as the leader. Members are
named `m1` to `mN`. A read pinned to member `mI` first puts key `fence-mI`
through `mI`. A member answers a put only after it has applied it, and it
applies entries in log order, so the member then holds every write
acknowledged before the read started. The read is then a serializable range on
`mI`, which answers from `mI`'s own store. A `replicas` read on `mI` takes the
same fence and runs one serializable range over the keys. Each key's metadata
is `create_revision`, `mod_revision` and `version`. `bundle-single` has one
member, so its check skips the replica comparison. The gateway
omits `succeeded` from a transaction whose compare failed, which is a definite
failure. A write is a definite failure only when the dial fails or, with a
defragment, its deadline passed before it was sent; every other write error is
indeterminate. Read errors are definite. `ready` passes once a
put succeeds through any member.

`HARNESS_ETCD_WATCH=N` turns on the register family's watches (`Register.Watch`)
over the keys from `k` to `l`. A watch streams `/v3/watch` from its start
revision and splits its time into one to three segments drawn from the SDK
stream. Each segment after the first goes to a newly drawn member and resumes
from the revision after the highest delivered event, so a watch fails over the
way a client does after its member restarts or is cut off. A segment that
breaks hands over to the next, and events delivered before an error are kept.
A watch that delivered nothing and met a segment error fails definitely,
since it changes no key; one whose segments all ran to their ends succeeds,
even with no events. A
frame with an event that has no key or revision ends its segment with an
error. Writes and `cas` operations return the response
header's revision. The `history` read on `mI` finds the highest
`mod_revision` with a serializable range on `mI`, then streams a watch from
revision 1 on `mI` until a frame delivers that revision, keeping every event
of the frame. `bundle-watch` is the
three-member bundle with `--snapshot-count 10 --snapshot-catchup-entries 10`
on each member, so a follower that falls behind is sent a snapshot, and
`HARNESS_ETCD_WATCH=4` on its drive and check lines; like `bundle-snapshot`, it
needs a 3.6 release.

The adapter also asserts an always property of its own: a linearizable
request's response revision is never below a revision acknowledged before the
request was sent. Puts, the compare-and-swap transaction and ranges without
`serializable` are linearizable. "Acknowledged before the request was sent"
means acknowledged before the adapter samples, just ahead of the HTTP call,
the highest header revision this process has seen in a checked answer; an
acknowledgment that lands between the sample and the request reaching the
wire is not part of that request's floor. When a checked answer arrives, its
header revision is compared with the sample and then raises the highest
revision. A compare-and-swap whose compare failed is a successful answer, so
it is checked and can raise the highest revision. An HTTP error or an error
body leaves the highest revision unchanged. Serializable ranges, including pinned and `replicas`
reads, answer from one member's store, which may lag, so they are exempt. The
highest revision belongs to one harness process, so `ready`, `drive` and each
`check` start from zero. The property catches a stale linearizable read even
when the key's value has not changed since, which the register check cannot
see; it cannot see a stale value returned under a current header revision.

With `HARNESS_ETCD_DEFRAGMENT` set to N, one operation of the `drive` in N,
drawn at the `etcd.defragment` site, first sends `/v3/maintenance/defragment`
to the operation's member; `check` and `ready` neither read nor validate the
variable. N is 0 (off) to 65,535, the largest bound for which the draw is a
host choice. The client waits at most 2 seconds and at most half of the
operation's remaining time for the defragment; etcd may keep defragmenting
after the client stops waiting. It changes no key, so it is not journaled and
its error is ignored; an operation whose deadline passed during it fails
definitely, because its own request was never sent. A defragment that loses
data shows up in the pinned reads and the replica comparison when the member
that lost it answers them before it recovers the data.

The guest has one vCPU, which three members and the driver keep busy, so
the driver's operation mix sets how fast the Raft log grows. With the default
bundle, about 6 entries are applied per guest second with no faults. A bundle
that needs more entries per guest second, such as one that waits for etcd 3.6's
default snapshot count of 10,000 (100,000 in 3.5), can set two driver variables.
`HARNESS_ETCD_WRITES_ONLY=1` makes the drive draw only writes and
compare-and-swaps (`Register.NoReads`), plus watches when
`HARNESS_ETCD_WATCH` is set. Linearizable reads cost a ReadIndex
round on every member and add no entry. The check still makes its own reads: an
unpinned read and a read pinned to each member of the register's first key,
and the replica comparison over every key. The register checker still checks
the writes and compare-and-swaps of the drive against those reads, and the
revision property still checks every put and transaction of the drive. A
stale read that would have happened during the drive and is gone by the check
is not seen.
`HARNESS_ETCD_KEEPALIVE=1` keeps one idle connection per member open for each
client, rather than dialing for each operation; a connection goes to one
member and closes with its client. The network hooks cut links between
members, not between the driver and a member, so they do not change which
connection a request uses. A request to a killed member that was written to a
kept connection before the member died and gets no answer is indeterminate.
When the kept connection had already failed before the request was written,
Go discards it or redials, and a refused dial is definite as without
keep-alive. With
both variables, `--processes 16` and `--max-pause 2ms`, the members apply
about 14 entries per guest second with no faults. More processes do not
raise the rate further, because the vCPU is already saturated.

The Dockerfile knows the source SHA-256 of `v3.5.2`, `v3.5.3`, `v3.5.4`
(default), `v3.5.5`, `v3.5.27`, `v3.5.28`, `v3.6.1`, `v3.6.2`, `v3.6.4`,
`v3.6.5`, `v3.6.8` and `v3.6.9`; pass `ETCD_SOURCE_SHA256` for other versions.
Choose another bundle with `--build-arg HARNESS_BUNDLE=bundle-single`,
`bundle-snapshot` or `bundle-watch`; the last two need a 3.6 release.

## Redis-Raft

`targets/redisraft` drives the `register` family against three `redis-server`
nodes at 10.77.0.1-3 (port 6379) in `harness-net` namespaces, each loading the
[Redis-Raft](https://github.com/RedisLabs/redisraft) module with its default
settings: quorum reads, an fsync of the Raft log before each acknowledgement,
and no follower proxy. Node `nI` has module id `I`, keeps its Raft log and
snapshot under `/tmp/redisraft/nI` on a 256 MiB node disk and logs to
`/tmp/redisraft/nI.log`. The bundle declares both, and the four network hooks.

`ready` forms the cluster once per execution: `RAFT.CLUSTER INIT` on `n1`,
`RAFT.CLUSTER JOIN 10.77.0.1:6379` on `n2` and `n3`, then waits until `n1`
reports three voting nodes in `RAFT.INFO` and writes `/tmp/redisraft/formed`.
Every probe then passes once a `SET` succeeds through any node.

`write` is `SET`, `read` is `GET` and `cas` is an `EVAL` script that sets the
new value only when the key holds the old one. Each operation goes to one node
drawn from the SDK stream over a new connection, and the client follows one
`-MOVED` redirect to the leader. A write or `cas` is a definite failure on a
dial error or a `MOVED`, `NOLEADER`, `NOCLUSTER`, `LOADING` or `ERR not leader`
reply, which Redis-Raft sends before it appends the command to the log. Other
write errors are indeterminate, and read errors are definite. Every command on
a follower answers `-MOVED`, so the adapter pins no reads and the check skips
the replica comparison.

The image builds Redis, Redis-Raft and Redis-Raft's raft, hiredis and libuv
submodules from pinned commits with clang `trace-pc-guard` coverage. Redis
links the C forwarding shim and exports its callbacks to the module.
`REDIS_COMMIT` defaults to `f88f866`, and `REDISRAFT_COMMIT` to `dfd91d4`, the
fix for [#18](https://github.com/RedisLabs/redisraft/issues/18) and
[#19](https://github.com/RedisLabs/redisraft/issues/19). Pass
`REDISRAFT_COMMIT=8da0c777e5d6865435115725241a50c6798ed185`, its parent, to
build the version with those bugs. The raft submodule comes from
`RedisLabs/raft`, since the recorded `yossigo/raft` URL no longer resolves.
`/symbols/sources` lists the commit of every tree.

Both commits mishandle a failed Raft log write. `RaftLogAppend` advances the
log index before its `fflush` and `fsync` succeed, and the failed bytes stay
buffered and reach the file later. Each append the leader retries during a
`DiskError` window on a follower therefore adds another copy of one entry,
with the leader's term, at the follower's next index. After the follower
restarts it applies those copies in place of the leader's entries. The copies
carry the same term as the leader's entries at those indexes, so the Raft
consistency check never replaces them, and the cluster can lose acknowledged
writes. A search with the default fault alphabet finds this as a
linearizability violation on `dfd91d4` too, with a `DiskError` among the
shrunk faults.

## Consul

`targets/consul` drives the `register` family through the Consul KV HTTP API
with Go's HTTP client, so no client library retries a request. Three servers
`n1` to `n3` run at 10.77.0.1-3 (HTTP port 8500) in `harness-net` namespaces
with `-bootstrap-expect 3`, data under `/tmp/consul/<node>` on a 256 MiB node
disk and logs in `/tmp/consul/<node>.log`; the bundle declares both and the
four network hooks. `consul.hcl` turns off the update check, which needs the
internet, and sets `raft_multiplier = 1`, the value Consul recommends for
production, so elections take about a second as in the other targets. Every
other setting is Consul's default.

`write` is `PUT /v1/kv/<key>`, `read` is `GET /v1/kv/<key>?consistent` and
`cas` is `PUT /v1/kv/<key>?cas=<ModifyIndex>`. Each operation goes to one
server drawn from the SDK stream, and a follower forwards it to the leader.
Consul's [consistency modes](https://developer.hashicorp.com/consul/api-docs/features/consistency)
page states that the `consistent` mode is strongly consistent without
caveats: the leader verifies with a quorum of peers that it is still leader
before it answers. The `default` mode skips that check and can return stale
values during a leader change, so the adapter never uses it.

A `cas` from `old` uses the ModifyIndex the client last read for `old`. Values
are unique per operation, so that index names the one write that stored
`old`. When the client has not read `old`, it first reads the key in the
`consistent` mode and fails definitely unless the key holds `old`. A `cas`
answered `false` is a definite failure. A write is a definite failure only
when the dial fails; every other write error is indeterminate. Read errors are
definite.

A read pinned to node `nI` writes a fresh key `fence-nI-<token>` through
`nI`, then polls that key with `?stale` on `nI` until it returns the written
value. Each read uses its own key, because a check runs a pinned read and a
`replicas` read on the same node at once. A server applies committed entries in log order, so `nI` then holds
every write acknowledged before the read started. The read is then a `stale`
get on `nI`, which a server answers from its own state store. A `replicas`
read on `nI` takes the same fence and lists every key with `?recurse&stale`.
Each key's metadata is `create_index` and `modify_index`, the Raft indexes
Consul records with the entry, which are the same on every server.
`ready` passes once a put succeeds through any server.

The Dockerfile knows the source SHA-256 of `v2.1.0` (default); pass
`CONSUL_SOURCE_SHA256` for other versions.

## Tarantool

`targets/tarantool` drives the `register` family against a three-instance
Tarantool replica set (`n1` to `n3` at 10.77.0.1-3, port 3301) in
`harness-net` namespaces, through
[go-tarantool](https://github.com/tarantool/go-tarantool) v3. `config.yaml` is
Tarantool's declarative configuration: Raft failover
(`replication.failover: election`), the MVCC transaction manager, and WAL,
snapshot and vinyl files under `/tmp/tarantool/<node>` on a 256 MiB node disk.
Logs are `/tmp/tarantool/<node>.log`. The bundle declares both and the four
network hooks. Three settings differ from the defaults: `wal.mode: fsync`,
since the default `write` mode acknowledges a transaction before it reaches
the disk; `election_timeout: 1` (default 5 s), for elections about as fast as
in the other targets; and `memtx.memory` 64 MiB, so three instances fit in the
guest. `harness.lua` creates the synchronous space `kv` on whichever instance
is leader and defines the functions the adapter calls.

`write` is a `replace` in `kv` and `cas` is a transaction that reads the key
and replaces it only when it holds the old value. Each operation goes to one
instance drawn from the SDK stream. A follower answers a write with
`ER_READONLY` before it has any effect, so the adapter asks that instance for
`box.info.election.leader_name` and sends the write there once. `ER_READONLY`,
`ER_TRANSACTION_CONFLICT`, `ER_NO_SUCH_PROC` (an instance that has not loaded
`harness.lua` yet), a `cas` that finds another value and a failed connect are
definite failures; other write errors are indeterminate. `read` is
a `get` in a transaction begun with `txn_isolation = 'linearizable'`. The
[MVCC transaction mode](https://www.tarantool.io/en/doc/latest/platform/atomic/txn_mode_mvcc/)
page defines a linearizable read as one that reflects every write whose
response arrived earlier, and states that `box.begin` with this level waits
until the instance has heard from enough peers to be sure of that. Read errors
are definite. The client registers go-tarantool's UUID extension, because an
`ER_READONLY` error carries the leader's UUID.

A read pinned to node `nI` writes a fresh key `fence-nI-<token>` through the
leader, then reads the fence and the key on `nI` at the `read-confirmed` level
until the fence appears. Each read uses its own key, because a check runs a
pinned read and a `replicas` read on the same node at once. That level shows only transactions the
quorum confirmed, from `nI`'s own copy, and an instance applies confirmed
transactions in log order. A `replicas` read on `nI` reads every key the same
way. Tuples carry no version, so copies hold values alone. `ready` passes once
a write succeeds through any instance.

The Dockerfile clones tag `3.8.1` (default) with its submodules and checks the
commit. It builds with clang 19 from Bookworm backports and `trace-pc-guard`
coverage, and links the C forwarding shim. Tarantool links Bookworm's
`libssl3`; `tarantool-x86_64.txt` reviews the entropy instructions in that
`libcrypto.so.3`, and the image drops OpenSSL's legacy provider, which
Tarantool never loads. A new `libssl3` package changes the digest, and the
reviews must be redone.

## SummitDB

`targets/summitdb` drives the `register` family through SummitDB's Redis
protocol with a small RESP client in the adapter, so no client library retries
a command. Three servers `n1` to `n3` run at 10.77.0.1-3 (port 7481) in
`harness-net` namespaces, data under `/tmp/summitdb/<node>` on a 256 MiB node
disk and logs in `/tmp/summitdb/<node>.log`; the bundle declares both and the
four network hooks. `n1` starts alone and elects itself. `n2` and `n3` start
with `-join 10.77.0.1:7481`. A server exits when its join request fails, so
`node.sh` first runs `summitdb-harness wait-leader` until `n1` names a leader.
A server that already has `raft.db` knows its peers and skips the wait.
Durability and consistency stay at SummitDB's default, `high`.

`write` is `SET`, `read` is `GET` and `cas` is an `EVAL` script that compares
and sets inside one Raft command. Each operation goes to one server drawn from
the SDK stream. A follower answers `TRY <leader>`, and the adapter follows that
redirect once. The
[Read Consistency](https://github.com/tidwall/summitdb#read-consistency)
section of SummitDB's README states that with `--consistency high` only the
leader accepts reads, and the Raft log index is incremented "to guarantee no
stale data". In the source (`finn.raftLevelGuard`) the leader applies an empty
command through Raft and answers the read from its own state after that
command is applied.

A write or `cas` is a definite failure when the dial fails or the reply is
`TRY`, `ERR leader not known`, `ERR raft not ready` or `ERR unknown command`.
Every other write error is indeterminate. A `cas` answered `differs` is a
definite failure. Read errors are definite. Reads go only through the leader,
so the adapter pins no reads and the check skips the replica comparison.
`ready` passes once every server names the same leader and that leader applies
a `SET`.

The Dockerfile clones a fixed commit. SummitDB has no `go.mod` and vendors its
dependencies, so it builds in GOPATH mode. Every package outside the standard
library sits under `github.com/tidwall/summitdb`, the vendored Raft, FastLog
store and `buntdb` packages among them, and each one is instrumented.

## dqlite

`targets/dqlite` runs three dqlite nodes at 10.77.0.1-3, port 9001, in
`harness-net` namespaces with the four network hooks. `node/dqlite-node.c` is a
small C program that starts one node with `dqlite_node_create` and
`dqlite_node_start` and waits for `SIGTERM`. It sets the network latency to
70 ms, which gives a 1,050 ms election timeout and a 105 ms heartbeat. Each
node's data directory `/tmp/dqlite/<node>` is a 256 MiB node disk, and its log
is `/tmp/dqlite/<node>.log`. Node 1 bootstraps a one-node cluster on its first
start. The first `ready` probe adds nodes 2 and 3 as voters and creates the
tables. Every probe then needs one committed `UPDATE ready SET n = n + 1`.

The Dockerfile builds libuv, canonical/raft at `RAFT_COMMIT` and dqlite at
`DQLITE_COMMIT` (default 1f49444, December 2022) as static libraries with clang
`trace-pc-guard` coverage and links them into `dqlite-node` with Debian's
static SQLite. Pass another `RAFT_COMMIT` to compare raft versions under the
same dqlite. The build applies the `src` changes of raft commit `RAFT_BACKPORT`
(default 35479fc, raft PR #367) on top of `RAFT_COMMIT`. Without it a follower
whose term changes while it writes entries to disk sends the append result to
a null leader address and crashes (raft issues #339 and #350), and a search
stops at that crash within minutes on raft commits from late 2022. Pass an
empty `RAFT_BACKPORT` to build `RAFT_COMMIT` unchanged.

The adapter drives the `log` family with the pure-Go
[go-dqlite](https://github.com/canonical/go-dqlite) driver and no
`database/sql` layer, because `database/sql` retries a statement after the
driver reports a bad connection. Each process keeps one connection to the
leader. It asks the nodes for the leader in a rotation that starts at a node
drawn from the SDK stream. `append` inserts a row into table `log`, whose
`AUTOINCREMENT` row id is the position, and `read` selects every value ordered
by row id. dqlite serves both only on the leader, so the adapter has no pinned
reads. The driver reports a lost connection, a lost leadership and a deposed
leader with the same error, so an append is a definite failure only when no
connection to a leader opens. Read errors are definite. The driver returns a
large result in batches and reports a connection that closes between batches
as an error that wraps `io.EOF`, so only a bare `io.EOF` ends a read.

dqlite answers a query from the leader's own database, with no Raft round trip
when that database has applied the whole log. A deposed leader that has not
yet stepped down therefore answers from stale state; a native run with faults
showed reads that missed 167 acknowledged appends. After each query the
adapter asks the other nodes for their leader, and the read counts only when
one of them names the node that answered. That node has accepted no entry
from a later leader, and with three nodes a later leader commits nothing
without it or the answering node.

## Oxia

`targets/oxia` drives the `register` family against
[Oxia](https://github.com/oxia-db/oxia) `v0.16.11`: three data servers `n1` to
`n3` at 10.77.0.1-3 (public port 6648, internal port 6649) and one
coordinator `c` at 10.77.0.4, each in its own `harness-net` namespace. The
coordinator keeps the cluster status in `/tmp/oxia/c/cluster-status.json`
(the `file` metadata provider) and reads `cluster.yaml`: namespace `default`
with one shard and replication factor 3. Data servers keep their WAL and
Pebble database under `/tmp/oxia/<node>` and run with the shipped defaults
(WAL sync on) except a 16 MiB read cache. Each node directory is a node disk
(256 MiB for data servers, 32 MiB for the coordinator), and each node logs to
`/tmp/oxia/<node>.log`. Oxia documents that operations on a single key are
linearizable and that a write is acknowledged only after a quorum of replicas
has persisted it.

Each process uses the upstream Go client (`oxia.NewSyncClient`) dialed to a
data server drawn from the SDK stream. The client learns shard leaders from
that server and retries unavailable, not-leader and closed-stream errors
itself. After any other error the adapter closes the client and dials again on
the next operation. `write` is `Put`, `read` is `Get` and `cas` is `Put` with
`ExpectedVersionId`, using the version the client last saw for the old value,
or a `Get` when it has none. `ErrUnexpectedVersionId` is a definite failure,
`ErrKeyNotFound` reads as no value, other write errors are indeterminate and
read errors are definite. The client reads only from shard leaders, so the
adapter pins no reads and the check skips the replica comparison. `ready`
passes once a `Put` succeeds through any data server.

The image builds `oxia` from the release source with Go 1.26, which the
`cockroachdb/swiss` dependency requires, through the Antithesis Go
instrumentation. `cpuid-xgetbv.sh` replaces `klauspost/cpuid` in both the
server and the harness with a copy whose `XGETBV` clears ECX: admission
accepts `XGETBV` only after a provable zero selector, and every caller passes
0.

`v0.16.11` and `v0.18.0-rc4` can report a `cas` that took effect as
`ErrUnexpectedVersionId`. When a restarted coordinator fences the shard
leader, the leader answers its pending writes with a retryable error, and the
next term still commits them. The client then retries the conditional `Put`,
and the retry fails its version check against the write it made itself. The
WAL then holds the same `Put` twice, and the register check reports a
linearizability violation. About 4 in 20 redrawn variants of the shrunk run
fail on `v0.16.11` and 2 in 20 on `v0.18.0-rc4`.

Set `ram_mib = 2048` under `[runner.options]`. The node disks live in guest
memory, and 1024 MiB cannot hold the four full disks (800 MiB) and Oxia.

## Garage

`targets/garage` drives the `register` family without `cas` against
[Garage](https://garagehq.deuxfleurs.fr/) `v2.4.1`, an S3-compatible object
store, on three nodes `n1` to `n3` at 10.77.0.1-3 (S3 port 3900, RPC port
3901) in `harness-net` namespaces. Each node keeps its metadata (LMDB, the
default engine) and data blocks under `/tmp/garage/<node>` on a 256 MiB node
disk and logs to `/tmp/garage/<node>.log`. `setup.sh` writes each node's
configuration from `garage.toml.in`: replication factor 3,
`consistency_mode = "consistent"`, and `metadata_fsync` and `data_fsync` on.
Garage documents that the consistent mode chooses read and write quorums so
that reads see every completed write (read-after-write consistency). Both
fsync settings are off by default, and the documentation says a power cut can
then lose recent writes, so the target turns them on.

`ready.sh` forms the cluster once per execution: `n1` connects to `n2` and
`n3`, assigns the three nodes 100 MB each in zone `dc1`, applies layout
version 1, imports a fixed access key and creates bucket `harness` with read,
write and owner permission for it. It then marks `/tmp/garage/formed` and runs
the adapter's `ready`, which passes once a `PutObject` succeeds through any
node.

Each operation goes to a node drawn from the SDK stream through
[minio-go](https://github.com/minio/minio-go) with path-style requests and
one attempt per request. `write` is `PutObject` and `read` is `GetObject`; a
`NoSuchKey` error reads as no value. Garage has no conditional `PutObject`, so
the family runs without `cas`. A write is a definite failure only when the dial
fails, since Garage reports an error after a write that reached fewer nodes
than the quorum and keeps it on those nodes. Read errors are definite. The S3
API reads through a quorum, so the adapter pins no reads and the check skips
the replica comparison.

The register checker reports linearizability, which is stronger than
Garage's promise. Read-after-write consistency is the stale-read property
(`register: no read returns a value older than an acknowledged earlier
write`). A linearizability violation with no stale read can come from a read
that saw a write still in progress, which the promise allows.

The image builds `garage` from the release source with Rust 1.97.0,
`trace-pc-guard` coverage and the `antithesis-instrumentation` crate, which
the build adds to the `garage` crate and references from `main.rs`. The lock
file gains only that crate. Admission accepts `XGETBV` only after a provable
zero selector. `sodium-xgetbv.sh` rewrites the one `XGETBV` in the libsodium
copy that `libsodium-sys` builds so that it clears ECX itself, and
`cpuid-xgetbv.sh` does the same for `klauspost/cpuid` in the harness. Both
callers request only XCR0.

`v2.4.1` writes `node_key` and `cluster_layout` with a truncating
`File::create` and no fsync or rename, so `metadata_fsync` does not cover
them. A power loss within the ext4 writeback delay after a node first starts
leaves `node_key` empty. The node then panics with `Corrupt node_key file`
on every start, and the supervisor reports an unexpected node death. The
shrunk run has that one power loss. All 20 redrawn variants leave the file
empty, and 19 of them fail.

Set `ram_mib = 2048` under `[runner.options]`. The node disks live in guest
memory, and 1024 MiB cannot hold three full 256 MiB disks and Garage.

## OpenBao

`targets/openbao` drives the `register` family against
[OpenBao](https://github.com/openbao/openbao) `v2.7.1` with integrated
storage (Raft) on three nodes `n1` to `n3` at 10.77.0.1-3 (API port 8200,
cluster port 8201) in `harness-net` namespaces. `setup.sh` writes each node's
configuration from `bao.hcl.in`: a `raft` storage path under `/tmp/bao/<node>`
on a 256 MiB node disk, `retry_join` toward all three nodes, a `static` seal
with a fixed test key so a restarted node unseals itself, and
`disable_standby_reads`. Each node logs to `/tmp/bao/<node>.log`. OpenBao
documents that integrated storage commits an entry once a quorum stores it
durably and that writes return only after they are committed and applied.
Standby reads are eventually consistent by default, so the target turns them
off and every request reaches the active node.

`ready.sh` initializes the cluster once per execution through `n1` with one
recovery share, keeps the root token in `/tmp/bao/token`, mounts KV version 2
at `secret/`, and then runs the adapter's `ready`, which passes once a write
succeeds through any node.

Each operation goes to a node drawn from the SDK stream over a new HTTP
connection, and the client follows no redirects. A standby whose forwarded
request fails answers `307` toward the active node, and the forwarded request
may already have committed, so a redirected write is indeterminate. `write` and `read` use `secret/data/<key>`. `cas` writes with
`options.cas` set to the version that stored the old value, from the
versions the client has seen or from a read. A `check-and-set parameter did
not match` answer and a failed dial are definite failures, other write errors
are indeterminate and read errors are definite. The check also pins one read
to each node. A standby forwards it to the node it takes for active, and a node
that still takes itself for active answers from its own state, with no
leadership check. The per-node stale-read property covers those reads. The
check skips the replica comparison.

`bundle-api` runs the same operations through the upstream Go client
(`api/v2`) with its default retries and redirect handling, so the history
shows what an application on that client observes. A check-and-set conflict
is a definite failure there, and every other write error is indeterminate.
Build it with `HARNESS_BUNDLE=bundle-api`.

`v2.7.1` serves stale reads from a paused active node. After a pause longer
than the election timeout, the other nodes elect a new leader and acknowledge
newer writes, while the resumed node still takes itself for active for about
3 s. It answers reads from its own state, which has no leadership check, and
steps down only once in-flight requests finish. About 13 in 20 redrawn
variants of a run that pauses the active node fail the per-node stale-read
property. A network partition of the active node does not show it, because the
partitioned leader's lease expires first.

The upstream Go client reports `ErrSecretNotFound` for a secret that exists
when a standby answers a second `307` during a leader change. The client
follows one redirect, treats the second `307` as success, and parses its empty
body as no secret. About 12 in 20 redrawn variants of a run with one power
loss of every node fail under `bundle-api`.

The image builds `bao` from the release source with Go 1.27 and the
`openbao` build tag, without the web UI, through the Antithesis Go
instrumentation. `cpuid-xgetbv.sh` replaces `klauspost/cpuid` with a copy whose `XGETBV`
clears ECX: admission accepts `XGETBV` only after a provable zero selector,
and every caller passes 0.

Set `ram_mib = 2048` under `[runner.options]`. The node disks live in guest
memory, and the release image needs more than 1 GiB to unpack.

## Xline

`targets/xline` drives the `register` family against
[Xline](https://github.com/xline-kv/xline) `master` (`71479a4f`) on three
members `n1` to `n3` at 10.77.0.1-3 (client port 2379, peer port 2380) in
`harness-net` namespaces. Each member keeps its RocksDB state machine and its
CURP log under `/tmp/xline/<node>/data` on a 512 MiB node disk and logs to
`/tmp/xline/<node>.log`. `n1` starts with `--is-leader` only while its data
directory is missing, since a restarted member already holds its term and
vote. The CURP log preallocates 64 MiB segment files and opens a new one at
every start, so 256 MiB disks fill after a few restarts.

Xline serves the etcd v3 API. A `Range` with `serializable` unset is
linearizable and goes through CURP; a serializable `Range` answers from the
member's own state. The adapter uses the etcd API client. `write` is `Put`,
`read` is a linearizable `Range` and `cas` is a `Txn` that compares the value
and puts on success. Each operation goes to one member drawn from the SDK
stream over a new connection. A failed `cas` compare and a failed dial are
definite failures, and other write errors are indeterminate. The replica
comparison first writes a fresh key `fence-nI-<token>` through member `nI`
and polls it with a serializable `Range` on `nI` until it returns the written
value. A member applies committed entries in log order, so its state then
holds every write acknowledged before the comparison started, and a member cut
off from a quorum fails the fence instead of answering from stale state. The
comparison then reads each member with a serializable `Range` and compares
values, `create_revision`, `mod_revision` and `version`. `ready` passes once a
`Put` succeeds through any member.

The image builds `xline` with Rust 1.97.0, `trace-pc-guard` coverage and the
`antithesis-instrumentation` crate, which the build adds to the `xline` crate
and references from `main.rs`. The source targets Rust 1.74, so the build caps
lints at warnings.

On `71479a4f` and `v0.7.0` a restarted member can apply its log a second time.
Xline writes the state machine to RocksDB without sync and relies on the
fsynced CURP log, so after a power loss each member replays its whole log in
one after-sync batch. `after_sync` in `crates/curp/src/server/cmd_worker`
applies the batch's commands first and stores the highest command index as
the applied index. It then applies the batch's other entries, such as the
node-state entries at indexes 1-3, and each of them stores its own lower
index. The next restart of that member replays every command after that
index again, so its `mod_revision` and `version` grow past the other members'
and the replica comparison fails. The shrunk run has a power loss of all
nodes, a kill of `n1` and a restart of `n3`. 12 of its 20 redrawn variants
fail.

Set `ram_mib = 3072` under `[runner.options]`. The node disks live in guest
memory.

## MinIO

`targets/minio` drives the `register` family against
[MinIO](https://github.com/minio/minio) `RELEASE.2025-10-15T17-29-55Z`, the
newest release tag, in distributed mode on four nodes `n1` to `n4` at
10.77.0.1-4 (S3 port 9000) in `harness-net` namespaces. Each node has one
drive at `/tmp/minio/<node>` on a 256 MiB node disk and logs to
`/tmp/minio/<node>.log`. `node.sh` passes the four endpoints explicitly, so
the drives form one erasure set with the default parity `EC:2`: two data and
two parity shards, write quorum 3 and read quorum 2. The console is off and
every other setting is the default.

MinIO documents strict read-after-write and list-after-write consistency for
every operation in distributed mode
([distributed README](https://github.com/minio/minio/blob/RELEASE.2025-10-15T17-29-55Z/docs/distributed/README.md#consistency-guarantees)).
The same page says the guarantee holds only on XFS, ZFS or BTRFS and asks
users to avoid ext4. Harmony node disks are ext4, so a power-loss finding
needs that caveat. A kill, restart, pause, disk error or network fault does
not depend on the file system's crash behavior. MinIO documents conditional
writes with `If-Match` and `If-None-Match`
([conditional writes](https://www.min.io/blog/leading-the-way-minios-conditional-write-feature-for-modern-data-workloads)).

The adapter reuses the Garage adapter: [minio-go](https://github.com/minio/minio-go)
with path-style requests, one attempt per request, no keep-alive and no
redirects, to a node drawn from the SDK stream. `write` is `PutObject`, `read`
is `GetObject` and `cas` is `PutObject` with `If-Match` set to the MD5 of the
old value, which is the ETag of an object written in one unencrypted PUT.
`ready` creates bucket `harness` and passes once a `PutObject` succeeds
through any node. Four nodes do not fit in a 1 GiB guest: the guest kernel
kills a `minio` process for memory, and some replays stop at the 60 s
watchdog. Run the target with `runner.options.ram_mib = 2048`. The drive
runs with `--timeout 10s`: MinIO writes in the guest take about 2 s, and the
kit's 2 s default left most writes indeterminate.

A write is a definite failure only when the dial fails. A quorum error (`503`),
a timeout, a redirect or a reset can follow a write that reached some drives,
and a later read can return it. A `cas` that MinIO answers with `412
PreconditionFailed` or `404 NoSuchKey` is a definite failure, because MinIO
checks `If-Match` under the object's namespace lock before it writes any
drive. Read errors are definite, and `NoSuchKey` reads as no value. minio-go
invents a `NoSuchKey` or `PreconditionFailed` error for a 404 or 412 answer
without an XML body, so the adapter accepts these codes only with the XML
`Resource` field set. Every node reads through a quorum, so the adapter pins
no reads and the check skips the replica comparison. Read-after-write
consistency is the stale-read property (`register: no read returns a value
older than an acknowledged earlier write`).

The image builds `minio` from the release source with Go 1.24, the
version its `go.mod` names, through the Antithesis Go instrumentation.
`cpuid-xgetbv.sh` rewrites `klauspost/cpuid` in the harness and in MinIO the
way `targets/garage` does. The release's `docs` and `helm` trees are left out
of the build.

The search finds three anomalies in this release. Each was checked in the
client history, in `xl.meta` on every drive (decoded with MinIO's
`docs/debugging/xl-meta`) and in the node logs.

- A GET answers `404 NoSuchKey` for an object whose last acknowledged write
  is on two or three drives, while one node is down, paused or restarting and
  another drive holds an older version. `getObjectFileInfo` in
  `cmd/erasure-object.go` turns a read-quorum error with inconsistent metadata
  into `errFileNotFound`. A 404 tells an S3 client the key does not exist,
  and strict consistency allows only the value or an error. One run shrinks to
  a kill of every node, a disk error on `n2` and a pause of `n4`, and 7 of 20
  redrawn variants fail. Another shrinks to one kill of every node in a
  2 GiB guest: three drives hold the acknowledged version and the fourth
  holds a write the kill cut off. Reads after the restart answer `404`, and
  the object reappears seconds later. 5 of 20 redrawn variants fail.
- An overwrite that fails with `503` can leave a drive that held the last
  acknowledged version with no `xl.meta`, only the backup `xl.meta.bkp` that
  `RenameData` writes into the old data directory. Fewer drives then hold the
  acknowledged version, and reads answer `404` until the next write. One run
  shrinks to two kills at instrumented events, `n1` and then `n3`, in a 2 GiB
  guest, and 6 of 20 redrawn variants fail.
- A power loss of every node can lose an acknowledged write from every drive.
  MinIO renames `xl.meta` into place without a directory fsync unless
  `MINIO_FS_OSYNC` is set, and its documentation excludes ext4.

## Nomad

`targets/nomad` drives the `register` family through the Nomad Variables HTTP
API with Go's HTTP client. Three servers `n1` to `n3` run at 10.77.0.1-3 (HTTP
port 4646) in `harness-net` namespaces, with data under `/tmp/nomad/<node>` on
a 256 MiB node disk and logs in `/tmp/nomad/<node>.log`. `nomad.hcl` runs each
agent as a server with `bootstrap_expect = 3` and no client, turns off the
update check and sets `raft_multiplier = 1`. Every other setting is Nomad's
default.

A key `k` is the variable at path `k` with one item `v`. `write` is
`PUT /v1/var/<key>` and `cas` is `PUT /v1/var/<key>?cas=<ModifyIndex>`. Each
operation goes to one server drawn from the SDK stream, and a follower forwards
writes to the leader. Nomad's
[consistency modes](https://developer.hashicorp.com/nomad/api-docs#consistency-modes)
are `default`, which is answered by the leader and can return stale values
from an old leader just after an election, and `stale`, which any server
answers from its own state. Nomad has no mode that checks leadership with a
quorum, so every read is fenced: the adapter writes a fresh variable
`fence-nI-<token>` through the answering server `nI`, polls it with `?stale`
on `nI` until it returns the written value, and then reads the key with
`?stale` on `nI`. A server applies committed entries in log order, so `nI`
then holds every write acknowledged before the read started. A `replicas` read
on `nI` takes the same fence and reads each key. Each key's metadata is
`create_index` and `modify_index`, the Raft indexes Nomad records with the
variable. `ready` passes once a put succeeds through any server.

A `cas` from `old` uses the ModifyIndex the client last read for `old`, or a
fenced read when it has not read `old`. A `cas` answered `409 Conflict` is a
definite failure. A write is a definite failure only when the dial fails;
every other write error is indeterminate. Read errors are definite.

Runs need `ram_mib = 3072`. The node disks are RAM disks inside the guest, and
each written disk byte costs about 2.5 bytes of guest memory. With the three
256 MiB disks full, the three servers (about 140 MiB resident each) leave about
490 MiB free at 3072 MiB, so 2048 MiB does not fit.

The image builds `nomad` from the `v2.0.7` source (BUSL-1.1) with Go 1.27,
without the UI, through the Antithesis Go instrumentation pipeline. It runs
`targets/minio/cpuid-xgetbv.sh` on Nomad's `klauspost/cpuid` module. The
Dockerfile knows the source SHA-256 of `v2.0.7`; pass `NOMAD_SOURCE_SHA256`
for other versions.

## Dgraph

`targets/dgraph` drives the `register` family against
[Dgraph](https://github.com/dgraph-io/dgraph) `v25.5.1` through the Alpha
HTTP API with Go's HTTP client, so no client library retries a request. Three
nodes `n1` to `n3` run at 10.77.0.1-3 in `harness-net` namespaces. Each node
runs one Zero (port 5080, `--replicas 3`) and one Alpha (HTTP port 8080,
internal port 7080), so the three Alphas form one group with three replicas
and the three Zeros form one Raft group. `node.sh` kills the other process when
either exits, so the supervisor restarts both. Each node keeps both stores
under `/tmp/dgraph/<node>` on a 512 MiB node disk and logs to
`/tmp/dgraph/<node>.log`. The Alpha cache is 64 MiB in place of the 4 GiB
default, the admin whitelist admits 10.77.0.0/24 so the driver can set the
schema, and telemetry is off. Both processes run with `--survive filesystem`,
which syncs the Raft logs after every write. The default `process` mode keeps
data only across a process crash, and its help text leaves a file system crash
undefined. Every other setting is the default.

The Dgraph
[README](https://github.com/dgraph-io/dgraph/blob/v25.5.1/README.md) states
distributed ACID transactions, consistent replication and linearizable reads.
The [DQL client docs](https://docs.dgraph.io/dql/) limit the read promise to
queries that are not best-effort: a best-effort query takes its timestamp from
the Alpha's memory.

The schema is `k: string @index(exact) @upsert .` and `v: string .`. Each key
is one node. `write` is an upsert block that finds the node by `k` and sets
`k` and `v` (it creates the node when none exists), committed with
`commitNow`. `cas` is an upsert block whose query filters on `v` equal to the
old value and whose mutation runs under `@if(eq(len(u), 1))`; it succeeds
when the response's query found one node. `read` is a read-only query
(`ro=true`), which takes its timestamp from Zero. Each operation goes to one
Alpha drawn from the SDK stream. Two nodes for one key would break the
`@upsert` promise; the read then returns their values joined with `|`, a
value no write produced, so the checker reports the key.

Dgraph answers errors with status 200 and an `errors` list. A mutation that
fails with `Transaction has been aborted` (Zero aborted it on a conflict) or
`server is not ready to accept requests` (the Alpha refused it before it
started) is a definite failure. A cas whose query found no node is a definite
failure. A write is otherwise a definite failure only when the dial fails.
Read errors are definite.

A read pinned to node `nI` writes a fresh fence node with `k` set to
`fence-nI-<token>` through `nI`, then polls that key with a best-effort query
(`be=true`) on `nI` until it returns the fence. A best-effort query reads at
the Alpha's own `MaxAssigned` timestamp and serves its group's predicates from
its own store. The read is then a best-effort query on `nI`. A `replicas` read
on `nI` takes the same fence and queries every key with one best-effort query.
Each key's metadata is the node's uid, which every replica records the same,
and the number of nodes that hold the key. `ready` sets the schema when it
lacks the upsert index and passes once an upsert succeeds through any Alpha.
An alter waits for every pending transaction, and a timed-out write stays
pending until Zero aborts it, so `ready` alters only once. Operations in the
guest take seconds, so the drive runs with `--timeout 5s` and `ready` with
`--ready-timeout 30s`.

The image builds `dgraph` from the release source with Go 1.27.3, the version
its `go.mod` names, through the Antithesis Go instrumentation, without the
optional jemalloc build tag. `cpuid-xgetbv.sh` rewrites `klauspost/cpuid` the
way `targets/minio` does.

## Native runner

`native.py IMAGE [--for SECONDS] [--seed N] [--no-faults]` runs an image in
podman or docker the way the supervisor runs it: setup, nodes restarted after
they die, ready, the workload and a serial check loop. Faults pick a random
node and either `SIGKILL` its process group and restart it later or
`SIGSTOP` it and `SIGCONT` it later. Gaps and hold times are log-uniform
between 10 ms and 10 s. A node death the runner did not cause, with a nonzero
status, writes the supervisor's `workload node ends only by a fault the search
injected` assertion. The runner stops at the first failing `Always` or
reached `Unreachable` and prints one JSON line. The container runs
privileged so `harness-net` can create namespaces.

When the bundle declares hooks, each random fault runs a random hook with
probability 0.3. When the run time ends, the runner stops faults and checks,
runs every hook whose last word is `heal`, and then runs the check until a
read succeeds or 60 s pass.

`--tool` picks podman or docker, `--out` sets the output directory,
`--ready-timeout` (default 180 s) bounds the ready probe and `--keep` keeps the
container. Opt-in options:

- `--kill-all-after SECONDS` sends `SIGKILL` to every node's process group in
  one `kill` call at that time after ready, and restarts the nodes after
  `--kill-all-hold SECONDS` (default 1).
- `--kill-all-probability P` makes each random fault kill every node with
  probability `P`, with a hold drawn like other holds, when no node is busy.
- `--cpuset-cpus CPUS` pins the container and `--memory LIMIT` caps its
  memory, as in `docker run`.
- `--keep-going` records each failing assertion and runs for the full time.
  The result lists them under `violations` with the first time, the number of
  records and the first record's details. Use it when one failure would hide
  another, such as a global stale read hiding a node's missing values.
- `--final-probe COMMAND` runs a command in the container after the run and
  puts its last stdout line in the result. For NATS,
  `/opt/harmony/nats-harness stream` reports whether stream `S` exists, with
  its message count and sequences. It reports absence only when five answers
  over five seconds all say the stream is not found.

## Known false-positive risks

- A NATS read trusts the fence's `PubAck` sequence to be above every append
  acknowledged before the read started. That holds when publishes are
  linearizable, which is the property under test.
- Lost-append and stale-read checks compare `CLOCK_MONOTONIC` timestamps
  across processes. They require one clock, which holds in one VM or one
  container host.
- A phantom report assumes only the driver writes to the stream.
- A NATS read keeps the first message it receives for each stream sequence.
  A later delivery of the same sequence with different data is ignored.
- A NATS read trusts two "stream not found" answers. A server that answers
  before it has recovered its stream assignments would make the read empty.
- A NATS key-value read trusts the stream leader. A deposed leader that has not
  yet stepped down can answer a get from stale state.
- A NATS read mixes two sources: the consumer's replica and, for a gap, the
  stream leader's answer to a message get.
- A NATS pinned read trusts the leader named in a consumer's create response
  to be the server that serves the consumer's messages.
- A NATS pinned stream read detects a dropped delivery only by a jump in the
  consumer sequence. A dropped delivery without that jump would read as a
  sequence missing on the node.
- An rqlite pinned read trusts `db_applied_index` to count only entries the
  node's SQLite database has applied.
- The rqlite property that a node's applied index never decreases trusts
  `node.start_time` to differ between two processes of one node.
- An etcd pinned read trusts a member to answer a put only after it has applied
  the put.
- A Consul pinned read trusts a server's `stale` answer to come from a state
  store that applies entries in log order.
- A Tarantool pinned read trusts `read-confirmed` to show only confirmed
  transactions from the instance's own copy.
- A Tarantool write or `cas` that fails with `ER_READONLY`,
  `ER_TRANSACTION_CONFLICT` or `ER_NO_SUCH_PROC` is trusted never to reach the
  WAL.
- A SummitDB write or `cas` that fails with `TRY`, `ERR leader not known` or
  `ERR raft not ready` is trusted never to reach the Raft log.
- A Redis-Raft write or `cas` that fails with `MOVED`, `NOLEADER`,
  `NOCLUSTER`, `LOADING` or `ERR not leader` is trusted never to reach the
  Raft log.
- A dqlite read trusts a peer to stop naming the old leader once it accepts an
  entry from a new leader. canonical/raft keeps the old leader's name after a
  vote and replaces it when the new leader's first append arrives.
- A MinIO `cas` trusts the ETag of a value written in one PUT to be the MD5 of
  the value, and a `412` or `404` answer to `If-Match` to come before any drive
  write.
- A Dgraph pinned read trusts Zero to issue every commit timestamp above
  every timestamp it issued before, so a fence that commits after the read
  started commits above every write acknowledged before it.
