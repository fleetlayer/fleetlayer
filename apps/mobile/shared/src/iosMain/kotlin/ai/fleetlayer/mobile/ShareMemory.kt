@file:OptIn(kotlin.native.runtime.NativeRuntimeApi::class)

package ai.fleetlayer.mobile

import kotlin.native.runtime.GC

/**
 * The share extension's Kotlin heap, which iOS's memory warnings don't reach by themselves: the extension has 120 MB
 * in all (sc-12579), and building and sealing a message leaves garbage the collector would otherwise keep until its
 * heap target.
 */
object ShareMemory {
    /** Collects now. */
    fun relieve() {
        GC.collect()
    }
}
