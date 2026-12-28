# shellcheck shell=bash
ANDROID_HOME=${ANDROID_HOME:-$HOME/Android/Sdk}
JAVA_HOME=$(mise where java@temurin-21)
export ANDROID_HOME JAVA_HOME

version() {
  sed -n "s/^$1 = \"\(.*\)\"\$/\1/p" android/gradle/libs.versions.toml
}
