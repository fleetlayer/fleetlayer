# The toolchain for the phone app's Swift core on Android, in two stages:
#   jvm      Swift, a JDK and Kotlin: the facade's Swift tests, and its Kotlin test on a JVM (what CI runs)
#   android  adds the Swift SDK for Android and the NDK: the libraries an Android app ships
# Every version comes from ../versions.env as a build argument (scripts/on-dev and CI pass them); none has a default
# here, so a build without them fails instead of using something else.
ARG SWIFT
FROM swift:${SWIFT}-noble AS jvm

RUN apt-get update \
    && apt-get install -y --no-install-recommends curl unzip binutils openjdk-17-jdk-headless \
    && rm -rf /var/lib/apt/lists/*

# Kotlin's command-line compiler and the two libraries the Kotlin side uses (all Apache-2.0). Each download is
# tried again when it fails: a build mustn't fall over on one bad answer from a download server.
ARG KOTLIN
ARG KOTLINX_SERIALIZATION
ARG KOTLINX_COROUTINES
RUN test -n "$KOTLIN" && test -n "$KOTLINX_SERIALIZATION" && test -n "$KOTLINX_COROUTINES" \
    && curl -fSL --retry 5 --retry-all-errors --retry-delay 5 -o /tmp/kotlin.zip https://github.com/JetBrains/kotlin/releases/download/v${KOTLIN}/kotlin-compiler-${KOTLIN}.zip \
    && unzip -q /tmp/kotlin.zip -d /opt && rm /tmp/kotlin.zip \
    && mkdir -p /opt/jars && cd /opt/jars \
    && m=https://repo1.maven.org/maven2/org/jetbrains/kotlinx \
    && curl -fSL --retry 5 --retry-all-errors --retry-delay 5 -O $m/kotlinx-serialization-json-jvm/${KOTLINX_SERIALIZATION}/kotlinx-serialization-json-jvm-${KOTLINX_SERIALIZATION}.jar \
    && curl -fSL --retry 5 --retry-all-errors --retry-delay 5 -O $m/kotlinx-serialization-core-jvm/${KOTLINX_SERIALIZATION}/kotlinx-serialization-core-jvm-${KOTLINX_SERIALIZATION}.jar \
    && curl -fSL --retry 5 --retry-all-errors --retry-delay 5 -O $m/kotlinx-coroutines-core-jvm/${KOTLINX_COROUTINES}/kotlinx-coroutines-core-jvm-${KOTLINX_COROUTINES}.jar
ENV PATH=/opt/kotlinc/bin:$PATH
ENV JAVA_HOME=/usr/lib/jvm/java-17-openjdk-amd64

FROM jvm AS android

# The official Swift SDK for Android (Apache-2.0), from swift.org's getting-started guide.
ARG SWIFT
ARG SWIFT_ANDROID_SDK_CHECKSUM
RUN test -n "$SWIFT_ANDROID_SDK_CHECKSUM" && swift sdk install \
    https://download.swift.org/swift-${SWIFT}-release/android-sdk/swift-${SWIFT}-RELEASE/swift-${SWIFT}-RELEASE_android.artifactbundle.tar.gz \
    --checksum ${SWIFT_ANDROID_SDK_CHECKSUM}

# The Android NDK that SDK is built against.
ARG NDK
RUN test -n "$NDK" && curl -fSL --retry 5 --retry-all-errors --retry-delay 5 -o /tmp/ndk.zip https://dl.google.com/android/repository/android-ndk-${NDK}-linux.zip \
    && unzip -q /tmp/ndk.zip -d /opt && rm /tmp/ndk.zip
ENV ANDROID_NDK_HOME=/opt/android-ndk-${NDK}
