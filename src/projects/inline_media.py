"""Headless GStreamer transport for Orb's in-chat media controls."""
import json
from pathlib import Path
import sys
from threading import Thread

import gi

gi.require_version("Gst", "1.0")
gi.require_version("GstVideo", "1.0")
from gi.repository import GLib, Gst, GstVideo

Gst.init(None)
player = Gst.ElementFactory.make("playbin")
if player is None:
    raise RuntimeError("GStreamer playback is unavailable.")
player.set_property("uri", Path(sys.argv[1]).resolve().as_uri())
video = len(sys.argv) > 2 and sys.argv[2] == "video"
# Enable only the selected streams and software volume.
player.set_property("flags", (1 if video else 0) | 2 | 16)
if video:
    sink_bin = Gst.parse_bin_from_description(
        "videoscale ! videoconvert ! "
        "video/x-raw,format=RGBA,pixel-aspect-ratio=1/1,width=[1,960],height=[1,540] ! "
        "appsink name=frames max-buffers=1 drop=true sync=true",
        True,
    )
    frames = sink_bin.get_by_name("frames")
    player.set_property("video-sink", sink_bin)
loop = GLib.MainLoop()
playing = True
ended = False
last_status = None


def report(**state):
    print(json.dumps(state), flush=True)


def emit_frame():
    sample = frames.emit("try-pull-sample" if playing else "try-pull-preroll", 0)
    if sample is None:
        return GLib.SOURCE_CONTINUE
    info = GstVideo.VideoInfo.new_from_caps(sample.get_caps())
    buffer = sample.get_buffer()
    success, mapped = buffer.map(Gst.MapFlags.READ)
    if success:
        try:
            width, height = info.width, info.height
            row_len = width * 4
            start, stride = info.offset[0], info.stride[0]
            data = mapped.data
            if stride == row_len:
                payload = data[start:start + row_len * height]
            else:
                payload = b"".join(data[start + stride * y:start + stride * y + row_len]
                                   for y in range(height))
            if len(payload) != row_len * height:
                return GLib.SOURCE_CONTINUE
            report(frame=[width, height])
            sys.stdout.buffer.write(payload)
            sys.stdout.buffer.flush()
        finally:
            buffer.unmap(mapped)
    return GLib.SOURCE_CONTINUE


def milliseconds(query):
    ok, value = query(Gst.Format.TIME)
    return max(0, value // Gst.MSECOND) if ok else 0


def state():
    global last_status
    status = dict(playing=playing, ended=ended,
                  position=milliseconds(player.query_position),
                  duration=milliseconds(player.query_duration))
    if status != last_status:
        report(**status)
        last_status = status
    return GLib.SOURCE_CONTINUE


def command(message):
    global playing, ended
    action = message.get("action")
    if action == "toggle":
        if ended:
            player.seek_simple(Gst.Format.TIME, Gst.SeekFlags.FLUSH | Gst.SeekFlags.KEY_UNIT, 0)
            ended = False
        playing = not playing
        player.set_state(Gst.State.PLAYING if playing else Gst.State.PAUSED)
    elif action == "seek":
        timestamp = max(0, int(message["position"])) * Gst.MSECOND
        if player.seek_simple(Gst.Format.TIME, Gst.SeekFlags.FLUSH | Gst.SeekFlags.ACCURATE, timestamp):
            ended = False
    state()
    return GLib.SOURCE_REMOVE


def read_commands():
    for line in sys.stdin:
        GLib.idle_add(command, json.loads(line))
    GLib.idle_add(loop.quit)


def bus_message(_bus, message):
    global playing, ended
    if message.type == Gst.MessageType.ERROR:
        error, _ = message.parse_error()
        report(error=error.message)
        loop.quit()
    elif message.type == Gst.MessageType.EOS:
        playing, ended = False, True
        player.set_state(Gst.State.PAUSED)
        state()


bus = player.get_bus()
bus.add_signal_watch()
bus.connect("message", bus_message)
Thread(target=read_commands, daemon=True).start()
GLib.timeout_add(200, state)
if video:
    GLib.timeout_add(33, emit_frame)
try:
    if player.set_state(Gst.State.PLAYING) == Gst.StateChangeReturn.FAILURE:
        report(error="Couldn’t start playback.")
    else:
        loop.run()
finally:
    player.set_state(Gst.State.NULL)
