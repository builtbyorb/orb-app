#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

sdk="${ANDROID_HOME:-$HOME/Android/Sdk}"
ndk="${ANDROID_NDK_HOME:-$sdk/ndk/28.2.13676358}"
tools="$sdk/build-tools/35.0.0"
toolchain="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
platform="$sdk/platforms/android-35/android.jar"
out="$PWD/target/apk"
: "${ORB_KEYSTORE:?Set ORB_KEYSTORE to the Android PKCS12 signing keystore}"
: "${ORB_KEY_PASSWORD_FILE:?Set ORB_KEY_PASSWORD_FILE to the signing password file}"
export CC_aarch64_linux_android="$toolchain/aarch64-linux-android28-clang"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER="$CC_aarch64_linux_android"
libs="$out/lib/arm64-v8a"
mkdir -p "$libs"
# Cargo splits plain RUSTFLAGS on spaces, including spaces in the checkout path.
printf -v CARGO_ENCODED_RUSTFLAGS '%s\x1f%s\x1f%s' "-Lnative=$libs" -C 'link-arg=-Wl,-z,max-page-size=16384'
export CARGO_ENCODED_RUSTFLAGS
(
    cd android/tailnet
    GOOS=android GOARCH=arm64 CGO_ENABLED=1 CC="$CC_aarch64_linux_android" \
        go build -mod=readonly -tags ts_omit_logtail -trimpath -buildmode=c-shared \
        -ldflags='-s -w -extldflags=-Wl,-z,max-page-size=16384,-soname,liborbts.so' \
        -o "$libs/liborbts.so" .
)

cargo build --locked --release --lib --target aarch64-linux-android --target-dir target
mkdir -p "$out/classes" "$out/generated" "$out/lib/arm64-v8a"
cp target/aarch64-linux-android/release/liborb_app.so "$out/lib/arm64-v8a/"

"$tools/aapt" package -f -m -M android/AndroidManifest.xml -S android/res -A android/assets -I "$platform" -J "$out/generated" -F "$out/base.apk"
package_path=io/github/builtbyorb/orb
javac --release 8 -cp "$platform" -d "$out/classes" \
    android/OrbActivity.java "$out/generated/$package_path/R.java"
"$tools/d8" --lib "$platform" --min-api 28 --output "$out" \
    "$out/classes/$package_path"/OrbActivity*.class "$out/classes/$package_path"/R*.class
cd "$out"
zip -q -0 base.apk classes.dex lib/arm64-v8a/liborb_app.so lib/arm64-v8a/liborbts.so
"$tools/zipalign" -f -P 16 4 base.apk aligned.apk
"$tools/apksigner" sign --ks "$ORB_KEYSTORE" --ks-key-alias orb     --ks-pass "file:$ORB_KEY_PASSWORD_FILE" --out Orb-android-arm64.apk aligned.apk
"$tools/apksigner" verify Orb-android-arm64.apk
printf '%s\n' "$out/Orb-android-arm64.apk"
