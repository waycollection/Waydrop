#!/usr/bin/env bash
# Builds Waydrop for Android; with "install", puts it on the phone that's plugged in and starts it.
# waykit has to be beside Waydrop's folder. What else it needs is in waykit/android/apk.sh.
cd "$(dirname "$0")" && CARGO_TARGET_DIR=$PWD/../../target/phone exec ../../../waykit/android/apk.sh waydrop-phone io.github.waycollection.waydrop "$@"
