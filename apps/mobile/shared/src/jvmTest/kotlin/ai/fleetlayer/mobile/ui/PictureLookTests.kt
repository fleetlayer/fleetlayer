package ai.fleetlayer.mobile.ui

import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlin.test.Test
import kotlin.test.assertFailsWith

class PictureLookTests {
    /** Why the picture viewer clamps its spring before rounding corners: a corner a hair below zero throws (FLEETLAYER-IOS-6). */
    @Test
    fun aCornerBelowZeroThrows() {
        assertFailsWith<IllegalArgumentException> {
            RoundedCornerShape(12.dp * (1f - 1.004f)).createOutline(Size(300f, 300f), LayoutDirection.Ltr, Density(3f))
        }
        RoundedCornerShape(12.dp * (1f - 1.004f.coerceIn(0f, 1f))).createOutline(Size(300f, 300f), LayoutDirection.Ltr, Density(3f))
    }
}
