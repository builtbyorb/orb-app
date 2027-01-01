package main

import "C"

import (
	"bufio"
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"io"
	"regexp"
	"strings"
	"sync"
	"time"
	"unsafe"

	"golang.org/x/crypto/ssh"
)

type desktopListStatus struct {
	State     string          `json:"state"`
	Message   string          `json:"message,omitempty"`
	Items     json.RawMessage `json:"items,omitempty"`
	Resources bool            `json:"supports_resources"`
	Result    json.RawMessage `json:"result,omitempty"`
}

type desktopRequest struct {
	Op     string          `json:"op"`
	Name   string          `json:"name,omitempty"`
	ID     string          `json:"id,omitempty"`
	Limits json.RawMessage `json:"limits,omitempty"`
}

var desktopID = regexp.MustCompile(`^[a-f0-9]{64}$`)

func liveJob(peer string) (*sshJob, *ssh.Client) {
	sshMu.Lock()
	defer sshMu.Unlock()
	if job := sshJobs[peer]; job != nil && job.state.State == "connected" {
		return job, job.client
	}
	return nil, nil
}

//export OrbDesktopsStatus
func OrbDesktopsStatus(id, buf *C.char, size C.int) C.int {
	sshMu.Lock()
	state := desktopListStatus{State: "idle"}
	if job := sshJobs[C.GoString(id)]; job != nil {
		state = job.desktops
	}
	sshMu.Unlock()
	return copyJSON(state, buf, size)
}

//export OrbDesktopsRequest
func OrbDesktopsRequest(id, input *C.char) C.int {
	peer, payload := C.GoString(id), C.GoString(input)
	var req desktopRequest
	if len(payload) > 1024 || json.Unmarshal([]byte(payload), &req) != nil {
		return 0
	}
	switch {
	case req.Op == "list":
	case req.Op == "create" && len(req.Name) > 0 && len(req.Name) <= 48:
	case req.Op == "start" && desktopID.MatchString(req.ID):
	case req.Op == "resources" && (req.ID == "" || desktopID.MatchString(req.ID)):
	case (req.Op == "configure" || req.Op == "restart") && desktopID.MatchString(req.ID):
	default:
		return 0
	}
	job, client := liveJob(peer)
	if client == nil {
		return 0
	}
	sshMu.Lock()
	if sshJobs[peer] != job || job.desktops.State == "working" {
		sshMu.Unlock()
		return 0
	}
	job.desktops.State = "working"
	job.desktops.Result = nil
	job.desktops.Message = "Contacting Orb Desktop…"
	sshMu.Unlock()
	go manageDesktops(peer, job, client, req, payload)
	return 1
}

func manageDesktops(peer string, job *sshJob, client *ssh.Client, req desktopRequest, payload string) {
	ctx, cancel := context.WithTimeout(job.ctx, 10*time.Minute)
	defer cancel()
	update := func(state, message string, data json.RawMessage) {
		sshMu.Lock()
		defer sshMu.Unlock()
		if sshJobs[peer] == job {
			job.desktops.State = state
			job.desktops.Message = message
			if data != nil {
				if req.Op == "resources" || req.Op == "configure" {
					job.desktops.Result = data
				} else {
					job.desktops.Items = data
				}
			}
		}
	}

	session, err := client.NewSession()
	if err != nil {
		update("error", "Couldn’t open a desktop management channel.", nil)
		return
	}
	defer session.Close()
	stop := context.AfterFunc(ctx, func() { _ = session.Close() })
	defer stop()
	session.Stdin = strings.NewReader(payload + "\n")
	var output limitedOutput
	stderr, _ := session.StderrPipe()
	done := make(chan string, 1)
	go func() {
		scan := bufio.NewScanner(stderr)
		last := ""
		for scan.Scan() {
			line := scan.Text()
			if line == "ORB_DESKTOP_RESOURCE_LIMITS=1" || line == "ORB_DESKTOP_RESOURCE_LIMITS=0" {
				sshMu.Lock()
				if sshJobs[peer] == job {
					job.desktops.Resources = line == "ORB_DESKTOP_RESOURCE_LIMITS=1"
				}
				sshMu.Unlock()
				continue
			}
			last = line
			if len(last) > 300 {
				last = last[:300]
			}
			update("working", last, nil)
		}
		done <- last
	}()
	session.Stdout = &output
	requiresResources := req.Op == "resources" || req.Op == "configure" || req.Op == "restart" ||
		(req.Op == "create" && len(req.Limits) > 0 && string(req.Limits) != "null")
	command := `if [ ! -x ` + desktopPath + ` ]; then echo 'Install Orb Desktop on this server first.' >&2; exit 1; fi; case "$(` +
		desktopPath + ` --version)" in 0.1.0) echo 'Update Orb Desktop on this server before managing desktops.' >&2; exit 1;; esac; ` +
		`if ` + desktopPath + ` --resource-limits-supported >/dev/null 2>&1; then echo 'ORB_DESKTOP_RESOURCE_LIMITS=1' >&2; else echo 'ORB_DESKTOP_RESOURCE_LIMITS=0' >&2; `
	if requiresResources {
		command += `echo 'Update Orb Desktop on this server to manage resource limits.' >&2; exit 1; `
	}
	command += `fi; exec ` + desktopPath + ` --manage`
	err = session.Run(command)
	_ = session.Close()
	last := <-done
	if ctx.Err() != nil {
		update("error", "The desktop operation timed out or SSH disconnected.", nil)
	} else if err != nil {
		if last == "" {
			last = "The desktop operation failed."
		}
		update("error", last, nil)
	} else {
		raw := json.RawMessage(strings.TrimSpace(output.String()))
		shape := byte('[')
		if req.Op == "resources" || req.Op == "configure" {
			shape = '{'
		}
		if len(raw) == 0 || raw[0] != shape || !json.Valid(raw) {
			update("error", "Invalid desktop management response.", nil)
		} else {
			update("ready", "", raw)
		}
	}
}

type limitedOutput struct{ strings.Builder }

func (out *limitedOutput) Write(bytes []byte) (int, error) {
	if out.Len()+len(bytes) > 1024*1024 {
		return 0, errors.New("desktop inventory is too large")
	}
	return out.Builder.Write(bytes)
}

type desktopViewer struct {
	id       uint64
	ctx      context.Context
	cancel   context.CancelFunc
	requests chan string
	frame    []byte
	waiting  bool
	ended    bool
}

var viewerMu sync.Mutex
var activeViewer *desktopViewer
var viewerGeneration uint64

//export OrbViewStart
func OrbViewStart(peer, id *C.char) C.ulonglong {
	target := C.GoString(id)
	job, client := liveJob(C.GoString(peer))
	if client == nil || !desktopID.MatchString(target) {
		return 0
	}
	ctx, cancel := context.WithCancel(job.ctx)
	viewer := &desktopViewer{ctx: ctx, cancel: cancel, requests: make(chan string, 1)}
	viewerMu.Lock()
	if activeViewer != nil {
		activeViewer.cancel()
	}
	viewerGeneration++
	viewer.id = viewerGeneration
	activeViewer = viewer
	viewerMu.Unlock()
	go streamDesktop(client, target, viewer)
	return C.ulonglong(viewer.id)
}

//export OrbViewStop
func OrbViewStop(id C.ulonglong) {
	viewerMu.Lock()
	defer viewerMu.Unlock()
	if activeViewer != nil && activeViewer.id == uint64(id) {
		activeViewer.cancel()
		activeViewer = nil
	}
}

//export OrbViewRequest
func OrbViewRequest(id C.ulonglong, input *C.char) C.int {
	viewerMu.Lock()
	defer viewerMu.Unlock()
	viewer := activeViewer
	payload := C.GoString(input)
	if viewer == nil || viewer.id != uint64(id) || viewer.ended || viewer.waiting || viewer.frame != nil || len(payload) > 32000 || !json.Valid([]byte(payload)) {
		return 0
	}
	viewer.waiting = true
	viewer.requests <- payload
	return 1
}

//export OrbViewRead
func OrbViewRead(id C.ulonglong, buf *C.char, size C.int) C.int {
	viewerMu.Lock()
	defer viewerMu.Unlock()
	if activeViewer == nil || activeViewer.id != uint64(id) {
		return -1
	}
	if activeViewer.frame == nil {
		return 0
	}
	frame := activeViewer.frame
	if len(frame) > int(size) {
		return -C.int(len(frame))
	}
	copy(unsafe.Slice((*byte)(unsafe.Pointer(buf)), len(frame)), frame)
	activeViewer.frame = nil
	return C.int(len(frame))
}

func streamDesktop(client *ssh.Client, id string, viewer *desktopViewer) {
	errorMessage := "The desktop viewer disconnected."
	defer func() {
		viewerMu.Lock()
		defer viewerMu.Unlock()
		viewer.ended = true
		viewer.waiting = false
		if activeViewer == viewer {
			viewer.frame = []byte("E" + errorMessage)
		}
	}()
	session, err := client.NewSession()
	if err != nil {
		return
	}
	defer session.Close()
	stop := context.AfterFunc(viewer.ctx, func() { _ = session.Close() })
	defer stop()
	input, err := session.StdinPipe()
	if err != nil {
		return
	}
	output, err := session.StdoutPipe()
	if err != nil {
		return
	}
	stderr, err := session.StderrPipe()
	if err != nil {
		return
	}
	lastError := make(chan string, 1)
	go func() {
		var text limitedOutput
		_, _ = io.Copy(&text, io.LimitReader(stderr, 2048))
		lastError <- strings.TrimSpace(text.String())
	}()
	if err := session.Start(`exec ` + desktopPath + ` --view ` + id); err != nil {
		return
	}
	defer input.Close()
	for {
		select {
		case <-viewer.ctx.Done():
			return
		case request := <-viewer.requests:
			timer := time.AfterFunc(25*time.Second, func() { _ = session.Close() })
			if _, err := io.WriteString(input, request+"\n"); err != nil {
				timer.Stop()
				return
			}
			var header [5]byte
			if _, err = io.ReadFull(output, header[:]); err != nil {
				timer.Stop()
				select {
				case message := <-lastError:
					if message != "" {
						errorMessage = message
					}
				case <-time.After(150 * time.Millisecond):
				}
				return
			}
			size := binary.BigEndian.Uint32(header[1:])
			if size > 8*1024*1024 || !strings.ContainsRune("JSE", rune(header[0])) {
				timer.Stop()
				errorMessage = "Invalid desktop frame."
				return
			}
			data := make([]byte, int(size)+1)
			data[0] = header[0]
			_, err := io.ReadFull(output, data[1:])
			timer.Stop()
			if err != nil {
				return
			}
			if header[0] == 'E' {
				errorMessage = string(data[1:])
				return
			}
			viewerMu.Lock()
			viewer.waiting = false
			viewer.frame = data
			viewerMu.Unlock()
		}
	}
}
