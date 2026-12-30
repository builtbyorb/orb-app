//go:build linux && !android

package main

import (
	"time"

	"tailscale.com/net/netmon"
)

const nodeHostname = "orb-linux"

func prepareNetwork()                   {}
func setNetworkMonitor(*netmon.Monitor) {}
func networkOnline() bool               { return true }
func pollInterval() time.Duration       { return 2 * time.Second }

func backgroundConnectionActive() bool { return true }

// Desktop sessions continue on the server. Android alone estimates background notifications.
func watchSubmittedTurn(_, _, _ string) {}
