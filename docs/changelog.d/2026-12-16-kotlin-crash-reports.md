- **iPhone crash reports name the Kotlin exception.** A crash in the app's shared Kotlin code reached Sentry as a bare
  "C++ Exception" with no type and a stack that ended inside Compose. It now arrives as the Kotlin exception, with the
  stack it was thrown from, and every build given a Sentry token sends its debug symbols, so the report can be read.
