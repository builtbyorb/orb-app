package main

import (
	"context"
	"crypto/ed25519"
	"crypto/rand"
	"encoding/pem"
	"fmt"
	"io"
	"net"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"golang.org/x/crypto/ssh"
)

func TestSSHSetupAndHostVerification(t *testing.T) {
	home := t.TempDir()
	dir := filepath.Join(home, ".ssh")
	if err := os.Mkdir(dir, 0700); err != nil {
		t.Fatal(err)
	}
	authFile := filepath.Join(dir, "authorized_keys")
	other := testSigner(t)
	initial := "# preserved\n" + string(ssh.MarshalAuthorizedKey(other.PublicKey()))
	if err := os.WriteFile(authFile, []byte(initial), 0600); err != nil {
		t.Fatal(err)
	}

	_, identity, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	key, err := ssh.MarshalPrivateKey(identity, "orb-fixture")
	if err != nil {
		t.Fatal(err)
	}
	identityPath := filepath.Join(t.TempDir(), "id_ed25519")
	if err := os.WriteFile(identityPath, pem.EncodeToMemory(key), 0600); err != nil {
		t.Fatal(err)
	}
	hostKey := testSigner(t)
	var passwords atomic.Int32
	config := &ssh.ServerConfig{
		PasswordCallback: func(_ ssh.ConnMetadata, password []byte) (*ssh.Permissions, error) {
			passwords.Add(1)
			if string(password) != "test-only-password" {
				return nil, io.ErrUnexpectedEOF
			}
			return nil, nil
		},
		PublicKeyCallback: func(_ ssh.ConnMetadata, key ssh.PublicKey) (*ssh.Permissions, error) {
			data, err := os.ReadFile(authFile)
			if err == nil && strings.Contains(string(data), strings.TrimSpace(string(ssh.MarshalAuthorizedKey(key)))) {
				return nil, nil
			}
			return nil, io.ErrUnexpectedEOF
		},
	}
	config.AddHostKey(hostKey)
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	defer listener.Close()
	go func() {
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			go serveFixture(conn, config, home)
		}
	}()

	ctx, cancel := context.WithTimeout(context.Background(), 12*time.Second)
	defer cancel()
	dial := (&net.Dialer{}).DialContext
	fingerprint := ssh.FingerprintSHA256(hostKey.PublicKey())
	desktopActions := make(chan string)
	desktopReports := make(chan desktopUpdate, 3)
	start := func(install bool, pinned string) (<-chan sshUpdate, chan string, context.CancelFunc) {
		job, stop := context.WithCancel(ctx)
		reports := make(chan sshUpdate, 12)
		trust := make(chan string, 1)
		var password []byte
		if install {
			password = []byte("test-only-password")
		}
		go runSSH(job, dial, sshRequest{
			address: listener.Addr().String(), user: "fixture",
			identity: identityPath, pinned: pinned, password: password, install: install,
			desktop: desktopActions, reportDesktop: func(update desktopUpdate) { desktopReports <- update },
		}, trust, func(update sshUpdate) { reports <- update })
		return reports, trust, stop
	}
	waitFor := func(reports <-chan sshUpdate, state string) sshUpdate {
		t.Helper()
		for {
			select {
			case result := <-reports:
				if result.State == state {
					return result
				}
				if result.State == "error" {
					t.Fatalf("wanted %s: %s", state, result.Message)
				}
			case <-ctx.Done():
				t.Fatalf("timed out waiting for %s", state)
			}
		}
	}

	reports, trust, stop := start(true, "")
	if got := waitFor(reports, "verify").Fingerprint; got != fingerprint || passwords.Load() != 0 {
		t.Fatal("password was requested before the expected fingerprint was approved")
	}
	trust <- fingerprint
	waitFor(reports, "installed")
	stop()

	reports, _, stop = start(true, fingerprint)
	waitFor(reports, "installed")
	stop()
	data, err := os.ReadFile(authFile)
	if err != nil || !strings.HasPrefix(string(data), initial) || strings.Count(string(data), "orb-android") != 1 {
		t.Fatal("authorized_keys did not preserve the existing entry and one Orb key")
	}

	first, _, stopFirst := start(false, fingerprint)
	defer stopFirst()
	waitFor(first, "connected")
	checkVitals := func(reports <-chan sshUpdate) {
		t.Helper()
		select {
		case sample := <-reports:
			if sample.Vitals == nil || sample.Vitals.RAM == nil ||
				sample.Vitals.RAM.Total != 16*1024*1024*1024 || sample.Vitals.GPU == nil ||
				*sample.Vitals.GPU != 18 || sample.Vitals.Uptime == nil || sample.Vitals.Disk == nil {
				t.Fatalf("expected a vitals snapshot from the authenticated SSH connection, got %+v", sample)
			}
		case <-ctx.Done():
			t.Fatal("timed out waiting for SSH vitals")
		}
	}
	checkDesktop := func(action, version string) {
		t.Helper()
		select {
		case desktopActions <- action:
		case <-ctx.Done():
			t.Fatal("timed out requesting Orb Desktop operation")
		}
		select {
		case result := <-desktopReports:
			if result.Version != version || (version != "" && !result.Ready) {
				t.Fatalf("unexpected Orb Desktop %s result: %+v", action, result)
			}
		case <-ctx.Done():
			t.Fatal("timed out waiting for Orb Desktop operation")
		}
	}
	checkVitals(first)
	checkDesktop("check", "")
	checkDesktop("install", "0.1.0")
	checkDesktop("update", "0.1.1")
	second, _, stopSecond := start(false, fingerprint)
	defer stopSecond()
	waitFor(second, "connected")
	checkVitals(second)
	stopSecond()
	checkVitals(first)
	stopFirst()

	attempts := passwords.Load()
	reports, _, stop = start(true, "SHA256:wrong")
	if result := waitFor(reports, "error"); !strings.Contains(result.Message, "host key changed") || result.Retryable || passwords.Load() != attempts {
		t.Fatal("host key mismatch did not block password authentication")
	}
	stop()
}

func testSigner(t *testing.T) ssh.Signer {
	t.Helper()
	_, key, err := ed25519.GenerateKey(rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	signer, err := ssh.NewSignerFromKey(key)
	if err != nil {
		t.Fatal(err)
	}
	return signer
}

func serveFixture(conn net.Conn, config *ssh.ServerConfig, home string) {
	defer conn.Close()
	_, channels, requests, err := ssh.NewServerConn(conn, config)
	if err != nil {
		return
	}
	go ssh.DiscardRequests(requests)
	for channel := range channels {
		if channel.ChannelType() != "session" {
			_ = channel.Reject(ssh.UnknownChannelType, "session only")
			continue
		}
		stream, requests, err := channel.Accept()
		if err != nil {
			continue
		}
		for req := range requests {
			if req.Type != "exec" {
				_ = req.Reply(false, nil)
				continue
			}
			var payload struct{ Command string }
			if ssh.Unmarshal(req.Payload, &payload) != nil ||
				(payload.Command != installKey && payload.Command != readVitals &&
					payload.Command != desktopStatusCommand && payload.Command != desktopInstallCommand &&
					payload.Command != desktopUpdateCommand) {
				_ = req.Reply(false, nil)
				continue
			}
			_ = req.Reply(true, nil)
			if payload.Command == desktopStatusCommand || payload.Command == desktopInstallCommand || payload.Command == desktopUpdateCommand {
				file := filepath.Join(home, "desktop-version")
				var code uint32
				switch payload.Command {
				case desktopStatusCommand:
					version, err := os.ReadFile(file)
					if err == nil {
						_, _ = fmt.Fprintf(stream, `{"version":%q,"ready":true}`, version)
					} else {
						_, _ = io.WriteString(stream, `{"state":"missing"}`)
					}
				case desktopInstallCommand:
					input, err := io.ReadAll(stream)
					if err != nil || string(input) != desktopInstaller || os.WriteFile(file, []byte("0.1.0"), 0600) != nil {
						code = 1
					}
				case desktopUpdateCommand:
					if os.WriteFile(file, []byte("0.1.1"), 0600) != nil {
						code = 1
					}
				}
				_, _ = stream.SendRequest("exit-status", false, ssh.Marshal(struct{ Code uint32 }{code}))
				_ = stream.Close()
				break
			}
			if payload.Command == readVitals {
				_, _ = io.WriteString(stream, "cpu 160 80\nram 6291456 16777216\ndisk 1000 8192\nuptime 15942\ngpu 18 54\nnet eth0 2048 4096\n")
				_, _ = stream.SendRequest("exit-status", false, ssh.Marshal(struct{ Code uint32 }{0}))
				_ = stream.Close()
				break
			}
			cmd := exec.Command("sh", "-c", installKey)
			cmd.Env = append(os.Environ(), "HOME="+home)
			cmd.Stdin = stream
			var code uint32
			if cmd.Run() != nil {
				code = 1
			}
			_, _ = stream.SendRequest("exit-status", false, ssh.Marshal(struct{ Code uint32 }{code}))
			_ = stream.Close()
			break
		}
	}
}

func TestVitalsCounterDeltas(t *testing.T) {
	now := time.Now()
	baseline, counters := parseVitals("cpu 100 60\nnet eth0 100 100\n", now, vitalsCounters{})
	if baseline.CPU != nil || baseline.Network != nil || baseline.GPU != nil {
		t.Fatal("first sample reported rates or an absent GPU")
	}
	next, counters := parseVitals("cpu 120 75\nnet eth0 600 350\n", now.Add(5*time.Second), counters)
	if next.CPU == nil || *next.CPU != 25 || next.Network == nil ||
		next.Network.Receive != 100 || next.Network.Send != 50 {
		t.Fatalf("unexpected rates: %+v", next)
	}
	reset, _ := parseVitals("cpu 12 10\nnet eth1 1000 1000\n", now.Add(10*time.Second), counters)
	if reset.CPU != nil || reset.Network != nil {
		t.Fatal("a counter reset or interface change produced a rate")
	}
}
