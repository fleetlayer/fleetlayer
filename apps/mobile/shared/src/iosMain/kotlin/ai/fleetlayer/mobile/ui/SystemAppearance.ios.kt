package ai.fleetlayer.mobile.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import platform.UIKit.UIApplication
import platform.UIKit.UIUserInterfaceStyle
import platform.UIKit.UIWindow
import platform.UIKit.UIWindowScene

/** The app's windows take the app's appearance, so the status bar and the keyboard match it. */
@Composable
internal actual fun SystemAppearance(dark: Boolean) {
    SideEffect {
        val style = if (dark) UIUserInterfaceStyle.UIUserInterfaceStyleDark else UIUserInterfaceStyle.UIUserInterfaceStyleLight
        for (scene in UIApplication.sharedApplication.connectedScenes) {
            val windows = (scene as? UIWindowScene)?.windows ?: continue
            for (window in windows) (window as? UIWindow)?.overrideUserInterfaceStyle = style
        }
    }
}
