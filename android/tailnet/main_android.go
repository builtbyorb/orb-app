package main

import "C"

import (
	"net"
	"strings"
	"sync"
	"time"

	"tailscale.com/net/netmon"
)

const nodeHostname = "orb-android"

var (
	monitor  *netmon.Monitor
	links    []netmon.Interface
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

func prepareNetwork() {
	register.Do(func() {
		// Android restricts netlink. Use the app's default network.
		netmon.RegisterInterfaceGetter(func() ([]netmon.Interface, error) {
			mu.Lock()
			defer mu.Unlock()
			return links, nil
		})
	})
}

func setNetworkMonitor(m *netmon.Monitor) { monitor = m }

func networkOnline() bool { return len(links) > 0 }

func pollInterval() time.Duration {
	if appInBackground.Load() {
		return 12 * time.Second
	}
	return 2 * time.Second
}
