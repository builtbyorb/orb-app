package main

import "C"

import (
	"bufio"
	"context"
	"embed"
	"encoding/json"
	"io"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unsafe"

	"golang.org/x/crypto/ssh"
)

//go:embed project_bridge.py
var projectBridge string

//go:embed orb-codex/*.js orb-codex/*.py
var orbCodex embed.FS

type projectStream struct {
	cancel context.CancelFunc
	input  chan string
	output chan []byte
	// Read is called on the egui thread. Preserve a frame across buffer retries.
	mu      sync.Mutex
	pending []byte
}

var projectStreams sync.Map
var nextProjectStream atomic.Uint64

//export OrbProjectStart
func OrbProjectStart(peer, request *C.char) C.ulonglong {
	job, client := liveJob(C.GoString(peer))
	if client == nil {
		return 0
	}
	payload := C.GoString(request)
	var req struct{ Mode string }
	if json.Unmarshal([]byte(payload), &req) != nil {
		return 0
	}
	if req.Mode == "install" {
		entries, err := orbCodex.ReadDir("orb-codex")
		if err != nil {
			return 0
		}
		files := make(map[string]string, len(entries))
		for _, entry := range entries {
			data, err := orbCodex.ReadFile("orb-codex/" + entry.Name())
			if err != nil {
				return 0
			}
			files[entry.Name()] = string(data)
		}
		data, err := json.Marshal(map[string]any{"mode": "install", "files": files})
		if err != nil {
			return 0
		}
		payload = string(data)
	}
	var ctx context.Context
	var cancel context.CancelFunc
	if req.Mode == "chat" {
		ctx, cancel = context.WithCancel(job.ctx)
	} else {
		ctx, cancel = context.WithTimeout(job.ctx, 42*time.Second)
	}
	stream := &projectStream{cancel: cancel, input: make(chan string, 16), output: make(chan []byte, 8)}
	id := nextProjectStream.Add(1)
	projectStreams.Store(id, stream)
	go runProjectStream(ctx, client, stream, payload)
	return C.ulonglong(id)
}

//export OrbProjectStop
func OrbProjectStop(id C.ulonglong) {
	if value, ok := projectStreams.LoadAndDelete(uint64(id)); ok {
		value.(*projectStream).cancel()
	}
}

//export OrbProjectSend
func OrbProjectSend(id C.ulonglong, input *C.char) C.int {
	value, ok := projectStreams.Load(uint64(id))
	if !ok {
		return 0
	}
	select {
	case value.(*projectStream).input <- C.GoString(input):
		return 1
	default:
		return 0
	}
}

//export OrbProjectRead
func OrbProjectRead(id C.ulonglong, buf *C.char, size C.int) C.int {
	value, ok := projectStreams.Load(uint64(id))
	if !ok {
		return -1
	}
	stream := value.(*projectStream)
	stream.mu.Lock()
	defer stream.mu.Unlock()
	if stream.pending == nil {
		select {
		case frame, alive := <-stream.output:
			if !alive {
				return -1
			}
			stream.pending = frame
		default:
			return 0
		}
	}
	if len(stream.pending) > int(size) {
		return -C.int(len(stream.pending))
	}
	n := copy(unsafe.Slice((*byte)(unsafe.Pointer(buf)), int(size)), stream.pending)
	stream.pending = nil
	return C.int(n)
}

func runProjectStream(ctx context.Context, client *ssh.Client, stream *projectStream, request string) {
	defer close(stream.output)
	defer stream.cancel()
	send := func(data []byte) bool {
		select {
		case stream.output <- data:
			return true
		case <-ctx.Done():
			return false
		}
	}
	fail := func(err error) {
		msg, _ := json.Marshal(map[string]string{"error": err.Error()})
		send(msg)
	}
	session, err := client.NewSession()
	if err != nil {
		fail(err)
		return
	}
	defer session.Close()
	defer context.AfterFunc(ctx, func() { session.Close() })()
	input, err := session.StdinPipe()
	if err != nil {
		fail(err)
		return
	}
	output, err := session.StdoutPipe()
	if err != nil {
		fail(err)
		return
	}
	session.Stderr = io.Discard
	if err := session.Start("exec python3 -u -c '" + strings.ReplaceAll(projectBridge, "'", "'\\''") + "'"); err != nil {
		fail(err)
		return
	}
	go func() {
		defer input.Close()
		if _, err := io.WriteString(input, request+"\n"); err != nil {
			return
		}
		for {
			select {
			case message := <-stream.input:
				if _, err := io.WriteString(input, message+"\n"); err != nil {
					return
				}
			case <-ctx.Done():
				return
			}
		}
	}()
	reader := bufio.NewScanner(output)
	reader.Buffer(make([]byte, 64*1024), 64*1024*1024)
	for reader.Scan() {
		if !json.Valid(reader.Bytes()) {
			continue
		}
		if !send(append([]byte(nil), reader.Bytes()...)) {
			return
		}
	}
	if err := reader.Err(); err != nil {
		fail(err)
	}
	if err := session.Wait(); err != nil && ctx.Err() == nil {
		fail(err)
	}
}
