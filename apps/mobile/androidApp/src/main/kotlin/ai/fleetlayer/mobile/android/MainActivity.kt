package ai.fleetlayer.mobile.android

import ai.fleetlayer.mobile.App
import ai.fleetlayer.mobile.app.androidPhone
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        // The same launch arguments as the iPhone app's, from `adb shell am start -e args "-demo -frozen -plain"`.
        val arguments = intent.getStringExtra("args")?.split(' ')?.filter { it.isNotEmpty() }.orEmpty()
        val phone = androidPhone(applicationContext)
        setContent { App(arguments, phone) }
    }
}
