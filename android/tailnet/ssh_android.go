package main

import "C"

import (
	"context"
	"encoding/json"
	"net"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"
	"unsafe"

	"golang.org/x/crypto/ssh"
	"tailscale.com/ipn/ipnstate"
)

type peer struct {
	ID     string `json:"id"`
	Name   string `json:"name"`
	IP     string `json:"ip"`
	Online bool   `json:"online"`
}

// peers is protected by the tailnet mutex.
var peers []peer

func visiblePeers(info *ipnstate.Status) []peer {
	list := make([]peer, 0, len(info.Peer))
	for _, device := range info.Peer {
		if device == nil || device.ID == "" || len(device.TailscaleIPs) == 0 {
			continue
		}
		ip := device.TailscaleIPs[0]
		for _, addr := range device.TailscaleIPs {
			if addr.Is4() {
				ip = addr
				break
			}
		}
		name := strings.TrimSpace(device.HostName)
		if name == "" {
			name = strings.TrimSuffix(device.DNSName, ".")
		}
		if name == "" {
			name = ip.String()
		}
		list = append(list, peer{string(device.ID), name, ip.String(), device.Online})
	}
	sort.Slice(list, func(i, j int) bool {
		if list[i].Online != list[j].Online {
			return list[i].Online
		}
		if list[i].Name == list[j].Name {
			return list[i].ID < list[j].ID
		}
		return list[i].Name < list[j].Name
	})
	return list
}

func copyJSON(value any, buf *C.char, size C.int) C.int {
	data, err := json.Marshal(value)
	if err != nil || size <= 0 {
		return 0
	}
	if len(data) > int(size) {
		return -C.int(len(data))
	}
	return C.int(copy(unsafe.Slice((*byte)(unsafe.Pointer(buf)), int(size)), data))
}

//export OrbPeers
func OrbPeers(buf *C.char, size C.int) C.int {
	mu.Lock()
	list := peers
	mu.Unlock()
	return copyJSON(list, buf, size)
}

type sshJob struct {
	ctx          context.Context
	client       *ssh.Client
	desktops     desktopListStatus
	cancel       context.CancelFunc
	trust        chan string
	state        sshUpdate
	desktop      chan string
	desktopState desktopUpdate
}

var (
	sshMu   sync.Mutex
	sshJobs = make(map[string]*sshJob)
)

//export OrbSSHStart
func OrbSSHStart(id, user, identity, pinned *C.char, port C.int, password *C.char, length C.int, install C.int) C.int {
	username := strings.TrimSpace(C.GoString(user))
	if username == "" || port < 1 || port > 65535 || length < 0 {
		return 0
	}
	mu.Lock()
	run := current
	var ip string
	peerID := C.GoString(id)
	for _, device := range peers {
		if device.ID == peerID && device.Online {
			ip = device.IP
			break
		}
	}
	if run == nil || run.node == nil || run.ctx.Err() != nil || ip == "" {
		mu.Unlock()
		return 0
	}
	dial, parent := run.node.Dial, run.ctx
	mu.Unlock()

	sshMu.Lock()
	defer sshMu.Unlock()
	if sshJobs[peerID] != nil {
		return 0
	}
	ctx, cancel := context.WithCancel(parent)
	job := &sshJob{
		ctx:    ctx,
		cancel: cancel, trust: make(chan string, 1),
		desktop: make(chan string, 1),
		state:   sshUpdate{State: "working", Message: "Connecting through Tailscale…"},
	}
	sshJobs[peerID] = job
	req := sshRequest{
		address: net.JoinHostPort(ip, strconv.Itoa(int(port))), user: username,
		identity: C.GoString(identity), pinned: C.GoString(pinned),
		password: C.GoBytes(unsafe.Pointer(password), length), install: install != 0,
	}
	req.clientReady = func(client *ssh.Client) {
		sshMu.Lock()
		defer sshMu.Unlock()
		if sshJobs[peerID] == job {
			job.client = client
		}
	}
	req.desktop = job.desktop
	req.reportDesktop = func(result desktopUpdate) {
		sshMu.Lock()
		defer sshMu.Unlock()
		if sshJobs[peerID] == job && ctx.Err() == nil {
			job.desktopState = result
		}
	}
	go func() {
		defer cancel()
		defer func() {
			sshMu.Lock()
			defer sshMu.Unlock()
			if ctx.Err() != nil && sshJobs[peerID] == job {
				delete(sshJobs, peerID)
			}
		}()
		delay := 3 * time.Second
		for {
			var retryable bool
			runSSH(ctx, dial, req, job.trust, func(result sshUpdate) {
				sshMu.Lock()
				defer sshMu.Unlock()
				if ctx.Err() == nil && sshJobs[peerID] == job {
					job.state = result
				}
				retryable = result.Retryable
				if result.State == "connected" {
					req.pinned = result.Fingerprint
					delay = 3 * time.Second
				}
			})
			if ctx.Err() != nil || req.install || req.pinned == "" || !retryable || !backgroundConnectionActive() {
				return
			}
			sshMu.Lock()
			if sshJobs[peerID] == job {
				job.client = nil
			}
			sshMu.Unlock()
			timer := time.NewTimer(delay)
			select {
			case <-ctx.Done():
				timer.Stop()
				return
			case <-timer.C:
			}
			if !backgroundConnectionActive() {
				return
			}
			delay = min(delay*2, time.Minute)
			mu.Lock()
			for _, device := range peers {
				if device.ID == peerID && device.IP != "" {
					req.address = net.JoinHostPort(device.IP, strconv.Itoa(int(port)))
					break
				}
			}
			mu.Unlock()
		}
	}()
	return 1
}

//export OrbSSHStatus
func OrbSSHStatus(id, buf *C.char, size C.int) C.int {
	sshMu.Lock()
	state := sshUpdate{State: "idle"}
	if job := sshJobs[C.GoString(id)]; job != nil {
		state = job.state
		if job.desktopState.State != "" {
			desktop := job.desktopState
			state.Desktop = &desktop
		}
	}
	sshMu.Unlock()
	return copyJSON(state, buf, size)
}

//export OrbSSHTrust
func OrbSSHTrust(id, fingerprint *C.char) {
	sshMu.Lock()
	defer sshMu.Unlock()
	value := C.GoString(fingerprint)
	job := sshJobs[C.GoString(id)]
	if job != nil && job.state.State == "verify" && job.state.Fingerprint == value {
		select {
		case job.trust <- value:
		default:
		}
	}
}

//export OrbSSHCancel
func OrbSSHCancel(id *C.char) {
	sshMu.Lock()
	defer sshMu.Unlock()
	peerID := C.GoString(id)
	if job := sshJobs[peerID]; job != nil {
		delete(sshJobs, peerID)
		job.cancel()
	}
}

//export OrbDesktopAction
func OrbDesktopAction(id, action *C.char) C.int {
	sshMu.Lock()
	defer sshMu.Unlock()
	job := sshJobs[C.GoString(id)]
	if job == nil || job.state.State != "connected" {
		return 0
	}
	switch job.desktopState.State {
	case "checking", "installing", "updating":
		return 0
	}
	var state string
	switch C.GoString(action) {
	case "check":
		state = "checking"
	case "install":
		state = "installing"
	case "update":
		state = "updating"
	default:
		return 0
	}
	select {
	case job.desktop <- C.GoString(action):
		job.desktopState.State = state
		job.desktopState.Message = ""
		return 1
	default:
		return 0
	}
}
