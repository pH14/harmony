// SPDX-License-Identifier: AGPL-3.0-or-later

package main

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"math/bits"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"harmony.local/harness/kit/family"
	"harmony.local/harness/kit/runner"
)

type assertion struct {
	cond     bool
	property string
	details  map[string]any
}

func recordingAnswers() (*statusAnswers, *[]assertion) {
	var got []assertion
	return newStatusAnswers(func(cond bool, property string, details map[string]any) {
		got = append(got, assertion{cond, property, details})
	}), &got
}

func failures(got []assertion) []assertion {
	var failed []assertion
	for _, a := range got {
		if !a.cond {
			failed = append(failed, a)
		}
	}
	return failed
}

func answer1(s *statusAnswers, node string, status nodeStatus) {
	s.observe(node, s.tick(), status, time.Unix(100, 0))
}

func indexed(applied uint64, started string) nodeStatus {
	return nodeStatus{applied: applied, started: started, hasApplied: true}
}

func TestStatusAnswersNameTheLastAnswerAcrossAttempts(t *testing.T) {
	answers, _ := recordingAnswers()
	start := time.Unix(100, 0)
	answers.observe("n3", answers.tick(), nodeStatus{applied: 1121}, start)
	err := answers.err("n3", errors.New("fence write to n2: context deadline exceeded"), start.Add(2500*time.Millisecond))
	want := "n3 last answered /status at index 1121, 2.50s before this error; last attempt: fence write to n2: context deadline exceeded"
	if err.Error() != want {
		t.Fatalf("error = %q, want %q", err.Error(), want)
	}
}

func TestStatusAnswersKeepTheLatestAnswer(t *testing.T) {
	answers, _ := recordingAnswers()
	start := time.Unix(100, 0)
	answers.observe("n1", answers.tick(), nodeStatus{applied: 5337}, start)
	answers.observe("n1", answers.tick(), nodeStatus{applied: 5522}, start.Add(5*time.Second))
	err := answers.err("n1", context.DeadlineExceeded, start.Add(6*time.Second))
	want := "n1 last answered /status at index 5522, 1.00s before this error; last attempt: context deadline exceeded"
	if err.Error() != want {
		t.Fatalf("error = %q, want %q", err.Error(), want)
	}
	if !errors.Is(err, context.DeadlineExceeded) {
		t.Fatal("the error does not wrap the attempt's error")
	}
}

func TestStatusAnswersWithoutAnAnswerSaySo(t *testing.T) {
	answers, _ := recordingAnswers()
	answers.observe("n2", answers.tick(), nodeStatus{applied: 40}, time.Unix(100, 0))
	err := answers.err("n1", errors.New("waiting for fence 5535: connection refused"), time.Unix(105, 0))
	want := "n1 has no /status answer on record; last attempt: waiting for fence 5535: connection refused"
	if err.Error() != want {
		t.Fatalf("error = %q, want %q", err.Error(), want)
	}
}

func TestStatusAnswersReportAnOlderStateOncePerProcess(t *testing.T) {
	answers, got := recordingAnswers()
	answer1(answers, "n1", indexed(482, "a"))
	answer1(answers, "n2", indexed(300, "b"))
	answer1(answers, "n1", indexed(333, "a"))
	answer1(answers, "n1", indexed(333, "a"))
	failed := failures(*got)
	if len(failed) != 1 || failed[0].property != appliedNeverFalls {
		t.Fatalf("failures %v", failed)
	}
	if f := failed[0]; f.details["node"] != "n1" || f.details["highest"] != uint64(482) || f.details["answer"] != uint64(333) || f.details["start_time"] != "a" {
		t.Fatalf("details %v", f.details)
	}
	if passed := len(*got) - len(failed); passed != 1 {
		t.Fatalf("%d passing assertions in %v, want one", passed, *got)
	}
}

func TestStatusAnswersStartAgainAfterARestart(t *testing.T) {
	answers, got := recordingAnswers()
	answer1(answers, "n3", indexed(900, "first"))
	answer1(answers, "n3", indexed(12, "second"))
	answer1(answers, "n3", indexed(950, "second"))
	if failed := failures(*got); len(failed) != 0 {
		t.Fatalf("failures %v", failed)
	}
	answer1(answers, "n3", indexed(700, "second"))
	answer1(answers, "n3", indexed(700, "second"))
	answer1(answers, "n3", indexed(960, "third"))
	answer1(answers, "n3", indexed(10, "third"))
	failed := failures(*got)
	want := []struct {
		property string
		started  string
		highest  uint64
	}{
		{appliedNeverFalls, "second", 950},
		{appliedNeverFalls, "third", 960},
	}
	if len(failed) != len(want) {
		t.Fatalf("failures %v", failed)
	}
	for i, w := range want {
		if failed[i].property != w.property || failed[i].details["start_time"] != w.started || failed[i].details["highest"] != w.highest {
			t.Fatalf("failure %d = %v, want %+v", i, failed[i], w)
		}
	}
}

func TestStatusAnswersCompareWithTheHighestThatArrivedBeforeTheRequest(t *testing.T) {
	answers, got := recordingAnswers()
	answer1(answers, "n1", indexed(100, "a"))
	b := answers.tick()
	c := answers.tick()
	answers.observe("n1", c, indexed(120, "a"), time.Unix(100, 0))
	answers.observe("n1", b, indexed(90, "a"), time.Unix(100, 0))
	failed := failures(*got)
	if len(failed) != 1 || failed[0].details["highest"] != uint64(100) || failed[0].details["answer"] != uint64(90) {
		t.Fatalf("failures %v", failed)
	}
}

func TestStatusAnswersKeepOnlyTheHighsAPendingRequestCanUse(t *testing.T) {
	answers, got := recordingAnswers()
	for applied := uint64(1); applied <= 1000; applied++ {
		answer1(answers, "n1", indexed(applied, "a"))
	}
	h := answers.high[lifetime{node: "n1", started: "a"}]
	if len(h.rises) != 1 {
		t.Fatalf("kept %d highs, want 1", len(h.rises))
	}
	slow := answers.tick()
	for applied := uint64(1001); applied <= 1010; applied++ {
		answer1(answers, "n1", indexed(applied, "a"))
	}
	answers.observe("n1", slow, indexed(999, "a"), time.Unix(100, 0))
	failed := failures(*got)
	if len(failed) != 1 || failed[0].details["highest"] != uint64(1000) {
		t.Fatalf("failures %v", failed)
	}
	if len(h.rises) != 1 {
		t.Fatalf("kept %d highs after the slow answer, want 1", len(h.rises))
	}
}

func TestStatusAnswersCompareOnlyTheIndexesAnAnswerHolds(t *testing.T) {
	answers, got := recordingAnswers()
	answer1(answers, "n2", indexed(482, "a"))
	answer1(answers, "n2", nodeStatus{started: "a"})
	answer1(answers, "n2", nodeStatus{applied: 0, started: "a", hasApplied: true})
	failed := failures(*got)
	if len(failed) != 1 || failed[0].property != appliedNeverFalls || failed[0].details["answer"] != uint64(0) {
		t.Fatalf("failures %v", failed)
	}
}

func TestStatusAnswersAcceptARestoreFromANewerSnapshot(t *testing.T) {
	answers, got := recordingAnswers()
	answer1(answers, "n2", indexed(41, "a"))
	answer1(answers, "n2", indexed(276, "a"))
	answer1(answers, "n2", indexed(280, "a"))
	if failed := failures(*got); len(failed) != 0 {
		t.Fatalf("failures %v", failed)
	}
}

func TestStatusAnswersCompareOnlyAnswersThatArrivedBeforeTheRequest(t *testing.T) {
	answers, got := recordingAnswers()
	early := answers.tick()
	late := answers.tick()
	answers.observe("n1", late, indexed(105, "a"), time.Unix(100, 0))
	answers.observe("n1", early, indexed(100, "a"), time.Unix(100, 0))
	if failed := failures(*got); len(failed) != 0 {
		t.Fatalf("failures %v", failed)
	}
	answer1(answers, "n1", indexed(101, "a"))
	if failed := failures(*got); len(failed) != 1 || failed[0].details["highest"] != uint64(105) {
		t.Fatalf("failures %v", failed)
	}
}

func TestStatusAnswersWithoutAStartTimeCompareNothing(t *testing.T) {
	answers, got := recordingAnswers()
	answer1(answers, "n1", indexed(500, ""))
	answer1(answers, "n1", indexed(10, ""))
	if len(*got) != 0 {
		t.Fatalf("assertions %v", *got)
	}
}

func TestStatusDecodesTheAppliedIndexAndTheStartTime(t *testing.T) {
	server, _ := leaderServer(t, answer(http.StatusOK, `{"node":{"start_time":"2026-11-21T19:30:01.5Z","uptime":"5s"},"store":{"db_applied_index":482,"raft":{"last_snapshot_index":"333","state":"Follower"}}}`))
	c := newClient(server.URL)
	status, err := c.indexes(context.Background())
	c.Close()
	if err != nil {
		t.Fatal(err)
	}
	if status != indexed(482, "2026-11-21T19:30:01.5Z") {
		t.Fatalf("status %+v", status)
	}
	server, _ = leaderServer(t, answer(http.StatusOK, `{"node":{"start_time":"2026-11-21T19:30:01.5Z"},"store":{"open":false}}`))
	c = newClient(server.URL)
	status, err = c.indexes(context.Background())
	c.Close()
	if err != nil {
		t.Fatal(err)
	}
	if status != (nodeStatus{started: "2026-11-21T19:30:01.5Z"}) {
		t.Fatalf("closed store: status %+v", status)
	}
}

func TestStatusAnswersIgnoreAFallingSnapshotIndex(t *testing.T) {
	server, _ := leaderServer(t,
		answer(http.StatusOK, `{"node":{"start_time":"a"},"store":{"db_applied_index":545,"raft":{"last_snapshot_index":"545"}}}`),
		answer(http.StatusOK, `{"node":{"start_time":"a"},"store":{"db_applied_index":546,"raft":{"last_snapshot_index":"471"}}}`))
	c := newClient(server.URL)
	defer c.Close()
	answers, got := recordingAnswers()
	for range 2 {
		if _, err := answers.poll(context.Background(), c, "n3"); err != nil {
			t.Fatal(err)
		}
	}
	if failed := failures(*got); len(failed) != 0 {
		t.Fatalf("failures %v", failed)
	}
}

func TestExecuteDecodesTheBodyAsSent(t *testing.T) {
	for _, forward := range []bool{false, true} {
		server, _ := leaderServer(t, answer(http.StatusOK, "{\"results\":[{\"rows_affected\":1,\"last_insert_id\":1}]} "))
		c := newClient(server.URL)
		c.forward = forward
		_, err := c.executeAll(context.Background(), [][]any{{"UPDATE kv SET n = 1"}})
		c.Close()
		if err == nil || runner.IsDefinite(err) {
			t.Fatalf("forward %v: error %v, want an indefinite decode error", forward, err)
		}
	}
}

type recordedRequest struct {
	method string
	path   string
	query  string
	body   string
}

func leaderServer(t *testing.T, answers ...func(http.ResponseWriter)) (*httptest.Server, func() []recordedRequest) {
	t.Helper()
	var mu sync.Mutex
	var requests []recordedRequest
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		if err != nil {
			t.Error(err)
		}
		mu.Lock()
		requests = append(requests, recordedRequest{r.Method, r.URL.Path, r.URL.RawQuery, string(body)})
		n := len(requests)
		mu.Unlock()
		if n > len(answers) {
			t.Errorf("request %d past the last answer", n)
			w.WriteHeader(http.StatusTeapot)
			return
		}
		answers[n-1](w)
	}))
	t.Cleanup(server.Close)
	return server, func() []recordedRequest {
		mu.Lock()
		defer mu.Unlock()
		return slices.Clone(requests)
	}
}

func answer(status int, body string) func(http.ResponseWriter) {
	return func(w http.ResponseWriter) {
		w.WriteHeader(status)
		_, _ = io.WriteString(w, body)
	}
}

var (
	timedOut   = answer(http.StatusInternalServerError, `{"error": "leadership transfer timeout"}`)
	inProgress = answer(http.StatusInternalServerError, `{"error": "leadership transfer in progress"}`)
	accepted   = answer(http.StatusOK, "")
)

func runRetrying(server *httptest.Server, id string, retries int) []stepdownAnswer {
	var answers []stepdownAnswer
	c := newClient(server.URL)
	defer c.Close()
	c.stepdownRetrying(context.Background(), id, retries, func() time.Duration { return 0 }, func() {}, func(a stepdownAnswer) {
		answers = append(answers, a)
	})
	return answers
}

func TestStepdownRetriesATimedOutTransfer(t *testing.T) {
	server, requests := leaderServer(t, timedOut, accepted)
	answers := runRetrying(server, "n2", 2)
	if len(answers) != 2 || !answers[0].timedOut() || answers[1].status != http.StatusOK {
		t.Fatalf("answers %v", answers)
	}
	for _, r := range requests() {
		if r.path != "/leader" || r.query != "wait&redirect" || r.body != `{"id":"n2"}` {
			t.Fatalf("request %+v", r)
		}
	}
}

func TestStepdownStopsAtItsRetryCount(t *testing.T) {
	server, requests := leaderServer(t, timedOut, timedOut)
	if answers := runRetrying(server, "n1", 1); len(answers) != 2 {
		t.Fatalf("answers %v", answers)
	}
	if len(requests()) != 2 {
		t.Fatalf("requests %v", requests())
	}
}

func TestStepdownDoesNotRetryOtherRefusals(t *testing.T) {
	server, _ := leaderServer(t, inProgress)
	answers := runRetrying(server, "n3", 2)
	if len(answers) != 1 || answers[0].timedOut() {
		t.Fatalf("answers %v", answers)
	}
}

func TestStepdownWithoutTargetSendsNoBodyAndFollowsOneRedirect(t *testing.T) {
	leader, leaderRequests := leaderServer(t, accepted)
	follower, _ := leaderServer(t, func(w http.ResponseWriter) {
		w.Header().Set("Location", leader.URL+"/leader?wait&redirect")
		w.WriteHeader(http.StatusMovedPermanently)
	})
	answers := runRetrying(follower, "", 0)
	if len(answers) != 1 || answers[0].status != http.StatusOK {
		t.Fatalf("answers %v", answers)
	}
	if got := leaderRequests(); len(got) != 1 || got[0].body != "" {
		t.Fatalf("leader requests %v", got)
	}
}

func TestSnapshotURLNamesTrailingLogsOnlyWhenDrawn(t *testing.T) {
	if got := snapshotURL("http://127.0.0.1:4001", 7, true); got != "http://127.0.0.1:4001/snapshot?trailing_logs=7" {
		t.Fatalf("drawn %q", got)
	}
	if got := snapshotURL("http://127.0.0.1:4003", 0, false); got != "http://127.0.0.1:4003/snapshot" {
		t.Fatalf("default %q", got)
	}
}

func TestSnapshotGoesToTheDrawnNodeAloneAndRecordsItsAnswer(t *testing.T) {
	trap, _ := leaderServer(t)
	hit := map[string]bool{}
	for range 40 {
		var bases []string
		var requests []func() []recordedRequest
		for range nodeNames {
			server, recorded := leaderServer(t, func(w http.ResponseWriter) {
				w.Header().Set("Location", trap.URL+"/snapshot")
				w.WriteHeader(http.StatusMovedPermanently)
				_, _ = io.WriteString(w, "moved\n")
			})
			bases = append(bases, server.URL)
			requests = append(requests, recorded)
		}
		var out bytes.Buffer
		if err := recordSnapshot(&out, bases, nil); err != nil {
			t.Fatal(err)
		}
		fields := strings.Fields(out.String())
		var sent []recordedRequest
		for i, recorded := range requests {
			if got := recorded(); len(got) > 0 {
				if fields[1] != "node="+nodeNames[i] {
					t.Fatalf("%s answered for line %q", nodeNames[i], out.String())
				}
				sent = append(sent, got...)
			}
		}
		if len(sent) != 1 || sent[0].method != http.MethodPost || sent[0].path != "/snapshot" || sent[0].body != "" {
			t.Fatalf("requests %+v", sent)
		}
		want := "trailing_logs=default"
		if sent[0].query != "" {
			want = sent[0].query
		}
		if len(fields) != 6 || fields[2] != want || strings.Join(fields[3:], " ") != `status 301 "moved"` {
			t.Fatalf("line %q for query %q", out.String(), sent[0].query)
		}
		hit[fields[1]] = true
	}
	if len(hit) != len(nodeNames) {
		t.Fatalf("nodes reached %v", hit)
	}
}

func TestSnapshotTrailingLogsAreLogUniformFromOneTo1023(t *testing.T) {
	var ranges [snapshotExponents]int
	seen := map[uint64]bool{}
	defaults := 0
	for range 4000 {
		trailing, set := snapshotTrailing()
		if !set {
			defaults++
			continue
		}
		if trailing < 1 || trailing > 1023 {
			t.Fatalf("trailing_logs %d", trailing)
		}
		ranges[bits.Len64(trailing)-1]++
		seen[trailing] = true
	}
	if defaults < 850 || defaults > 1150 {
		t.Fatalf("%d defaults in 4000", defaults)
	}
	for e, n := range ranges {
		if n < 220 || n > 380 {
			t.Fatalf("%d draws from %d to %d", n, 1<<e, 1<<(e+1)-1)
		}
	}
	if len(seen) < 500 {
		t.Fatalf("%d distinct counts", len(seen))
	}
}

func TestOldestFollowerIsTheFollowerThatCompactedTheFewestEntries(t *testing.T) {
	views := []raftView{
		{answered: true, state: "Follower", snapshot: 474, last: 590, trailing: 80},
		{answered: true, state: "Leader", snapshot: 128, last: 590, trailing: 80},
		{answered: true, state: "Follower", snapshot: 399, last: 588, trailing: 80},
	}
	if got := oldestFollower(views); got != "n3" {
		t.Fatalf("oldestFollower = %q, want n3", got)
	}
}

func TestOldestFollowerCountsTheTrailingLogsAfterTheSnapshot(t *testing.T) {
	views := []raftView{
		{answered: true, state: "Follower", snapshot: 100, last: 1000, trailing: 200},
		{answered: true, state: "Leader", snapshot: 200, last: 1000, trailing: 200},
		{answered: true, state: "Follower", snapshot: 200, last: 205, trailing: 200},
	}
	if got := oldestFollower(views); got != "n3" {
		t.Fatalf("oldestFollower = %q, want n3", got)
	}
}

func TestCompactedThroughIsZeroWhileTheLogFitsInTheTrailingLogs(t *testing.T) {
	view := raftView{answered: true, state: "Follower", snapshot: 64, last: 70, trailing: 80}
	if got := view.compactedThrough(); got != 0 {
		t.Fatalf("compactedThrough = %d, want 0", got)
	}
}

func TestOldestFollowerSkipsNodesThatDidNotAnswer(t *testing.T) {
	views := []raftView{
		{answered: true, state: "Follower", snapshot: 474, last: 590, trailing: 80},
		{answered: true, state: "Leader", snapshot: 481, last: 590, trailing: 80},
		{state: "Follower"},
	}
	if got := oldestFollower(views); got != "n1" {
		t.Fatalf("oldestFollower = %q, want n1", got)
	}
}

func TestOldestFollowerWithoutAFollowerLeavesTheTargetToRqlite(t *testing.T) {
	views := []raftView{{answered: true, state: "Leader"}, {}, {answered: true, state: "Candidate"}}
	if got := oldestFollower(views); got != "" {
		t.Fatalf("oldestFollower = %q, want no target", got)
	}
}

func TestRaftViewReadsTheStoreTrailingLogs(t *testing.T) {
	n := fakeNodes(t)
	status := func(trailing string) http.HandlerFunc {
		return func(w http.ResponseWriter, _ *http.Request) {
			fmt.Fprintf(w, `{"store":{%s"raft":{"state":"Follower","term":"3","commit_index":"900","last_log_index":"900","last_snapshot_index":"832"},"leader":{"node_id":"n2"}}}`, trailing)
		}
	}
	n[0].handle("/status", status(`"trailing_logs":80,`))
	n[1].handle("/status", status(""))
	with := raftViewOf(context.Background(), nodes[0])
	if !with.answered || with.trailing != 80 || with.compactedThrough() != 820 {
		t.Fatalf("view %+v compacted through %d, want trailing 80 and 820", with, with.compactedThrough())
	}
	without := raftViewOf(context.Background(), nodes[1])
	if !without.answered || without.trailing != 0 || without.compactedThrough() != 832 {
		t.Fatalf("view %+v compacted through %d, want trailing 0 and 832", without, without.compactedThrough())
	}
}

func loadTemplateWith(t *testing.T, placeholders int) []byte {
	t.Helper()
	var template []byte
	template = append(template, "SQLite format 3\x00"...)
	for index := range placeholders {
		template = append(template, fmt.Sprintf("\x00row%s%s\x00", loadPlaceholder, fmt.Sprintf("k%d", index))...)
	}
	path := filepath.Join(t.TempDir(), "load-template.sqlite")
	if err := os.WriteFile(path, template, 0o644); err != nil {
		t.Fatal(err)
	}
	previous := loadTemplate
	loadTemplate = path
	t.Cleanup(func() { loadTemplate = previous })
	return template
}

func TestLoadSendsTheTemplateWithTheTokenInEveryKey(t *testing.T) {
	keys := family.Register{}.LoadKeys()
	template := loadTemplateWith(t, len(keys))
	server, requests := leaderServer(t, answer(http.StatusOK, `{"results":[]}`))
	c := newClient(server.URL)
	defer c.Close()
	if err := c.load(context.Background(), "token-1"); err != nil {
		t.Fatal(err)
	}
	got := requests()
	if len(got) != 1 || got[0].method != http.MethodPost || got[0].path != "/db/load" || got[0].query != "" {
		t.Fatalf("requests %+v, want one POST to /db/load without redirect", got)
	}
	body := got[0].body
	if len(body) != len(template) || strings.Contains(body, loadPlaceholder) {
		t.Fatalf("body %q keeps a placeholder or changes length", body)
	}
	for _, key := range keys {
		if !strings.Contains(body, family.LoadValue("token-1", key)) {
			t.Fatalf("body %q lacks the load value of %s", body, key)
		}
	}
}

func TestLoadAnswersThatApplyNothingAreDefinite(t *testing.T) {
	loadTemplateWith(t, len(family.Register{}.LoadKeys()))
	for _, tc := range []struct {
		name     string
		answer   func(http.ResponseWriter)
		definite bool
	}{
		{"leader not found", answer(http.StatusServiceUnavailable, "leader not found\n"), true},
		{"redirect", answer(http.StatusMovedPermanently, ""), true},
		{"refused forward", answer(http.StatusInternalServerError, "dial tcp 10.77.0.1:4002: connect: connection refused"), true},
		{"store error", answer(http.StatusInternalServerError, "context deadline exceeded"), false},
		{"error after apply", answer(http.StatusOK, `{"error":"timeout"}`), false},
		{"undecodable", answer(http.StatusOK, "results"), false},
	} {
		server, _ := leaderServer(t, tc.answer)
		c := newClient(server.URL)
		err := c.load(context.Background(), "token-1")
		c.Close()
		if err == nil || runner.IsDefinite(err) != tc.definite {
			t.Fatalf("%s: error %v, want definite %v", tc.name, err, tc.definite)
		}
	}
}

func TestLoadRefusesATemplateWithoutOnePlaceholderPerKey(t *testing.T) {
	loadTemplateWith(t, len(family.Register{}.LoadKeys())-1)
	server, requests := leaderServer(t)
	c := newClient(server.URL)
	defer c.Close()
	if err := c.load(context.Background(), "token-1"); err == nil || !runner.IsDefinite(err) {
		t.Fatalf("error %v, want a definite refusal", err)
	}
	if got := requests(); len(got) != 0 {
		t.Fatalf("requests %+v, want none", got)
	}
}

func TestNodeCountIsOneOrThreeAndDefaultsToThree(t *testing.T) {
	for _, tc := range []struct {
		value string
		want  int
		ok    bool
	}{
		{"", 3, true},
		{"1", 1, true},
		{"3", 3, true},
		{"0", 0, false},
		{"2", 0, false},
		{"4", 0, false},
		{"01", 0, false},
		{"x", 0, false},
	} {
		t.Setenv(nodesEnv, tc.value)
		got, err := nodeCount()
		if got != tc.want || (err == nil) != tc.ok {
			t.Fatalf("%q: got %d, %v; want %d, ok %v", tc.value, got, err, tc.want, tc.ok)
		}
		if err != nil && !strings.Contains(err.Error(), "want 1 or 3") {
			t.Fatalf("%q: error %q does not name the allowed counts", tc.value, err)
		}
	}
}

func TestLoadRateIsOffUnlessSet(t *testing.T) {
	for _, tc := range []struct {
		value string
		want  uint64
		ok    bool
	}{
		{"", 0, true},
		{"20", 20, true},
		{"65535", 65535, true},
		{"65536", 0, false},
		{"x", 0, false},
	} {
		t.Setenv(loadEnv, tc.value)
		got, err := loadRate()
		if got != tc.want || (err == nil) != tc.ok {
			t.Fatalf("%q: got %d, %v; want %d, ok %v", tc.value, got, err, tc.want, tc.ok)
		}
	}
}
