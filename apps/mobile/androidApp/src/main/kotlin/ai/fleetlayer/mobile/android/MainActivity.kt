package ai.fleetlayer.mobile.android

import ai.fleetlayer.mobile.App
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        // The same launch arguments as the iPhone app's, from `adb shell am start -e args "-frozen -plain"`.
        val arguments = intent.getStringExtra("args")?.split(' ')?.filter { it.isNotEmpty() }.orEmpty()
        setContent { App(arguments) }
    }
}
