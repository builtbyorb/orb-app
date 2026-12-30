//go:build android || linux

package main

import "C"

import (
	"context"
	"os"
	"sync"
	"time"

	"tailscale.com/tsnet"
)

func main() {}

type connection struct {
	ctx    context.Context
	node   *tsnet.Server
	cancel context.CancelFunc
	wake   chan struct{}
	login  chan struct{}
}

var (
	mu       sync.Mutex
	current  *connection
	snapshot = status{State: "disconnected"}
)

func signal(ch chan struct{}) {
	select {
	case ch <- struct{}{}:
	default:
	}
}

//export OrbStart
func OrbStart(dir *C.char) C.int {
	root := C.GoString(dir)
	if root == "" {
		return 0
	}
	mu.Lock()
	defer mu.Unlock()
	if snapshot.State == "stopping" {
		return 0
	}
	if current != nil {
		return 1
	}
	ctx, cancel := context.WithCancel(context.Background())
	run := &connection{ctx: ctx, cancel: cancel, wake: make(chan struct{}, 1), login: make(chan struct{}, 1)}
	current = run
	snapshot = status{State: "connecting"}
	go run.connect(ctx, root)
	return 1
}

//export OrbStop
func OrbStop() {
	mu.Lock()
	defer mu.Unlock()
	if current != nil {
		snapshot = status{State: "stopping"}
		current.cancel()
	}
}

//export OrbRequestLogin
func OrbRequestLogin() {
	mu.Lock()
	defer mu.Unlock()
	if current != nil {
		signal(current.login)
	}
}

//export OrbStatus
func OrbStatus(buf *C.char, size C.int) C.int {
	mu.Lock()
	info := snapshot
	mu.Unlock()
	return copyJSON(info, buf, size)
}

func (run *connection) connect(ctx context.Context, root string) {
	defer func() {
		mu.Lock()
		defer mu.Unlock()
		setNetworkMonitor(nil)
		current = nil
		peers = nil
		snapshot = status{State: "error"}
		if ctx.Err() != nil {
			snapshot = status{State: "disconnected"}
		}
	}()

	if os.MkdirAll(root, 0700) != nil {
		return
	}
	prepareNetwork()
	node := &tsnet.Server{
		Dir: root, Hostname: nodeHostname, Ephemeral: false,
		UserLogf: func(string, ...any) {}, Logf: func(string, ...any) {},
	}
	client, err := node.LocalClient()
	if err != nil {
		return
	}
	defer node.Close()
	mu.Lock()
	setNetworkMonitor(node.Sys().NetMon.Get())
	run.node = node
	mu.Unlock()

	timer := time.NewTimer(2 * time.Second)
	defer timer.Stop()
	for ctx.Err() == nil {
		check, cancel := context.WithTimeout(ctx, 4*time.Second)
		info, err := client.Status(check)
		cancel()
		mu.Lock()
		if ctx.Err() == nil {
			snapshot = describe(info, err, networkOnline())
			peers = nil
			if snapshot.State == "connected" {
				peers = visiblePeers(info)
			}
		}
		mu.Unlock()
		select {
		case <-ctx.Done():
		case <-run.wake:
		case <-timer.C:
		case <-run.login:
			login, cancel := context.WithTimeout(ctx, 5*time.Second)
			_ = client.StartLoginInteractive(login)
			cancel()
		}
		timer.Reset(pollInterval())
	}
}

// Called with mu held.
func sshNetwork() (context.Context, sshDial) {
	if current == nil || current.node == nil || current.ctx.Err() != nil {
		return nil, nil
	}
	return current.ctx, current.node.Dial
}
