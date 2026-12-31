"""Orb's Linux media and PDF preview window."""
import html
from pathlib import Path
import subprocess
import sys
from threading import Thread

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import GLib, GdkPixbuf, Gtk


def pdf_view(path, window):
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
    controls = Gtk.Box(spacing=8)
    previous = Gtk.Button(label="Previous")
    following = Gtk.Button(label="Next")
    status = Gtk.Label()
    for widget in (previous, following, status):
        controls.pack_start(widget, False, False, 0)
    image = Gtk.Image()
    scroll = Gtk.ScrolledWindow()
    scroll.add(image)
    box.pack_start(controls, False, False, 6)
    box.pack_start(scroll, True, True, 0)
    window.add(box)
    current = 1

    def load(page):
        previous.set_sensitive(False)
        following.set_sensitive(False)
        status.set_text(f"Loading page {page}…")

        def render():
            try:
                result = subprocess.run(
                    ["pdftoppm", "-f", str(page), "-l", str(page), "-scale-to", "1600",
                     "-singlefile", "-png", str(path)],
                    stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=30,
                    check=True,
                )
                if not result.stdout:
                    raise ValueError("Page unavailable")
                GLib.idle_add(show, page, result.stdout)
            except (OSError, ValueError, subprocess.SubprocessError):
                GLib.idle_add(show, page, None)

        Thread(target=render, daemon=True).start()

    def show(page, data):
        nonlocal current
        if data:
            loader = GdkPixbuf.PixbufLoader.new_with_type("png")
            loader.write(data)
            loader.close()
            image.set_from_pixbuf(loader.get_pixbuf())
            current = page
            status.set_text(f"Page {current}")
        else:
            status.set_text("Page unavailable. The document may have ended.")
        previous.set_sensitive(current > 1)
        following.set_sensitive(bool(data))
        return False

    previous.connect("clicked", lambda _: load(current - 1))
    following.connect("clicked", lambda _: load(current + 1))
    load(1)


def media_view(path, kind, window):
    gi.require_version("WebKit2", "4.1")
    from gi.repository import WebKit2

    view = WebKit2.WebView.new()
    settings = view.get_settings()
    settings.set_enable_javascript(False)
    settings.set_enable_html5_local_storage(False)
    context = view.get_context()
    context.set_cache_model(WebKit2.CacheModel.DOCUMENT_VIEWER)
    src = html.escape(path.as_uri(), quote=True)
    page = f"""<!doctype html>
    <meta http-equiv="Content-Security-Policy"
          content="default-src 'none'; media-src file:; style-src 'unsafe-inline'">
    <style>body{{background:#17171b;color:white;display:grid;place-items:center;height:95vh}}
      video{{max-width:100%;max-height:100%}} audio{{width:90%}}</style>
    <{kind} controls src="{src}"></{kind}>"""
    view.load_html(page, path.parent.as_uri() + "/")
    window.add(view)


def main():
    path, kind, title = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
    window = Gtk.Window(title=title)
    window.set_default_size(840, 180 if kind == "audio" else 620)
    window.connect("destroy", Gtk.main_quit)
    if kind == "pdf":
        pdf_view(path, window)
    elif kind in ("video", "audio"):
        media_view(path, kind, window)
    else:
        raise ValueError("Unsupported attachment preview")
    window.show_all()
    Gtk.main()


if __name__ == "__main__":
    main()
