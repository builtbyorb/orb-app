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
	"unsafe"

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
	cancel context.CancelFunc
	trust  chan string
}

var (
	sshMu     sync.Mutex
	activeSSH *sshJob
	sshState  = sshUpdate{State: "idle"}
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
	if activeSSH != nil {
		return 0
	}
	ctx, cancel := context.WithCancel(parent)
	job := &sshJob{cancel: cancel, trust: make(chan string, 1)}
	activeSSH = job
	sshState = sshUpdate{State: "working", Message: "Connecting through Tailscale…"}
	req := sshRequest{
		address: net.JoinHostPort(ip, strconv.Itoa(int(port))), user: username,
		identity: C.GoString(identity), pinned: C.GoString(pinned),
		password: C.GoBytes(unsafe.Pointer(password), length), install: install != 0,
	}
	go func() {
		defer cancel()
		defer func() {
			sshMu.Lock()
			defer sshMu.Unlock()
			activeSSH = nil
			if ctx.Err() != nil {
				sshState = sshUpdate{State: "idle"}
			}
		}()
		runSSH(ctx, dial, req, job.trust, func(result sshUpdate) {
			sshMu.Lock()
			defer sshMu.Unlock()
			if ctx.Err() == nil {
				sshState = result
			}
		})
	}()
	return 1
}

//export OrbSSHStatus
func OrbSSHStatus(buf *C.char, size C.int) C.int {
	sshMu.Lock()
	state := sshState
	sshMu.Unlock()
	return copyJSON(state, buf, size)
}

//export OrbSSHTrust
func OrbSSHTrust(fingerprint *C.char) {
	sshMu.Lock()
	defer sshMu.Unlock()
	value := C.GoString(fingerprint)
	if activeSSH != nil && sshState.State == "verify" && sshState.Fingerprint == value {
		select {
		case activeSSH.trust <- value:
		default:
		}
	}
}

//export OrbSSHCancel
func OrbSSHCancel() {
	sshMu.Lock()
	defer sshMu.Unlock()
	if activeSSH != nil {
		activeSSH.cancel()
	}
	sshState = sshUpdate{State: "idle"}
}
