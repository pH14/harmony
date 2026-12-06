// SPDX-License-Identifier: AGPL-3.0-or-later

#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <unistd.h>

static int json_fd = -1;
static void forward_json(const char *data, size_t size);
#define HARMONY_JSON(data, size) forward_json((data), (size))
#define HARMONY_SITE_JSON(data, size) ((void)(data), (void)(size))
static ssize_t stalled_write(int fd, const void *data, size_t size);
#define HARMONY_WRITE(fd, data, size) stalled_write((fd), (data), (size))
#include "../fault_runtime.c"
#include "../fault_runtime_shim.c"

struct hold;
static struct hold *stall;
static int stall_fd = -1;
static unsigned char next_byte(int fd);
static void hold_wait(struct hold *hold);

#define TARGET UINT64_C(0x40)
#define ARMED HARMONY_FAULT_EVENT_PARK_STATUS_ARMED
#define FIRED HARMONY_FAULT_EVENT_PARK_STATUS_PAGE_FIRED

struct node {
    pid_t pid;
    int control;
    int report;
    int go;
    int done;
    int json;
    int early_go;
    int early_done;
    char fired[160];
};

static uint64_t *page;

static void forward_json(const char *data, size_t size)
{
    char line[160];
    int length = snprintf(line, sizeof(line), "%ld %.*s", (long)getpid(), (int)size, data);

    assert(length > 0 && (size_t)length < sizeof(line));
    assert(write(json_fd, line, (size_t)length) == (ssize_t)length);
}

static unsigned char next_byte(int fd)
{
    for (;;) {
        unsigned char byte = 0;
        ssize_t got = read(fd, &byte, 1);

        if (got < 0 && errno == EINTR)
            continue;
        return got == 1 ? byte : 0;
    }
}

static void set_fd(const char *name, int fd)
{
    char value[16];

    assert(snprintf(value, sizeof(value), "%d", fd) > 0);
    assert(setenv(name, value, 1) == 0);
}

static void exec_as(char *mode, int go, int done)
{
    char name[] = "page-test";
    char *argv[] = {name, mode, NULL};

    set_fd("PAGE_TEST_GO_FD", go);
    set_fd("PAGE_TEST_DONE_FD", done);
    set_fd("PAGE_TEST_JSON_FD", json_fd);
    (void)execv("/proc/self/exe", argv);
    _exit(3);
}

static void visit(int go, int done, uint64_t counted)
{
    uint64_t callbacks;

    assert(write(done, "g", 1) == 1);
    assert(next_byte(go) == 'v');
    callbacks = harmony_fault_events.coverage_callbacks;
    harmony_instrumentation_event(TARGET);
    _exit(harmony_fault_events.coverage_callbacks == callbacks + counted ? 0 : 4);
}

static void visit_and_report(int go, int done)
{
    assert(write(done, "g", 1) == 1);
    assert(next_byte(go) == 'v');
    harmony_instrumentation_event(TARGET);
    assert(write(done, "d", 1) == 1);
    _exit(0);
}

static void visit_in_child(int go, int done, int execs)
{
    pid_t child = fork();
    int status;

    assert(child >= 0);
    if (child == 0) {
        if (execs)
            exec_as("visit", go, done);
        visit(go, done, 1);
    }
    assert(waitpid(child, &status, 0) == child);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

struct hold {
    int held[2];
    int release[2];
};

static void hold_open(struct hold *hold)
{
    assert(pipe(hold->held) == 0);
    assert(pipe(hold->release) == 0);
}

static void hold_close(struct hold *hold)
{
    assert(close(hold->held[0]) == 0);
    assert(close(hold->held[1]) == 0);
    assert(close(hold->release[0]) == 0);
    assert(close(hold->release[1]) == 0);
}

static void hold_wait(struct hold *hold)
{
    assert(write(hold->held[1], "h", 1) == 1);
    assert(next_byte(hold->release[0]) == 'r');
}

static ssize_t stalled_write(int fd, const void *data, size_t size)
{
    int expected = fd;

    if (fd >= 0 && __atomic_compare_exchange_n(&stall_fd, &expected, -1, 0,
                                               __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE))
        hold_wait(stall);
    return write(fd, data, size);
}

static void *hold_lock(void *arg)
{
    struct hold *hold = arg;

    assert(harmony_fault_lock() == 0);
    hold_wait(hold);
    harmony_fault_unlock();
    return NULL;
}

static void visit_in_child_while_a_thread_holds_the_lock(int go, int done)
{
    struct hold hold;
    pthread_t thread;

    hold_open(&hold);
    assert(pthread_create(&thread, NULL, hold_lock, &hold) == 0);
    assert(next_byte(hold.held[0]) == 'h');
    visit_in_child(go, done, 0);
    assert(write(hold.release[1], "r", 1) == 1);
    assert(pthread_join(thread, NULL) == 0);
    hold_close(&hold);
}

static void visit_in_child_while_the_control_thread_holds_the_lock(int go, int done)
{
    struct hold hold;

    hold_open(&hold);
    stall = &hold;
    __atomic_store_n(&stall_fd, harmony_fault_events.control_fd, __ATOMIC_RELEASE);
    assert(write(done, "k", 1) == 1);
    assert(next_byte(hold.held[0]) == 'h');
    visit_in_child(go, done, 0);
    assert(write(hold.release[1], "r", 1) == 1);
    assert(harmony_fault_lock() == 0);
    harmony_fault_unlock();
    hold_close(&hold);
}

static struct {
    pid_t child;
    struct harmony_fault_crossing *deferred;
    size_t deferred_count;
    const uint64_t *page;
} signal_fork;

static void finish_the_locked_section_in_the_child(void)
{
    uint64_t callbacks;

    assert(harmony_fault_events.deferred == signal_fork.deferred);
    assert(harmony_fault_events.deferred_count == signal_fork.deferred_count + 1);
    assert(harmony_fault_events.page == signal_fork.page);
    assert(harmony_fault_crossing_defer(TARGET, 1) == 0);
    harmony_fault_unlock();
    assert(harmony_fault_events.page == NULL);
    assert(harmony_fault_events.deferred == NULL);
    assert(harmony_fault_events.deferred_count == 0);
    assert(harmony_fault_events.park_inflight == 0);
    callbacks = harmony_fault_events.coverage_callbacks;
    harmony_instrumentation_event(TARGET);
    _exit(harmony_fault_events.coverage_callbacks == callbacks + 1 ? 0 : 4);
}

static void fork_on_signal(int signal)
{
    (void)signal;
    signal_fork.child = fork();
    if (signal_fork.child == 0)
        finish_the_locked_section_in_the_child();
}

static void fork_from_a_signal_while_holding_the_lock(void)
{
    struct sigaction action;
    int status;

    memset(&action, 0, sizeof(action));
    action.sa_handler = fork_on_signal;
    assert(sigaction(SIGUSR1, &action, NULL) == 0);
    assert(harmony_fault_lock() == 0);
    signal_fork.deferred_count = harmony_fault_events.deferred_count;
    assert(harmony_fault_crossing_defer(TARGET, 1) == 0);
    signal_fork.deferred = harmony_fault_events.deferred;
    signal_fork.page = harmony_fault_events.page;
    assert(signal_fork.deferred != NULL && signal_fork.page != NULL);
    assert(raise(SIGUSR1) == 0);
    assert(signal_fork.child > 0);
    harmony_fault_events.deferred_count = signal_fork.deferred_count;
    harmony_fault_unlock();
    action.sa_handler = SIG_DFL;
    assert(sigaction(SIGUSR1, &action, NULL) == 0);
    assert(waitpid(signal_fork.child, &status, 0) == signal_fork.child);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

static int start_cancelled;

static void *cancelled_first_callback(void *arg)
{
    (void)arg;
    assert(pthread_cancel(pthread_self()) == 0);
    harmony_instrumentation_event(1);
    for (;;)
        pthread_testcancel();
}

static void start_on_a_cancelled_thread(void)
{
    pthread_t thread;
    void *result;

    assert(pthread_create(&thread, NULL, cancelled_first_callback, NULL) == 0);
    assert(pthread_join(thread, &result) == 0);
    assert(result == PTHREAD_CANCELED);
}

static void run_node(int go, int done)
{
    harmony_instrumentation_event(1);
    for (;;) {
        unsigned char byte = next_byte(go);

        if (byte == 0)
            _exit(0);
        if (byte == 'v')
            harmony_instrumentation_event(TARGET);
        else if (byte == 'x')
            exec_as("node", go, done);
        else if (byte == 'l')
            visit_in_child_while_a_thread_holds_the_lock(go, done);
        else if (byte == 'c')
            visit_in_child_while_the_control_thread_holds_the_lock(go, done);
        else if (byte == 'o')
            fork_from_a_signal_while_holding_the_lock();
        else
            visit_in_child(go, done, byte == 'e');
        assert(write(done, "d", 1) == 1);
    }
}

static void publish(uint64_t edges, uint64_t hold_nanos, uint64_t start, uint64_t end)
{
    uint64_t generation =
        __atomic_load_n(&page[HARMONY_FAULT_PAGE_GENERATION], __ATOMIC_RELAXED);

    __atomic_store_n(&page[HARMONY_FAULT_PAGE_GENERATION], generation + 1,
                     __ATOMIC_RELAXED);
    __atomic_thread_fence(__ATOMIC_RELEASE);
    __atomic_store_n(&page[HARMONY_FAULT_PAGE_EDGES], edges, __ATOMIC_RELAXED);
    __atomic_store_n(&page[HARMONY_FAULT_PAGE_HOLD_NANOS], hold_nanos, __ATOMIC_RELAXED);
    __atomic_store_n(&page[HARMONY_FAULT_PAGE_TARGET_START], start, __ATOMIC_RELAXED);
    __atomic_store_n(&page[HARMONY_FAULT_PAGE_TARGET_END], end, __ATOMIC_RELAXED);
    __atomic_store_n(&page[HARMONY_FAULT_PAGE_GENERATION], generation + 2,
                     __ATOMIC_RELEASE);
}

static void publish_target(void)
{
    publish(1, 1000, TARGET, TARGET + 1);
}

static void send_request(int fd, uint64_t kind, uint64_t first, uint64_t second)
{
    unsigned char request[HARMONY_FAULT_EVENT_CONTROL_FRAME_SIZE] = {0};

    put_u64(request, kind);
    put_u64(request + 8, first);
    put_u64(request + 16, second);
    assert(write_all(fd, request, sizeof(request)) == 0);
}

static void read_response(int fd, uint64_t kind, unsigned char *response)
{
    assert(read_all(fd, response, HARMONY_FAULT_EVENT_CONTROL_FRAME_SIZE) == 0);
    assert(get_u64(response) == kind);
}

static void park_status(const struct node *node, uint64_t fires, uint64_t flags,
                        uint64_t generation)
{
    unsigned char response[HARMONY_FAULT_EVENT_CONTROL_FRAME_SIZE];

    send_request(node->control, HARMONY_FAULT_EVENT_CMD_PARK_STATUS, 0, 0);
    read_response(node->control, HARMONY_FAULT_EVENT_CMD_PARK_STATUS, response);
    assert(get_u64(response + 8) == fires);
    assert(get_u64(response + 16) == flags);
    assert(get_u64(response + 24) == generation);
}

static void await_hello(const struct node *node)
{
    unsigned char hello[HARMONY_FAULT_EVENT_REPORT_SIZE];

    assert(read_all(node->report, hello, sizeof(hello)) == 0);
    assert(get_u64(hello) == HARMONY_FAULT_EVENT_REPORT_HELLO);
    assert(get_u64(hello + 8) == HARMONY_FAULT_EVENT_PROTOCOL_VERSION);
}

static void step(const struct node *node, unsigned char byte)
{
    assert(write(node->go, &byte, 1) == 1);
    assert(next_byte(node->done) == 'd');
}

static void stop(const struct node *node)
{
    int status;

    assert(kill(node->pid, SIGSTOP) == 0);
    assert(waitpid(node->pid, &status, WUNTRACED) == node->pid);
    assert(WIFSTOPPED(status));
}

static void reports(const struct node *node, const char *expected)
{
    char buffer[512];
    size_t used = 0;

    for (;;) {
        ssize_t got = read(node->json, buffer + used, sizeof(buffer) - 1 - used);

        if (got < 0 && errno == EINTR)
            continue;
        if (got < 0 && (errno == EAGAIN || errno == EWOULDBLOCK))
            break;
        assert(got > 0);
        used += (size_t)got;
        assert(used < sizeof(buffer) - 1);
    }
    buffer[used] = '\0';
    assert(strcmp(buffer, expected) == 0);
}

static void start(struct node *node, int published, int early)
{
    char path[] = "/tmp/harmony-page-test-XXXXXX";
    int page_fd = mkstemp(path);
    int control[2];
    int report[2];
    int go[2];
    int done[2];
    int json[2];
    int ready[2];
    int early_go[2] = {-1, -1};
    int early_done[2] = {-1, -1};
    void *mapped;

    assert(page_fd >= 0);
    assert(unlink(path) == 0);
    assert(ftruncate(page_fd, HARMONY_FAULT_PAGE_BYTES) == 0);
    mapped = mmap(NULL, (size_t)HARMONY_FAULT_PAGE_BYTES, PROT_READ | PROT_WRITE,
                  MAP_SHARED, page_fd, 0);
    assert(mapped != MAP_FAILED);
    page = mapped;
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, control) == 0);
    assert(socketpair(AF_UNIX, SOCK_STREAM, 0, report) == 0);
    assert(pipe(go) == 0);
    assert(pipe(done) == 0);
    assert(pipe(json) == 0);
    assert(fcntl(json[0], F_SETFL, O_NONBLOCK) == 0);
    assert(pipe(ready) == 0);
    if (early) {
        assert(pipe(early_go) == 0);
        assert(pipe(early_done) == 0);
    }
    node->pid = fork();
    assert(node->pid >= 0);
    if (node->pid == 0) {
        assert(close(control[1]) == 0);
        assert(close(report[1]) == 0);
        assert(close(go[1]) == 0);
        assert(close(done[0]) == 0);
        assert(close(json[0]) == 0);
        assert(close(ready[1]) == 0);
        assert(next_byte(ready[0]) == 's');
        assert(close(ready[0]) == 0);
        assert(munmap(mapped, (size_t)HARMONY_FAULT_PAGE_BYTES) == 0);
        page = NULL;
        json_fd = json[1];
        set_fd("HARMONY_EVENT_KILL_FD", control[0]);
        set_fd("HARMONY_EVENT_REPORT_FD", report[0]);
        set_fd("HARMONY_EVENT_PAGE_FD", page_fd);
        if (early) {
            pid_t child;

            assert(close(early_go[1]) == 0);
            assert(close(early_done[0]) == 0);
            child = fork();
            assert(child >= 0);
            if (child == 0)
                visit_and_report(early_go[0], early_done[1]);
            assert(close(early_go[0]) == 0);
            assert(close(early_done[1]) == 0);
        }
        if (start_cancelled)
            start_on_a_cancelled_thread();
        run_node(go[0], done[1]);
    }
    assert(close(ready[0]) == 0);
    __atomic_store_n(&page[HARMONY_FAULT_PAGE_NODE_PID], (uint64_t)node->pid,
                     __ATOMIC_RELAXED);
    if (published)
        publish_target();
    assert(write(ready[1], "s", 1) == 1);
    assert(close(ready[1]) == 0);
    if (early) {
        assert(close(early_go[0]) == 0);
        assert(close(early_done[1]) == 0);
    }
    node->early_go = early_go[1];
    node->early_done = early_done[0];
    assert(close(page_fd) == 0);
    assert(close(control[0]) == 0);
    assert(close(report[0]) == 0);
    assert(close(go[0]) == 0);
    assert(close(done[1]) == 0);
    assert(close(json[1]) == 0);
    node->control = control[1];
    node->report = report[1];
    node->go = go[1];
    node->done = done[0];
    node->json = json[0];
    assert(snprintf(node->fired, sizeof(node->fired),
                    "%ld {\"harmony_park\":{\"site\":%llu,\"edges\":1}}\n",
                    (long)node->pid, (unsigned long long)TARGET) > 0);
    await_hello(node);
}

static void finish(struct node *node)
{
    int status;

    assert(close(node->go) == 0);
    assert(waitpid(node->pid, &status, 0) == node->pid);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    assert(close(node->control) == 0);
    assert(close(node->report) == 0);
    assert(close(node->done) == 0);
    assert(close(node->json) == 0);
    assert(munmap(page, (size_t)HARMONY_FAULT_PAGE_BYTES) == 0);
    page = NULL;
}

static void a_record_published_before_the_runtime_starts_is_adopted(void)
{
    struct node node;

    start(&node, 1, 0);
    step(&node, 'v');
    park_status(&node, 1, ARMED | FIRED, 2);
    reports(&node, node.fired);
    finish(&node);
}

static void a_clearing_record_disarms_the_park(void)
{
    struct node node;

    start(&node, 0, 0);
    publish_target();
    step(&node, 'v');
    park_status(&node, 1, ARMED | FIRED, 2);
    reports(&node, node.fired);
    publish(0, 0, 0, 0);
    step(&node, 'v');
    park_status(&node, 1, FIRED, 4);
    reports(&node, "");
    finish(&node);
}

static void a_disarm_queued_while_stopped_leaves_the_next_park(void)
{
    struct node node;
    unsigned char response[HARMONY_FAULT_EVENT_CONTROL_FRAME_SIZE];

    start(&node, 0, 0);
    publish_target();
    park_status(&node, 0, ARMED, 2);
    stop(&node);
    send_request(node.control, HARMONY_FAULT_EVENT_CMD_PARK, 0, 0);
    publish(0, 0, 0, 0);
    publish_target();
    assert(write(node.go, "v", 1) == 1);
    assert(kill(node.pid, SIGCONT) == 0);
    assert(next_byte(node.done) == 'd');
    read_response(node.control, HARMONY_FAULT_EVENT_CMD_PARK, response);
    park_status(&node, 1, ARMED | FIRED, 6);
    reports(&node, node.fired);
    finish(&node);
}

static void a_forked_child_neither_fires_nor_adopts_its_parents_park(void)
{
    struct node node;

    start(&node, 0, 0);
    publish_target();
    park_status(&node, 0, ARMED, 2);
    assert(write(node.go, "f", 1) == 1);
    assert(next_byte(node.done) == 'g');
    publish_target();
    step(&node, 'v');
    reports(&node, "");
    park_status(&node, 0, ARMED, 4);
    step(&node, 'v');
    park_status(&node, 1, ARMED | FIRED, 4);
    reports(&node, node.fired);
    finish(&node);
}

static void the_parent_keeps_firing_after_the_fork(struct node *node, uint64_t generation)
{
    publish_target();
    park_status(node, 0, ARMED, generation);
    step(node, 'v');
    park_status(node, 1, ARMED | FIRED, generation);
    reports(node, node->fired);
}

static void a_child_forked_while_another_thread_holds_the_lock_still_runs(void)
{
    struct node node;

    start(&node, 0, 0);
    assert(write(node.go, "l", 1) == 1);
    assert(next_byte(node.done) == 'g');
    step(&node, 'v');
    reports(&node, "");
    the_parent_keeps_firing_after_the_fork(&node, 2);
    finish(&node);
}

static void a_child_forked_while_the_control_thread_holds_the_lock_still_runs(void)
{
    struct node node;
    unsigned char response[HARMONY_FAULT_EVENT_CONTROL_FRAME_SIZE];

    start(&node, 0, 0);
    assert(write(node.go, "c", 1) == 1);
    assert(next_byte(node.done) == 'k');
    send_request(node.control, HARMONY_FAULT_EVENT_CMD_PARK_STATUS, 0, 0);
    assert(next_byte(node.done) == 'g');
    step(&node, 'v');
    read_response(node.control, HARMONY_FAULT_EVENT_CMD_PARK_STATUS, response);
    reports(&node, "");
    the_parent_keeps_firing_after_the_fork(&node, 2);
    finish(&node);
}

static void a_child_forked_by_a_signal_inside_a_locked_section_finishes_it(void)
{
    struct node node;

    start(&node, 0, 0);
    publish_target();
    park_status(&node, 0, ARMED, 2);
    step(&node, 'o');
    reports(&node, "");
    the_parent_keeps_firing_after_the_fork(&node, 4);
    finish(&node);
}

static void a_start_on_a_cancelled_thread_completes(void)
{
    struct node node;

    start_cancelled = 1;
    start(&node, 0, 0);
    start_cancelled = 0;
    the_parent_keeps_firing_after_the_fork(&node, 2);
    finish(&node);
}

static void a_child_of_a_stopped_runtime_skips_a_held_lock(void)
{
    pid_t process = fork();
    int status;

    assert(process >= 0);
    if (process == 0) {
        struct hold hold;
        pthread_t thread;
        pid_t child;
        uint64_t callbacks;

        harmony_instrumentation_event(1);
        hold_open(&hold);
        assert(pthread_create(&thread, NULL, hold_lock, &hold) == 0);
        assert(next_byte(hold.held[0]) == 'h');
        child = fork();
        assert(child >= 0);
        if (child == 0) {
            callbacks = harmony_fault_events.coverage_callbacks;
            harmony_instrumentation_event(TARGET);
            _exit(harmony_fault_events.coverage_callbacks == callbacks ? 0 : 4);
        }
        assert(waitpid(child, &status, 0) == child);
        assert(write(hold.release[1], "r", 1) == 1);
        assert(pthread_join(thread, NULL) == 0);
        hold_close(&hold);
        _exit(WIFEXITED(status) ? WEXITSTATUS(status) : 5);
    }
    assert(waitpid(process, &status, 0) == process);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

static void an_execed_image_maps_the_page_and_adopts_its_record(void)
{
    struct node node;

    start(&node, 0, 0);
    publish_target();
    assert(write(node.go, "x", 1) == 1);
    await_hello(&node);
    step(&node, 'v');
    park_status(&node, 1, ARMED | FIRED, 2);
    reports(&node, node.fired);
    finish(&node);
}

static void a_forked_child_that_execs_leaves_the_page_behind(void)
{
    struct node node;

    start(&node, 0, 0);
    publish_target();
    park_status(&node, 0, ARMED, 2);
    assert(write(node.go, "e", 1) == 1);
    assert(next_byte(node.done) == 'g');
    step(&node, 'v');
    reports(&node, "");
    park_status(&node, 0, ARMED, 2);
    step(&node, 'v');
    park_status(&node, 1, ARMED | FIRED, 2);
    reports(&node, node.fired);
    finish(&node);
}

static void a_process_forked_before_the_first_callback_never_adopts_a_record(void)
{
    struct node node;

    start(&node, 0, 1);
    publish_target();
    assert(next_byte(node.early_done) == 'g');
    assert(write(node.early_go, "v", 1) == 1);
    assert(next_byte(node.early_done) == 'd');
    assert(next_byte(node.early_done) == 0);
    await_hello(&node);
    reports(&node, "");
    park_status(&node, 0, ARMED, 2);
    step(&node, 'v');
    park_status(&node, 1, ARMED | FIRED, 2);
    reports(&node, node.fired);
    assert(close(node.early_go) == 0);
    assert(close(node.early_done) == 0);
    finish(&node);
}

static const struct {
    const char *name;
    void (*run)(void);
} scenarios[] = {
    {"startup", a_record_published_before_the_runtime_starts_is_adopted},
    {"clear", a_clearing_record_disarms_the_park},
    {"stale-disarm", a_disarm_queued_while_stopped_leaves_the_next_park},
    {"fork", a_forked_child_neither_fires_nor_adopts_its_parents_park},
    {"fork-locked", a_child_forked_while_another_thread_holds_the_lock_still_runs},
    {"fork-control-locked", a_child_forked_while_the_control_thread_holds_the_lock_still_runs},
    {"fork-signal-owner", a_child_forked_by_a_signal_inside_a_locked_section_finishes_it},
    {"fork-stopped-locked", a_child_of_a_stopped_runtime_skips_a_held_lock},
    {"cancelled-start", a_start_on_a_cancelled_thread_completes},
    {"exec", an_execed_image_maps_the_page_and_adopts_its_record},
    {"fork-exec", a_forked_child_that_execs_leaves_the_page_behind},
    {"early-fork", a_process_forked_before_the_first_callback_never_adopts_a_record},
};

int main(int argc, char **argv)
{
    size_t index;
    int ran = 0;

    if (argc == 2 && (strcmp(argv[1], "node") == 0 || strcmp(argv[1], "visit") == 0)) {
        int go = harmony_fault_parse_fd("PAGE_TEST_GO_FD");
        int done = harmony_fault_parse_fd("PAGE_TEST_DONE_FD");

        json_fd = harmony_fault_parse_fd("PAGE_TEST_JSON_FD");
        if (strcmp(argv[1], "node") == 0)
            run_node(go, done);
        visit(go, done, 0);
    }
    for (index = 0; index < sizeof(scenarios) / sizeof(scenarios[0]); index++) {
        if (argc == 2 && strcmp(argv[1], scenarios[index].name) != 0)
            continue;
        alarm(10);
        scenarios[index].run();
        ran++;
    }
    assert(ran > 0);
    return 0;
}
