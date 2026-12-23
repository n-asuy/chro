#!/usr/bin/env bash
# Run from opdev. No native Rust invocation on the Mac.
set -euo pipefail
root=$(git rev-parse --show-toplevel)
cd "$root"
scripts="$root/apps/android/scripts"
driver="$HOME/.claude/skills/macos-cross/build.sh"
host=${MACOS_CROSS_HOST:-spark}
export RSYNC_RSH="ssh -o ClearAllForwardings=yes"
export PATH="$scripts/cache-only:$PATH"
git diff --quiet HEAD -- apps/android Cargo.toml Cargo.lock || {
    echo "Commit Android changes before building on Spark" >&2
    exit 1
}
if [[ ${1:-} == fmt ]]; then
    exec "$driver" fmt --all -- --check
fi
export MACOS_CROSS_LINUX_IMAGE=macos-cross:$(shasum -a 256 "$(dirname "$driver")/Dockerfile" | cut -c1-12)
export MACOS_CROSS_ENV="CC_aarch64_linux_android CXX_aarch64_linux_android AR_aarch64_linux_android CFLAGS_aarch64_linux_android CXXFLAGS_aarch64_linux_android CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER CARGO_PROFILE_DEV_DEBUG"
export CC_aarch64_linux_android=clang CXX_aarch64_linux_android=clang++ AR_aarch64_linux_android=llvm-ar
export CFLAGS_aarch64_linux_android="--target=aarch64-linux-android26 --sysroot=/cache/chro-android-r28/sysroot"
export CXXFLAGS_aarch64_linux_android="$CFLAGS_aarch64_linux_android"
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=/src/apps/android/scripts/link-arm64
export CARGO_PROFILE_DEV_DEBUG=0
target=aarch64-linux-android
common=(-p chro-android --target "$target" --locked)
case ${1:-build} in
    setup)
        cd "${ANDROID_HOME:?}/ndk/28.2.13676358/toolchains/llvm/prebuilt/darwin-x86_64"
        cache=.cache/macos-cross/cache/chro-android-r28
        ssh -o ClearAllForwardings=yes "$host" "mkdir -p $cache"
        exec rsync -aR sysroot/usr/include sysroot/usr/lib/$target/26 sysroot/usr/lib/$target/lib* \
            lib/clang/19/lib/linux/{libclang_rt.builtins-aarch64-android.a,aarch64/libunwind.a} "$host:$cache/"
        ;;
    clippy) args=(clippy "${common[@]}" -- -D warnings) ;;
    link-check) args=(check -p mobile-link --no-default-features --features client --target "$target" --locked) ;;
    build) args=(linux "${common[@]}" --lib) ;;
    *) echo 'Expected setup, build, link-check, clippy or fmt' >&2; exit 2 ;;
esac
id=$("$driver" start "${args[@]}")
echo "Spark job $id" >&2
while true; do
    "$driver" wait "$id" && break
    status=$?
    [[ $status == 75 ]] || exit "$status"
done
[[ ${args[0]} == linux ]] || exit 0
# The driver's linux job fetches executables only. Mirror its physical
# checkout key for this cdylib, then package entirely outside the worktree.
repo=$(basename "$(dirname "$(cd -P "$(git rev-parse --git-common-dir)" && pwd)")")
tree=src/$repo.checkouts/$(basename "$root")-$(printf %s "$root" | shasum | cut -c1-8)
out=$(mktemp -d "${TMPDIR:-/tmp}/chro-android.XXXXXXXX")
lib=libchro_android.so
rsync -a "$host:.cache/macos-cross/$tree/target/$target/debug/$lib" "$out/$lib"
exec "$scripts/package.sh" "$out/$lib"
