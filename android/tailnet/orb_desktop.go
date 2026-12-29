package main

import (
	_ "embed"
	"encoding/json"
	"strings"

	"golang.org/x/crypto/ssh"
)

//go:embed orb_desktop_install.py
var desktopInstaller string

type desktopUpdate struct {
	State   string `json:"state"`
	Version string `json:"version,omitempty"`
	Message string `json:"message,omitempty"`
	Ready   bool   `json:"ready"`
}

const desktopPath = `"$HOME/.local/bin/orb-desktop"`
const desktopStatusCommand = `if [ -x ` + desktopPath + ` ]; then exec ` + desktopPath + ` --status; else printf '%s\n' '{"state":"missing"}'; fi`
const desktopInstallCommand = `command -v python3 >/dev/null || { echo 'Python 3 is required for the initial install.' >&2; exit 1; }; exec python3 -`
const desktopUpdateCommand = `exec ` + desktopPath + ` --update`

func desktopStatus(client *ssh.Client) desktopUpdate {
	var output vitalsOutput
	err := desktopCommand(client, desktopStatusCommand, "", &output)
	if err != nil {
		return desktopFailure("", output.String(), "Couldn’t check Orb Desktop on this host.")
	}
	var state desktopUpdate
	if json.Unmarshal([]byte(output.String()), &state) != nil {
		return desktopFailure("", "", "The Orb Desktop status response was invalid.")
	}
	if state.Version != "" {
		state.State = "installed"
		return state
	}
	if state.State == "missing" {
		return state
	}
	return desktopFailure("", "", "The Orb Desktop status response was incomplete.")
}

func runDesktopOperation(client *ssh.Client, action string) desktopUpdate {
	status := desktopStatus(client)
	if action == "check" {
		return status
	}
	var command, input string
	switch {
	case action == "install" && status.State == "missing":
		command, input = desktopInstallCommand, desktopInstaller
	case action == "update" && status.State == "installed":
		command = desktopUpdateCommand
	default:
		return status
	}
	var output vitalsOutput
	if desktopCommand(client, command, input, &output) != nil {
		updated := desktopStatus(client)
		return desktopFailure(updated.Version, output.String(), "The Orb Desktop operation failed.")
	}
	updated := desktopStatus(client)
	if updated.State == "installed" {
		updated.Message = strings.TrimSpace(output.String())
	}
	return updated
}

func desktopCommand(client *ssh.Client, command, input string, output *vitalsOutput) error {
	session, err := client.NewSession()
	if err != nil {
		return err
	}
	defer session.Close()
	session.Stdin = strings.NewReader(input)
	// Keep stderr out of successful JSON status responses.
	session.Stdout = output
	var stderr vitalsOutput
	session.Stderr = &stderr
	err = session.Run(command)
	if err != nil && stderr.Len() > 0 {
		if output.Len() > 0 {
			_, _ = output.Write([]byte("\n"))
		}
		_, _ = output.Write([]byte(stderr.String()))
	}
	return err
}

func desktopFailure(version, detail, fallback string) desktopUpdate {
	detail = strings.TrimSpace(detail)
	if detail == "" {
		detail = fallback
	}
	return desktopUpdate{State: "error", Version: version, Message: detail}
}
