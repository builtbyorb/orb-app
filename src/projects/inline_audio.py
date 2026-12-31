"""Headless GStreamer transport for Orb's in-chat audio controls."""
import json
from pathlib import Path
import sys
from threading import Thread

import gi

gi.require_version("Gst", "1.0")
from gi.repository import GLib, Gst

Gst.init(None)
player = Gst.ElementFactory.make("playbin")
if player is None:
    raise RuntimeError("GStreamer audio playback is unavailable.")
player.set_property("uri", Path(sys.argv[1]).resolve().as_uri())
# Enable the audio stream and software volume only.
player.set_property("flags", 2 | 16)
loop = GLib.MainLoop()
playing = True
ended = False
last_status = None


def report(**state):
    print(json.dumps(state), flush=True)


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
try:
    if player.set_state(Gst.State.PLAYING) == Gst.StateChangeReturn.FAILURE:
        report(error="Couldn’t start audio playback.")
    else:
        loop.run()
finally:
    player.set_state(Gst.State.NULL)
