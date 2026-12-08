package ai.fleetlayer.mobile.app

import ai.fleetlayer.mobile.core.Enrol
import ai.fleetlayer.mobile.core.EnrolRelay
import ai.fleetlayer.mobile.core.JoinHost
import ai.fleetlayer.mobile.core.JoinStep
import androidx.compose.runtime.Stable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CompletableDeferred

/** Where joining with a code stands, for the screen. */
sealed class JoinStage {
    /** The fleet's address and the code to type. */
    data object Code : JoinStage()

    /**
     * Whether to join this person's chain. Both come from the fleet and aren't confirmed yet: nothing checks them until
     * the device that's already theirs does.
     */
    data class Asked(val person: String, val handle: String?) : JoinStage()

    /** The three numbers to type on the device that's already theirs, then the confirmation it shows, typed here. */
    data class Numbers(val shown: String) : JoinStage()

    data class Working(val step: JoinStep) : JoinStage()
}

/**
 * Joining the person's chain at a fleet with the code a device that's already theirs shows (sc-10755): the first
 * screen's "Join with a code", and Settings' "Add this phone with a code". The run asks the person through
 * [JoinHost], and each question waits here for their answer.
 */
@Stable
class JoinForm(private val model: AppModel) : JoinHost {
    var address: String by mutableStateOf("")
    var code: String by mutableStateOf("")

    /** The confirmation the other device shows, as typed here. */
    var typed: String by mutableStateOf("")
    var problem: String? by mutableStateOf(null)
        private set
    var working: Boolean by mutableStateOf(false)
        private set
    var stage: JoinStage by mutableStateOf(JoinStage.Code)
        private set

    /** Set once it joined: the fleet is shown, and a sheet showing this closes. */
    var joined: Boolean by mutableStateOf(false)
        private set

    private var answer: CompletableDeferred<Boolean>? = null
    private var confirmed: CompletableDeferred<Int?>? = null

    val canJoin: Boolean get() = !working && address.isNotEmpty() && EnrolRelay.normalCode(code) != null
    val canConfirm: Boolean get() = confirmed != null && Enrol.readConfirmation(typed) != null

    /** Runs the join to its end: the fleet is shown once it joined, and the problem is shown when it didn't. */
    suspend fun start() {
        if (!canJoin) return
        working = true
        problem = null
        try {
            problem = model.join(address, code, this)
            joined = problem == null
        } finally {
            working = false
            stage = JoinStage.Code
            answer = null
            confirmed = null
            typed = ""
        }
    }

    fun answer(join: Boolean) {
        answer?.complete(join)
    }

    fun confirm() {
        val c = Enrol.readConfirmation(typed) ?: return
        confirmed?.complete(c)
    }

    /** Stops wherever it is: nothing more is sent, and the run ends with its own words. */
    fun stop() {
        answer?.complete(false)
        confirmed?.complete(null)
    }

    override suspend fun join(person: String, handle: String?): Boolean {
        val d = CompletableDeferred<Boolean>()
        answer = d
        stage = JoinStage.Asked(person, handle)
        return d.await().also { answer = null }
    }

    override suspend fun confirmation(numbers: List<Int>): Int? {
        typed = ""
        val d = CompletableDeferred<Int?>()
        confirmed = d
        stage = JoinStage.Numbers(numbers.joinToString("  "))
        return d.await().also { confirmed = null }
    }

    override fun step(step: JoinStep) {
        stage = JoinStage.Working(step)
    }

    /**
     * The pictures (`-demoPage signin.join`, `signin.join.asked`, `signin.join.numbers`): a step as the person sees
     * it, made up, with nothing sent. A tap on it goes nowhere.
     */
    fun picture(page: String) {
        address = "fleet.example.com"
        code = "K7QMP-4XR2D"
        stage = when (page) {
            "signin.join.asked" -> JoinStage.Asked("p_7c4f2a9e", "dana")
            "signin.join.numbers" -> JoinStage.Numbers(listOf(4821, 6093, 2754).joinToString("  "))
            else -> JoinStage.Code
        }
    }
}
