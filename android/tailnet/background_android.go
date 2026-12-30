package main

/*
#include <stdlib.h>
*/
import "C"

import (
	"context"
	"encoding/json"
	"strings"
	"sync"
	"time"
)

type watchedTurn struct {
	ID    string `json:"id"`
	PID   string `json:"pid"`
	Steer bool   `json:"steer"`
	added time.Time
}

var turnWatch = struct {
	sync.Mutex
	enabled bool
	hosts   map[string]map[string]watchedTurn
}{hosts: make(map[string]map[string]watchedTurn)}

//export OrbAppActivity
func OrbAppActivity(background C.int) {
	appInBackground.Store(background != 0)
	mu.Lock()
	if current != nil {
		signal(current.wake)
	}
	mu.Unlock()
}

//export OrbEnableTurnWatch
func OrbEnableTurnWatch(enabled C.int) {
	turnWatch.Lock()
	defer turnWatch.Unlock()
	turnWatch.enabled = enabled != 0
	if !turnWatch.enabled {
		clear(turnWatch.hosts)
	}
}

func backgroundConnectionActive() bool {
	if !appInBackground.Load() {
		return false
	}
	turnWatch.Lock()
	defer turnWatch.Unlock()
	return turnWatch.enabled
}

func watchSubmittedTurn(host, pid, message string) {
	turnWatch.Lock()
	defer turnWatch.Unlock()
	if !turnWatch.enabled {
		return
	}
	var command struct {
		Op    string
		Steer bool
		Job   struct {
			Item struct{ ID string }
		}
	}
	if json.Unmarshal([]byte(message), &command) != nil || command.Op != "submit" || command.Job.Item.ID == "" {
		return
	}
	if turnWatch.hosts[host] == nil {
		turnWatch.hosts[host] = make(map[string]watchedTurn)
	}
	id := command.Job.Item.ID
	turnWatch.hosts[host][id] = watchedTurn{ID: id, PID: pid, Steer: command.Steer, added: time.Now()}
}

func finishedOnHost(host string, turns []watchedTurn) (done, unknown []string) {
	job, client := liveJob(host)
	if client == nil {
		return nil, nil
	}
	ctx, cancel := context.WithTimeout(job.ctx, 7*time.Second)
	defer cancel()

	session, err := client.NewSession()
	if err != nil {
		return nil, nil
	}
	defer session.Close()
	defer context.AfterFunc(ctx, func() { session.Close() })()
	request, err := json.Marshal(struct {
		Mode  string        `json:"mode"`
		Turns []watchedTurn `json:"turns"`
	}{Mode: "completed_turns", Turns: turns})
	if err != nil {
		return nil, nil
	}
	session.Stdin = strings.NewReader(string(request) + "\n")
	output, err := session.Output("exec python3 -u -c '" + strings.ReplaceAll(projectBridge, "'", "'\\''") + "'")
	var result struct{ Done, Unknown []string }
	if err != nil || json.Unmarshal(output, &result) != nil {
		return nil, nil
	}
	return result.Done, result.Unknown
}

//export OrbCheckFinishedTurns
func OrbCheckFinishedTurns() C.int {
	turnWatch.Lock()
	batches := make(map[string][]watchedTurn, len(turnWatch.hosts))
	for host, turns := range turnWatch.hosts {
		for _, turn := range turns {
			if len(batches[host]) == 128 {
				break
			}
			batches[host] = append(batches[host], turn)
		}
	}
	turnWatch.Unlock()

	finished := 0
	for host, turns := range batches {
		done, unknown := finishedOnHost(host, turns)
		turnWatch.Lock()
		pending := turnWatch.hosts[host]
		for _, id := range done {
			if _, exists := pending[id]; exists {
				delete(pending, id)
				finished++
			}
		}
		for _, id := range unknown {
			if turn, exists := pending[id]; exists && time.Since(turn.added) > 2*time.Minute {
				delete(pending, id)
			}
		}
		if len(pending) == 0 {
			delete(turnWatch.hosts, host)
		}
		turnWatch.Unlock()
	}
	return C.int(finished)
}
