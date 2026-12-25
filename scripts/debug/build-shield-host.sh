#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/../.."
mode=${1:-build}
case "$mode" in
    check|build|release|native-release) ;;
    *) printf 'Usage: %s [build|check|release|native-release]\n' "$0" >&2; exit 2 ;;
esac

android_sdk="${ANDROID_HOME:?Set ANDROID_HOME to the Android SDK}"
config=$(bun -e 'import { android } from "./release/toolchain.json"; console.log(android.ndk, android.minSdk, ...android.abis)')
read -r ndk_version min_sdk supported_abis <<< "$config"
export ANDROID_NDK_HOME="$android_sdk/ndk/$ndk_version"
toolchain="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
export CARGO_TARGET_DIR
CARGO_TARGET_DIR="$(realpath -m -- "${CARGO_TARGET_DIR:-target}")"

features=()
if [[ "${SPARROW_SHIELD_FIXTURE:-0}" == 1 ]]; then
    if [[ "$mode" == release || "$mode" == native-release ]]; then
        echo "Android release builds exclude fixture commands" >&2
        exit 2
    fi
    features+=(fixture)
fi
if [[ "${SPARROW_SHIELD_LOOPBACK_UPDATE:-0}" == 1 ]]; then
    if [[ "$mode" == release || "$mode" == native-release ]]; then
        echo "Android release builds exclude loopback update transport" >&2
        exit 2
    fi
    features+=(loopback-update)
fi
feature_args=()
if (( ${#features[@]} > 0 )); then
    IFS=,
    feature_args=(--features "${features[*]}")
    unset IFS
fi

android_project=app/src-shield/android
gradle=("$android_project/gradlew" -p "$android_project" --max-workers=2)
# Local builds reuse a daemon. CI runs Gradle once, and signed releases start clean.
if [[ "$mode" == release || -n "${CI:-}" ]]; then
    gradle+=(--no-daemon)
fi
abis=("${SPARROW_SHIELD_ABI:-arm64-v8a}")
gradle_task=:app:assembleDebug
prebuilt_jni="${SPARROW_SHIELD_PREBUILT_JNI_LIBS:-}"
if [[ "$mode" == release ]]; then
    read -r -a abis <<< "$supported_abis"
    unset SPARROW_SHIELD_ABI
    gradle_task=:app:assembleRelease
    gradle+=(-PsparrowAbiSplits=true)
    # Check the production signing guard before compiling Rust for every ABI.
    "${gradle[@]}" "$gradle_task" --dry-run
fi

if [[ "$mode" == native-release ]]; then
    : "${SPARROW_SHIELD_JNI_LIBS:?Set SPARROW_SHIELD_JNI_LIBS for native-release mode}"
    SPARROW_SHIELD_JNI_LIBS=$(realpath -m -- "$SPARROW_SHIELD_JNI_LIBS")
    export SPARROW_SHIELD_JNI_LIBS
elif [[ "$mode" == release && -n "$prebuilt_jni" ]]; then
    for abi in "${abis[@]}"; do
        if [[ ! -f "$prebuilt_jni/$abi/libsparrow_shield.so" ]]; then
            echo "Missing prebuilt Zippa native library for $abi in $prebuilt_jni" >&2
            exit 2
        fi
    done
    export SPARROW_SHIELD_JNI_LIBS="$prebuilt_jni"
    abis=()
elif [[ "$mode" != check ]]; then
    export SPARROW_SHIELD_JNI_LIBS
    SPARROW_SHIELD_JNI_LIBS=$(mktemp -d)
    trap 'rm -rf -- "$SPARROW_SHIELD_JNI_LIBS"' EXIT
fi

profile=release
if [[ "$mode" == build && "${SPARROW_SHIELD_OPTIMIZED:-0}" != 1 ]]; then
    profile=shield-dev
fi

for abi in "${abis[@]}"; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android; clang_target=$target ;;
        armeabi-v7a) target=armv7-linux-androideabi; clang_target=armv7a-linux-androideabi ;;
        x86_64) target=x86_64-linux-android; clang_target=$target ;;
        *) echo "Unsupported Shield ABI: $abi" >&2; exit 2 ;;
    esac
    target_env=${target//-/_}
    clang="$toolchain/$clang_target$min_sdk-clang"
    export "CARGO_TARGET_${target_env^^}_LINKER=$clang"
    export "CC_${target_env}=$clang" "CXX_${target_env}=$clang++" "AR_${target_env}=$toolchain/llvm-ar"
    build_args=(--locked --package sparrow-shield --target "$target" "${feature_args[@]}")
    if [[ "$mode" == check ]]; then
        cargo check "${build_args[@]}"
        bash scripts/clippy-rune.sh "${build_args[@]}"
        # Covers the fixture and loopback-update code, which the Linux lint compiles out.
        bash scripts/clippy-rune.sh --locked --package sparrow-shield --target "$target" --all-features
    else
        cargo build --profile "$profile" "${build_args[@]}"
        install -D -m 644 "$CARGO_TARGET_DIR/$target/$profile/libsparrow_shield.so" \
            "$SPARROW_SHIELD_JNI_LIBS/$abi/libsparrow_shield.so"
    fi
done

if [[ "$mode" == check ]]; then
    "${gradle[@]}" :app:testDebugUnitTest
elif [[ "$mode" != native-release ]]; then
    "${gradle[@]}" "$gradle_task"
    if [[ "$mode" == build ]]; then
        echo "Native code built with the $profile profile"
    fi
fi
