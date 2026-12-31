package main

import "C"

import (
	"bufio"
	"context"
	"embed"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"strings"
	"sync"
	"sync/atomic"
	"time"
	"unsafe"

	"golang.org/x/crypto/ssh"
)

//go:embed project_bridge.py
var projectBridge string

//go:embed prompt_suggestion.cjs
var promptSuggestion string

//go:embed orb-codex/*.js orb-codex/*.py
var orbCodex embed.FS

type projectStream struct {
	cancel context.CancelFunc
	input  chan projectMessage
	output chan []byte
	// Read is called on the egui thread. Preserve a frame across buffer retries.
	mu      sync.Mutex
	pending []byte
}

type projectMessage struct {
	line  string
	paths []string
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
	var req struct{ Mode, PID string }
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
	} else if req.Mode == "chat_attachment" {
		ctx, cancel = context.WithTimeout(job.ctx, 10*time.Minute)
	} else {
		ctx, cancel = context.WithTimeout(job.ctx, 42*time.Second)
	}
	stream := &projectStream{cancel: cancel, input: make(chan projectMessage, 16), output: make(chan []byte, 8)}
	id := nextProjectStream.Add(1)
	projectStreams.Store(id, stream)
	bridge := projectBridge
	if req.Mode == "suggest" {
		script, _ := json.Marshal(promptSuggestion)
		bridge = "PROMPT_SUGGESTION = " + string(script) + "\n" + bridge
	}
	go runProjectStream(ctx, client, stream, payload, bridge, C.GoString(peer), req.PID)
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
	return queueProjectMessage(id, projectMessage{line: C.GoString(input)})
}

//export OrbProjectSendFiles
func OrbProjectSendFiles(id C.ulonglong, input, paths *C.char) C.int {
	message := projectMessage{line: C.GoString(input)}
	if json.Unmarshal([]byte(C.GoString(paths)), &message.paths) != nil || len(message.paths) == 0 {
		return 0
	}
	return queueProjectMessage(id, message)
}

func queueProjectMessage(id C.ulonglong, message projectMessage) C.int {
	value, ok := projectStreams.Load(uint64(id))
	if !ok {
		return 0
	}
	select {
	case value.(*projectStream).input <- message:
		return 1
	default:
		return 0
	}
}

func writeProjectMessage(output io.Writer, message projectMessage) error {
	if len(message.paths) == 0 {
		_, err := io.WriteString(output, message.line+"\n")
		return err
	}
	var request struct {
		Job struct {
			Item struct {
				Files []struct {
					Size int64
				}
			}
		}
	}
	if err := json.Unmarshal([]byte(message.line), &request); err != nil || len(request.Job.Item.Files) != len(message.paths) {
		return fmt.Errorf("Invalid attachment metadata")
	}
	if _, err := io.WriteString(output, message.line+"\n"); err != nil {
		return err
	}
	for i, path := range message.paths {
		if err := streamProjectFile(output, path, request.Job.Item.Files[i].Size); err != nil {
			return err
		}
	}
	_, err := io.WriteString(output, "end\n")
	return err
}

func streamProjectFile(output io.Writer, path string, size int64) error {
	file, err := os.Open(path)
	if err != nil {
		return fmt.Errorf("An attachment could not be opened. Remove it and select it again.")
	}
	defer file.Close()
	info, err := file.Stat()
	if err != nil || !info.Mode().IsRegular() || info.Size() != size {
		return fmt.Errorf("An attachment changed. Remove it and select it again.")
	}
	_, err = io.CopyN(output, file, size)
	return err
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

func runProjectStream(ctx context.Context, client *ssh.Client, stream *projectStream, request, bridge, host, pid string) {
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
	if err := session.Start("exec python3 -u -c '" + strings.ReplaceAll(bridge, "'", "'\\''") + "'"); err != nil {
		fail(err)
		return
	}
	writeError := make(chan error, 1)
	go func() {
		defer input.Close()
		if _, err := io.WriteString(input, request+"\n"); err != nil {
			return
		}
		for {
			select {
			case message := <-stream.input:
				if err := writeProjectMessage(input, message); err != nil {
					writeError <- err
					session.Close()
					return
				}
				if pid != "" {
					watchSubmittedTurn(host, pid, message.line)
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
	select {
	case err := <-writeError:
		if ctx.Err() == nil {
			fail(err)
		}
		return
	default:
	}
	if err := reader.Err(); err != nil {
		fail(err)
	}
	if err := session.Wait(); err != nil && ctx.Err() == nil {
		fail(err)
	}
}
