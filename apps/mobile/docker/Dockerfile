# The Kotlin Multiplatform build's toolchain for its JVM and Android parts (the iOS parts build on a Mac): a JDK and
# the Android SDK. Gradle comes from the project's wrapper. Every version comes from ../kmp-versions.env as a build
# argument (scripts/on-dev and CI pass them); none has a default here.
ARG JDK
FROM eclipse-temurin:${JDK}-jdk-noble
SHELL ["/bin/bash", "-o", "pipefail", "-c"]

# apt tries each download again too (a Debian mirror's failed index download broke main's image build, 9 Dec 2026).
RUN apt-get -o Acquire::Retries=5 update \
    && apt-get -o Acquire::Retries=5 install -y --no-install-recommends curl unzip \
    && rm -rf /var/lib/apt/lists/*

# Each download is tried again when it fails: a build mustn't fall over on one bad answer from a download server.
ARG ANDROID_CMDLINE_TOOLS
ARG ANDROID_PLATFORM
ARG ANDROID_BUILD_TOOLS
ENV ANDROID_HOME=/opt/android-sdk
RUN test -n "$ANDROID_CMDLINE_TOOLS" && test -n "$ANDROID_PLATFORM" && test -n "$ANDROID_BUILD_TOOLS" \
    && curl -fSL --retry 5 --retry-all-errors --retry-delay 5 -o /tmp/tools.zip \
       https://dl.google.com/android/repository/commandlinetools-linux-${ANDROID_CMDLINE_TOOLS}_latest.zip \
    && mkdir -p $ANDROID_HOME/cmdline-tools && unzip -q /tmp/tools.zip -d $ANDROID_HOME/cmdline-tools \
    && mv $ANDROID_HOME/cmdline-tools/cmdline-tools $ANDROID_HOME/cmdline-tools/latest && rm /tmp/tools.zip \
    && (yes || true) | $ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager --licenses > /dev/null \
    && $ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager "platforms;android-${ANDROID_PLATFORM}" "build-tools;${ANDROID_BUILD_TOOLS}" "platform-tools" > /dev/null
