# Orb

An Android app built with Rust and egui. Home shows a tower for each connected server. Pinch to zoom, tap **Fit** to recenter the view, or tap an Orb to open its project chat. Open the sidebar with the menu button to view the installed version and tap **Update** to check the latest stable GitHub release. When a newer version is available, Orb downloads the APK in the background, verifies its SHA-256 against the GitHub release, and hands it to the Android installer. Android may ask you to allow installs from Orb and confirm the update.

[Download the Android APK](https://github.com/builtbyorb/orb-app/releases/latest)

Find installation instructions for Orb and Orb Desktop in [orb-lib](https://github.com/builtbyorb/orb-lib#readme).

## Build

Install Go 1.27.4 or newer for the embedded Tailscale library. Install the Rust `aarch64-linux-android` target, JDK, Android SDK 35, Build Tools 35.0.0, and NDK 28.2.13676358. The build script runs on Linux and uses `zip`.

Set `ORB_KEYSTORE` to the absolute path of a PKCS12 Android signing keystore with an `orb` key. Set `ORB_KEY_PASSWORD_FILE` to the absolute path of its password file. Run `android/build.sh`.

## Release

Keep the Cargo version and Android manifest version name in sync. Increase the Android version code for every new release and sign with the same key. Publish a stable GitHub release with the tag `v<version>` and upload the generated `Orb-android-arm64.apk` asset under that exact name.
