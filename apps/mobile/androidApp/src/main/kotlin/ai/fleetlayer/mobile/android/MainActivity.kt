package ai.fleetlayer.mobile.android

import ai.fleetlayer.mobile.App
import ai.fleetlayer.mobile.app.Foreground
import ai.fleetlayer.mobile.app.androidPhone
import android.os.Bundle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.fragment.app.FragmentActivity

/** A FragmentActivity, which BiometricPrompt needs; the app's prompts and sign-in sheet go through it ([Foreground]). */
class MainActivity : FragmentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        // The same launch arguments as the iPhone app's, from `adb shell am start -e args "-demo -frozen -plain"`.
        val arguments = intent.getStringExtra("args")?.split(' ')?.filter { it.isNotEmpty() }.orEmpty()
        Foreground.attach(this)
        val phone = androidPhone(applicationContext)
        setContent { App(arguments, phone) }
    }
}
