package main

import "C"

import (
	"context"
	"encoding/json"
	"net"
	"os"
	"strings"
	"sync"
	"time"
	"unsafe"

	"tailscale.com/ipn/ipnstate"
	"tailscale.com/net/netmon"
	"tailscale.com/tsnet"
)

func main() {}

type status struct {
	State string `json:"state"`
	IP    string `json:"ip,omitempty"`
	Login string `json:"login,omitempty"`
}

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
	monitor  *netmon.Monitor
	links    []netmon.Interface
	snapshot = status{State: "disconnected"}
	register sync.Once
)

//export OrbLink
func OrbLink(info *C.char) {
	fields := strings.Fields(C.GoString(info))
	var interfaces []netmon.Interface
	name := ""
	if len(fields) > 1 {
		name = fields[0]
		link := netmon.Interface{Interface: &net.Interface{
			Name: name, Index: 1, Flags: net.FlagUp | net.FlagRunning, MTU: 1280,
		}}
		for _, value := range fields[1:] {
			if ip, subnet, err := net.ParseCIDR(value); err == nil {
				subnet.IP = ip
				link.AltAddrs = append(link.AltAddrs, subnet)
			}
		}
		if len(link.AltAddrs) > 0 {
			interfaces = append(interfaces, link)
		}
	}
	netmon.UpdateLastKnownDefaultRouteInterface(name)
	mu.Lock()
	links = interfaces
	m := monitor
	if current != nil {
		signal(current.wake)
	}
	mu.Unlock()
	if m != nil {
		m.InjectEvent()
	}
}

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
	data, err := json.Marshal(info)
	if err != nil || len(data) > int(size) || size <= 0 {
		return 0
	}
	return C.int(copy(unsafe.Slice((*byte)(unsafe.Pointer(buf)), int(size)), data))
}

func (run *connection) connect(ctx context.Context, root string) {
	defer func() {
		mu.Lock()
		defer mu.Unlock()
		monitor = nil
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
	register.Do(func() {
		// Android restricts netlink. Use the app's default network, which may be Proton.
		netmon.RegisterInterfaceGetter(func() ([]netmon.Interface, error) {
			mu.Lock()
			defer mu.Unlock()
			return links, nil
		})
	})
	node := &tsnet.Server{
		Dir: root, Hostname: "orb-android", Ephemeral: false,
		UserLogf: func(string, ...any) {}, Logf: func(string, ...any) {},
	}
	client, err := node.LocalClient()
	if err != nil {
		return
	}
	defer node.Close()
	mu.Lock()
	monitor = node.Sys().NetMon.Get()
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
			snapshot = describe(info, err, len(links) > 0)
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
		if appInBackground.Load() {
			timer.Reset(12 * time.Second)
		} else {
			timer.Reset(2 * time.Second)
		}
	}
}

func describe(info *ipnstate.Status, err error, online bool) status {
	if !online {
		return status{State: "offline"}
	}
	if err != nil || info == nil {
		return status{State: "reconnecting"}
	}
	switch info.BackendState {
	case "Running":
		if len(info.TailscaleIPs) != 0 {
			return status{State: "connected", IP: info.TailscaleIPs[0].String()}
		}
	case "NeedsMachineAuth":
		return status{State: "approval"}
	case "NeedsLogin", "Stopped":
		s := status{State: "login"}
		if strings.HasPrefix(info.AuthURL, "https://login.tailscale.com/") {
			s.Login = info.AuthURL
		}
		return s
	}
	if strings.HasPrefix(info.AuthURL, "https://login.tailscale.com/") {
		return status{State: "login", Login: info.AuthURL}
	}
	return status{State: "connecting"}
}
