package ai.fleetlayer.mobile.ui

import androidx.compose.ui.text.ExperimentalTextApi
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.platform.SystemFont
import platform.UIKit.UIFont
import platform.UIKit.UIFontWeightBold
import platform.UIKit.UIFontWeightRegular

@OptIn(ExperimentalTextApi::class)
/** SF Mono, by the names the system gives its monospaced font, regular and bold. */
internal actual val monospaced: FontFamily by lazy {
    val regular = UIFont.monospacedSystemFontOfSize(17.0, UIFontWeightRegular)
    val bold = UIFont.monospacedSystemFontOfSize(17.0, UIFontWeightBold)
    FontFamily(SystemFont(regular.familyName, FontWeight.Normal), SystemFont(bold.familyName, FontWeight.Bold))
}
