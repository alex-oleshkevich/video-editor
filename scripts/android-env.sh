# shellcheck shell=bash
ANDROID_HOME=${ANDROID_HOME:-$HOME/Android/Sdk}
# GitHub runners have no mise; they name their Temurin 21 this way.
JAVA_HOME=${JAVA_HOME_21_X64:-$(mise where java@temurin-21)}
export ANDROID_HOME JAVA_HOME

version() {
  sed -n "s/^$1 = \"\(.*\)\"\$/\1/p" android/gradle/libs.versions.toml
}
