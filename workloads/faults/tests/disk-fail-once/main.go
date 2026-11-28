// SPDX-License-Identifier: AGPL-3.0-or-later

package main

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"syscall"
	"time"
)

const (
	dataPath   = "/tmp/f/data"
	markerPath = "/tmp/disk-fail-once-armed"
	pageSize   = 4096
)

func record(message string) {
	line, err := json.Marshal(map[string]any{"antithesis_assert": map[string]any{
		"hit":          true,
		"must_hit":     true,
		"assert_type":  "sometimes",
		"display_type": "Sometimes",
		"message":      message,
		"condition":    true,
		"id":           message,
		"location": map[string]any{
			"class":        "disk-fail-once",
			"function":     "node",
			"file":         "main.go",
			"begin_line":   0,
			"begin_column": 0,
		},
		"details": nil,
	}})
	if err != nil {
		panic(err)
	}
	sink, err := os.OpenFile(filepath.Join(os.Getenv("ANTITHESIS_OUTPUT_DIR"), "sdk.jsonl"), os.O_WRONLY|os.O_APPEND, 0)
	if err != nil {
		panic(err)
	}
	defer sink.Close()
	if _, err := sink.Write(append(line, '\n')); err != nil {
		panic(err)
	}
}

func outcome(err error) string {
	if err == nil {
		return "ok"
	}
	var errno syscall.Errno
	if errors.As(err, &errno) {
		return errno.Error()
	}
	return err.Error()
}

func pattern(fill byte) []byte {
	return bytes.Repeat([]byte{fill}, pageSize)
}

func contents(file *os.File) string {
	page := make([]byte, pageSize)
	read, err := file.ReadAt(page, 0)
	switch {
	case read < pageSize:
		return fmt.Sprintf("%d bytes (%s)", read, outcome(err))
	case bytes.Equal(page, pattern('A')):
		return "pattern A"
	case bytes.Equal(page, pattern('B')):
		return "pattern B"
	default:
		return "other bytes"
	}
}

func overwrite(file *os.File, fill byte, sync func(int) error) error {
	if _, err := file.WriteAt(pattern(fill), 0); err != nil {
		return err
	}
	return sync(int(file.Fd()))
}

func idle() {
	for {
		time.Sleep(time.Hour)
	}
}

func node() {
	if file, err := os.Open(dataPath); err == nil {
		record("after the restart the read finds " + contents(file))
		idle()
	}
	file, err := os.OpenFile(dataPath, os.O_RDWR|os.O_CREATE|syscall.O_NOATIME, 0o644)
	if err != nil {
		record("open: " + outcome(err))
		idle()
	}
	result := overwrite(file, 'A', syscall.Fsync)
	if result == nil {
		var directory *os.File
		directory, result = os.Open(filepath.Dir(dataPath))
		if result == nil {
			result = directory.Sync()
			directory.Close()
		}
	}
	record("step 1: write A and fsync: " + outcome(result))
	sync, syncName := syscall.Fdatasync, "fdatasync"
	for {
		if armed, err := os.ReadFile(markerPath); err == nil {
			if string(armed) == "fsync" {
				sync, syncName = syscall.Fsync, "fsync"
			}
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	time.Sleep(time.Second)
	record("step 3: write B and " + syncName + ": " + outcome(overwrite(file, 'B', sync)))
	record("step 4: the read finds " + contents(file))
	record("step 5: fdatasync: " + outcome(syscall.Fdatasync(int(file.Fd()))))
	idle()
}

func arm(content string) {
	staged := markerPath + ".staged"
	err := os.WriteFile(staged, []byte(content), 0o644)
	if err == nil {
		err = os.Rename(staged, markerPath)
	}
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func main() {
	const usage = "usage: disk-fail-once node|arm|arm-fsync"
	if len(os.Args) != 2 {
		fmt.Fprintln(os.Stderr, usage)
		os.Exit(2)
	}
	switch os.Args[1] {
	case "node":
		node()
	case "arm":
		arm("")
	case "arm-fsync":
		arm("fsync")
	default:
		fmt.Fprintln(os.Stderr, usage)
		os.Exit(2)
	}
}
