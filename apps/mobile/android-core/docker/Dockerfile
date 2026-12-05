# The toolchain for the phone app's Swift core on Android, in two stages:
#   jvm      Swift, a JDK and Kotlin: the facade's Swift tests, and its Kotlin test on a JVM (what CI runs)
#   android  adds the Swift SDK for Android and the NDK: the libraries an Android app ships
# Every version comes from ../versions.env as a build argument (scripts/on-dev and CI pass them); none has a default
# here, so a build without them fails instead of using something else.
ARG SWIFT
FROM swift:${SWIFT}-noble AS jvm
SHELL ["/bin/bash", "-o", "pipefail", "-c"]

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
    && unzip -q /tmp/kotlin.zip -d /opt && rm /tmp/kotlin.zip
WORKDIR /opt/jars
RUN m=https://repo1.maven.org/maven2/org/jetbrains/kotlinx \
    && curl -fSL --retry 5 --retry-all-errors --retry-delay 5 -O $m/kotlinx-serialization-json-jvm/${KOTLINX_SERIALIZATION}/kotlinx-serialization-json-jvm-${KOTLINX_SERIALIZATION}.jar \
    && curl -fSL --retry 5 --retry-all-errors --retry-delay 5 -O $m/kotlinx-serialization-core-jvm/${KOTLINX_SERIALIZATION}/kotlinx-serialization-core-jvm-${KOTLINX_SERIALIZATION}.jar \
    && curl -fSL --retry 5 --retry-all-errors --retry-delay 5 -O $m/kotlinx-coroutines-core-jvm/${KOTLINX_COROUTINES}/kotlinx-coroutines-core-jvm-${KOTLINX_COROUTINES}.jar
WORKDIR /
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

# The Android app: the SDK's platform and build tools, and Gradle.
FROM android AS app
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
ARG ANDROID_CMDLINE_TOOLS
ARG ANDROID_PLATFORM
ARG ANDROID_BUILD_TOOLS
ARG GRADLE
ENV ANDROID_HOME=/opt/android-sdk
RUN test -n "$ANDROID_CMDLINE_TOOLS" && test -n "$ANDROID_PLATFORM" && test -n "$ANDROID_BUILD_TOOLS" && test -n "$GRADLE" \
    && curl -fSL --retry 5 --retry-all-errors --retry-delay 5 -o /tmp/tools.zip \
       https://dl.google.com/android/repository/commandlinetools-linux-${ANDROID_CMDLINE_TOOLS}_latest.zip \
    && mkdir -p $ANDROID_HOME/cmdline-tools && unzip -q /tmp/tools.zip -d $ANDROID_HOME/cmdline-tools \
    && mv $ANDROID_HOME/cmdline-tools/cmdline-tools $ANDROID_HOME/cmdline-tools/latest && rm /tmp/tools.zip \
    && (yes || true) | $ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager --licenses > /dev/null \
    && $ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager "platforms;android-${ANDROID_PLATFORM}" "build-tools;${ANDROID_BUILD_TOOLS}" "platform-tools" > /dev/null \
    && curl -fSL --retry 5 --retry-all-errors --retry-delay 5 -o /tmp/gradle.zip https://services.gradle.org/distributions/gradle-${GRADLE}-bin.zip \
    && unzip -q /tmp/gradle.zip -d /opt && rm /tmp/gradle.zip
ENV PATH=/opt/gradle-${GRADLE}/bin:$PATH
