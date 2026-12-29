package main

import (
	"fmt"
	"math"
	"strconv"
	"strings"
	"time"
)

// All values come from the authenticated host. A missing probe leaves its metric unavailable.
const readVitals = `LC_ALL=C; export LC_ALL
if [ -r /proc/stat ]; then
    awk '/^cpu / { total=0; for(i=2;i<=9;i++) total+=$i; printf "cpu %.0f %.0f\n",total,$5+$6; exit }' /proc/stat
fi
if [ -r /proc/meminfo ]; then
    awk '/^MemTotal:/ { total=$2 } /^MemAvailable:/ { avail=$2; seen=1 }
         END { if (seen && total>0) print "ram",total-avail,total }' /proc/meminfo
fi
df -Pk / 2>/dev/null | awk 'NR>1 {print "disk",$(NF-3),$(NF-4); exit}'
if [ -r /proc/uptime ]; then awk '{print "uptime",$1}' /proc/uptime; fi
if [ -r /proc/net/route ] && [ -r /proc/net/dev ]; then
    awk 'NR==FNR { if ($2=="00000000" && $8=="00000000" && (!iface || $7<metric)) {iface=$1; metric=$7}; next }
         { name=$1; sub(/:$/,"",name); if (iface && name==iface) print "net",iface,$2,$10 }' /proc/net/route /proc/net/dev
fi
gpu=
if command -v timeout >/dev/null && command -v nvidia-smi >/dev/null; then
    gpu=$(timeout -k 1 2 nvidia-smi --query-gpu=utilization.gpu,temperature.gpu --format=csv,noheader,nounits 2>/dev/null |
          awk -F, '$1 ~ /^[[:space:]]*[0-9]+[[:space:]]*$/ {print "gpu",$1+0,$2; exit}')
fi
if [ -n "$gpu" ]; then
    printf '%s\n' "$gpu"
else
    for path in /sys/class/drm/card*/device/gpu_busy_percent; do
        if [ -r "$path" ] && IFS= read -r busy < "$path"; then
            printf 'gpu %s\n' "$busy"
            break
        fi
    done
fi
true`

type capacity struct {
	Used  float64 `json:"used"`
	Total float64 `json:"total"`
}

type networkRates struct {
	Receive float64 `json:"receive"`
	Send    float64 `json:"send"`
}

type vitals struct {
	CPUAvailable     bool          `json:"cpu_available"`
	NetworkAvailable bool          `json:"network_available"`
	Sampled          int64         `json:"sampled"`
	CPU              *float64      `json:"cpu,omitempty"`
	RAM              *capacity     `json:"ram,omitempty"`
	GPU              *float64      `json:"gpu,omitempty"`
	GPUTemp          *float64      `json:"gpu_temp,omitempty"`
	Disk             *capacity     `json:"disk,omitempty"`
	Network          *networkRates `json:"network,omitempty"`
	Uptime           *float64      `json:"uptime,omitempty"`
}

type vitalsCounters struct {
	time              time.Time
	cpuTotal, cpuIdle float64
	hasCPU            bool
	iface             string
	receive, send     float64
}

func parseVitals(data string, now time.Time, prev vitalsCounters) (vitals, vitalsCounters) {
	out := vitals{Sampled: now.UnixMilli()}
	current := vitalsCounters{time: now}
	seconds := now.Sub(prev.time).Seconds()
	number := func(fields []string, i int) (float64, bool) {
		if i >= len(fields) {
			return 0, false
		}
		v, err := strconv.ParseFloat(fields[i], 64)
		return v, err == nil && v >= 0 && v < math.MaxUint64
	}
	for _, line := range strings.Split(data, "\n") {
		fields := strings.Fields(line)
		if len(fields) < 2 {
			continue
		}
		first, firstOK := number(fields, 1)
		second, secondOK := number(fields, 2)
		switch fields[0] {
		case "cpu":
			if firstOK && secondOK && first >= second {
				current.cpuTotal, current.cpuIdle, current.hasCPU = first, second, true
				diff, idle := first-prev.cpuTotal, second-prev.cpuIdle
				if prev.hasCPU && diff > 0 && idle >= 0 && idle <= diff {
					busy := 100 * (diff - idle) / diff
					out.CPU = &busy
				}
			}
		case "ram", "disk":
			if firstOK && secondOK && first <= second && second > 0 {
				size := &capacity{Used: first * 1024, Total: second * 1024}
				if fields[0] == "ram" {
					out.RAM = size
				} else {
					out.Disk = size
				}
			}
		case "gpu":
			if firstOK && first <= 100 {
				out.GPU = &first
				if secondOK {
					out.GPUTemp = &second
				}
			}
		case "uptime":
			if firstOK {
				out.Uptime = &first
			}
		case "net":
			send, sendOK := number(fields, 3)
			if secondOK && sendOK {
				current.iface, current.receive, current.send = fields[1], second, send
				if current.iface == prev.iface && seconds > 0 && second >= prev.receive && send >= prev.send {
					out.Network = &networkRates{(second - prev.receive) / seconds, (send - prev.send) / seconds}
				}
			}
		}
	}
	out.CPUAvailable = current.hasCPU
	out.NetworkAvailable = current.iface != ""
	return out, current
}

// Cap remote output even when a host runs a forced command instead of the probe.
type vitalsOutput struct {
	strings.Builder
}

func (out *vitalsOutput) Write(data []byte) (int, error) {
	if out.Len()+len(data) > 4096 {
		return 0, fmt.Errorf("vitals output exceeds 4096 bytes")
	}
	return out.Builder.Write(data)
}
