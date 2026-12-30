package main

import (
	"context"
	"errors"
	"io"
	"net"
	"os"
	"strings"
	"sync/atomic"
	"time"

	"golang.org/x/crypto/ssh"
)

type sshDial func(context.Context, string, string) (net.Conn, error)

type sshDialError struct{ error }

type sshUpdate struct {
	State             string         `json:"state"`
	Retryable         bool           `json:"retryable,omitempty"`
	Fingerprint       string         `json:"fingerprint,omitempty"`
	Message           string         `json:"message,omitempty"`
	Vitals            *vitals        `json:"vitals,omitempty"`
	VitalsUnavailable bool           `json:"vitals_unavailable,omitempty"`
	Desktop           *desktopUpdate `json:"desktop,omitempty"`
}

var appInBackground atomic.Bool

type sshRequest struct {
	clientReady                     func(*ssh.Client)
	address, user, identity, pinned string
	password                        []byte
	install                         bool
	desktop                         <-chan string
	reportDesktop                   func(desktopUpdate)
}

// Only public-key material is delivered to this command, through stdin.
const installKey = `set -eu
umask 077
mkdir -p "$HOME/.ssh"
file="$HOME/.ssh/authorized_keys"
IFS=' ' read -r kind blob comment
[ "$kind" = ssh-ed25519 ] && [ -n "$blob" ]
if [ -f "$file" ] && awk -v kind="$kind" -v blob="$blob" '
    /^[[:space:]]*#/ { next }
    { for (i=1; i<NF; i++) if ($i==kind && $(i+1)==blob) found=1 }
    END { exit !found }
' "$file"; then exit 0; fi
if [ -s "$file" ] && [ -n "$(tail -c 1 "$file")" ]; then printf '\n' >> "$file"; fi
printf '%s %s orb-android\n' "$kind" "$blob" >> "$file"`

func runSSH(ctx context.Context, dial sshDial, req sshRequest, trust <-chan string, report func(sshUpdate)) {
	defer clear(req.password)
	keyBytes, err := os.ReadFile(req.identity)
	if err != nil {
		report(sshUpdate{State: "error", Message: "Orb’s SSH key is unavailable. Generate it in Settings."})
		return
	}
	signer, err := ssh.ParsePrivateKey(keyBytes)
	clear(keyBytes)
	if err != nil {
		report(sshUpdate{State: "error", Message: "Orb couldn’t read the saved SSH key."})
		return
	}

	fingerprint := req.pinned
	var rejection string
	confirm := func(key ssh.PublicKey) error {
		got := ssh.FingerprintSHA256(key)
		if fingerprint != "" {
			if got == fingerprint {
				return nil
			}
			rejection = "The SSH host key changed. Verify the server before clearing its saved fingerprint."
			return errors.New("host key changed")
		}
		report(sshUpdate{State: "verify", Fingerprint: got})
		wait, cancel := context.WithTimeout(ctx, 2*time.Minute)
		defer cancel()
		select {
		case value := <-trust:
			if value == got {
				fingerprint = got
				report(sshUpdate{State: "working", Message: "Signing in…"})
				return nil
			}
		case <-wait.Done():
		}
		rejection = "The SSH fingerprint was not approved."
		return errors.New("host key not approved")
	}

	auth := ssh.PublicKeys(signer)
	if req.install {
		auth = ssh.PasswordCallback(func() (string, error) {
			return string(req.password), nil
		})
	}

	client, transport, release, err := openSSH(ctx, dial, req.address, req.user, auth, confirm)
	clear(req.password)
	if err != nil {
		message := rejection
		if message == "" && req.install {
			message = "Couldn’t sign in. Check the SSH username, port, and password."
		} else if message == "" {
			message = "Couldn’t connect with Orb’s key. Check the server or run Configure again."
		}
		if ctx.Err() == nil {
			var networkError net.Error
			var dialError sshDialError
			retryable := rejection == "" && (errors.As(err, &dialError) || errors.As(err, &networkError) ||
				errors.Is(err, io.EOF) || errors.Is(err, io.ErrUnexpectedEOF))
			report(sshUpdate{State: "error", Message: message, Retryable: retryable})
		}
		return
	}
	defer release()

	if req.install {
		report(sshUpdate{State: "working", Message: "Installing the public key…"})
		session, err := client.NewSession()
		if err == nil {
			session.Stdin = strings.NewReader(string(ssh.MarshalAuthorizedKey(signer.PublicKey())))
			err = session.Run(installKey)
			_ = session.Close()
		}
		release()
		if err != nil {
			if ctx.Err() == nil {
				report(sshUpdate{State: "error", Message: "Couldn’t add the key to this account’s authorized_keys."})
			}
			return
		}
		report(sshUpdate{State: "working", Message: "Testing key-based sign-in…"})
		_, _, closeTest, err := openSSH(ctx, dial, req.address, req.user, ssh.PublicKeys(signer), confirm)
		if err != nil {
			if ctx.Err() == nil {
				report(sshUpdate{State: "error", Message: "The key was added, but key-based sign-in failed."})
			}
			return
		}
		closeTest()
		report(sshUpdate{State: "installed", Fingerprint: fingerprint})
		return
	}

	if req.clientReady != nil {
		req.clientReady(client)
	}
	report(sshUpdate{State: "connected", Fingerprint: fingerprint})
	sample := time.NewTimer(0)
	defer sample.Stop()
	var counters vitalsCounters
	keepAlive := time.NewTicker(25 * time.Second)
	defer keepAlive.Stop()
	ended := make(chan struct{})
	go func() {
		_ = client.Wait()
		close(ended)
	}()
	for {
		select {
		case <-ctx.Done():
			return
		case <-ended:
			report(sshUpdate{State: "error", Retryable: true, Message: "The SSH connection closed."})
			return
		case action := <-req.desktop:
			_ = transport.SetDeadline(time.Now().Add(3 * time.Minute))
			result := runDesktopOperation(client, action)
			_ = transport.SetDeadline(time.Now().Add(45 * time.Second))
			req.reportDesktop(result)
		case <-sample.C:
			if appInBackground.Load() {
				counters = vitalsCounters{}
				sample.Reset(5 * time.Second)
				continue
			}
			update := sshUpdate{State: "connected", Fingerprint: fingerprint}
			_ = transport.SetDeadline(time.Now().Add(8 * time.Second))
			session, err := client.NewSession()
			var output vitalsOutput
			if err == nil {
				session.Stdout = &output
				err = session.Run(readVitals)
				_ = session.Close()
			}
			_ = transport.SetDeadline(time.Now().Add(45 * time.Second))
			if err == nil {
				var reading vitals
				reading, counters = parseVitals(output.String(), time.Now(), counters)
				update.Vitals = &reading
				update.VitalsUnavailable = !counters.hasCPU && reading.RAM == nil &&
					reading.Disk == nil && reading.GPU == nil && reading.Uptime == nil && counters.iface == ""
			} else {
				update.VitalsUnavailable = true
			}
			report(update)
			sample.Reset(5 * time.Second)
		case <-keepAlive.C:
			// A negative reply is still proof the session is alive.
			_ = transport.SetDeadline(time.Now().Add(15 * time.Second))
			if _, _, err := client.SendRequest("keepalive@openssh.com", true, nil); err != nil {
				report(sshUpdate{State: "error", Retryable: true, Message: "The SSH connection was interrupted."})
				return
			}
			_ = transport.SetDeadline(time.Now().Add(45 * time.Second))
		}
	}
}

func openSSH(
	ctx context.Context, dial sshDial, address, user string, auth ssh.AuthMethod,
	confirm func(ssh.PublicKey) error,
) (*ssh.Client, net.Conn, func(), error) {
	dialCtx, cancel := context.WithTimeout(ctx, 12*time.Second)
	conn, err := dial(dialCtx, "tcp", address)
	cancel()
	if err != nil {
		return nil, nil, nil, sshDialError{err}
	}
	stop := context.AfterFunc(ctx, func() { _ = conn.Close() })
	release := func() { stop(); _ = conn.Close() }
	_ = conn.SetDeadline(time.Now().Add(15 * time.Second))
	conf := &ssh.ClientConfig{
		User: user, Auth: []ssh.AuthMethod{auth},
		HostKeyCallback: func(_ string, _ net.Addr, key ssh.PublicKey) error {
			if err := confirm(key); err != nil {
				return err
			}
			return conn.SetDeadline(time.Now().Add(15 * time.Second))
		},
	}
	connSSH, channels, requests, err := ssh.NewClientConn(conn, address, conf)
	if err != nil {
		release()
		return nil, nil, nil, err
	}
	client := ssh.NewClient(connSSH, channels, requests)
	_ = conn.SetDeadline(time.Now().Add(45 * time.Second))
	return client, conn, release, nil
}
