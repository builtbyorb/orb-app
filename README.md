# Orb

An Android and Linux app built with Rust and egui. Home shows a tower for each connected server. Zoom the view, use **Fit** to recenter, or select an Orb to open its project chat.

[Download the Android APK](https://github.com/builtbyorb/orb-app/releases/latest)

Find installation instructions for Orb and Orb Desktop in [orb-lib](https://github.com/builtbyorb/orb-lib#readme).

On Android, tap **Update** in the sidebar to check the latest stable GitHub release. Orb downloads the APK, verifies its SHA-256, and opens the Android installer. Android may ask you to allow installs from Orb and confirm the update.

## Linux

If the matching release includes `Orb-linux-x86_64.tar.gz`, download it on Arch Linux x86_64, extract it, and run `./orb`. The attachment picker uses Zenity.

With Rust, Go 1.27.4 or newer, a C toolchain, and Python 3 installed, run `bash linux/install.sh`. Open **Orb** from the app menu or run `~/.local/bin/orb`. Open **Settings → Tailscale** to sign in as the dedicated `orb-linux` device. Orb keeps this identity in its own data directory and uses it for server connections. Open **Server** to configure SSH to a peer, then use **Projects** and **Desktops**. The attachment picker uses Zenity.

Orb stores window navigation in `${XDG_CONFIG_HOME:-~/.config}/orb` and local data in `${XDG_DATA_HOME:-~/.local/share}/orb`. Run the same install script to update a Linux build.

Open **Notifications** to see new completed or failed runs from connected project servers. **Settings → Notifications** controls which events show desktop alerts, whether they play a sound, and provides a test button. System alerts use `notify-send` from `libnotify`. Sound uses the Linux sound theme through `canberra-gtk-play` from `libcanberra`.

## Chat attachments

Files linked by Codex appear beneath the reply. Open images in the gallery, use **Preview** for video, audio, PDFs, and common text files, or choose **Save file**. Animated GIFs, animated WebP, and APNG play directly in chat and in the image gallery. Orb can show the first frame of large animations. Android uses the system save dialog. Linux saves to the configured Downloads folder.

On Linux, audio and video play directly in chat. Playback uses `python-gobject` and GStreamer codec plugins for the file format. If the project server has FFmpeg, video cards can show the first frame before playback. PDF preview uses `poppler` and the GTK viewer.

## Using Orb on more than one device

Connect both devices to the same server using the same SSH account and open the same project. The server keeps the chat history and running desktops. Orb also syncs that project’s selected chat desktop, model, and reasoning effort. Changes made offline sync when Orb reconnects.

Unsent messages, attachments, access permissions, interface scale, and credentials stay on the device where they were set.

## Android build

Install Go 1.27.4 or newer for the embedded Tailscale library. Install the Rust `aarch64-linux-android` target, JDK, Android SDK 35, Build Tools 35.0.0, and NDK 28.2.13676358. The build script runs on Linux and uses `zip`.

Set `ORB_KEYSTORE` to the absolute path of a PKCS12 Android signing keystore with an `orb` key. Set `ORB_KEY_PASSWORD_FILE` to the absolute path of its password file. Run `android/build.sh`.

## Release

Keep the Cargo version and Android manifest version name in sync. Increase the Android version code for every new release and sign with the same key. Publish a stable GitHub release with the tag `v<version>` and upload both platform assets.

- Android ARM64 uses the signed `Orb-android-arm64.apk` from `android/build.sh`.
- Arch Linux x86_64 uses `Orb-linux-x86_64.tar.gz`. Build with `cargo build --locked --release --bin orb` on x86_64 Arch Linux and archive `target/release/orb` as `orb` alongside `LICENSE`.
