package ai.fleetlayer.mobile

import kotlin.test.Test
import kotlin.test.assertEquals

// Proves the shared tests run on every target (JVM, Android's host tests, iOS); the core's own tests come with it.
class ProductTest {
    @Test
    fun theAppIsCalledFleetlayer() = assertEquals("Fleetlayer", Product.NAME)
}
