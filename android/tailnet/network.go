package main

import (
	"strings"
	"tailscale.com/ipn/ipnstate"
)

type status struct {
	State string `json:"state"`
	IP    string `json:"ip,omitempty"`
	Login string `json:"login,omitempty"`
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
